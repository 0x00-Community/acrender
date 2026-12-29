//! acrender: a frame from the fragments it is made of (see `cache`): each goes where the boxes
//! around it put it, or where it is seen when they are in space (see acdom `layout::space`)

use std::collections::HashMap;
use std::ops::Range;
use std::sync::Arc;

use acde_scene::{ClipCommand, RenderCommand};
use acdom::view_transition::TransitionPicture;
use acdom::{BaseDocument, Homography, Node, NodeId, Plane};
use kurbo::{Affine, BezPath, Point, Rect};
use peniko::Fill;

use super::{DocumentPainter, Phase};
use crate::cache::{PaintCache, Piece, Ref, Run, Shows};

/// Where what is recorded in a plane of its own goes on the screen
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Place {
    Flat(Affine),
    Seen(Homography),
}

impl Place {
    /// `then` first
    pub fn after(self, then: Affine) -> Self {
        match self {
            Place::Flat(place) => Place::Flat(place * then),
            Place::Seen(place) => Place::Seen(place * then),
        }
    }

    fn after_seen(self, then: &Homography) -> Self {
        let seen = match self {
            Place::Flat(place) => place * *then,
            Place::Seen(place) => place * *then,
        };
        seen.as_affine().map_or(Place::Seen(seen), Place::Flat)
    }
}

/// Where a fragment goes, and the 3D rendering context it is in
#[derive(Clone, Copy)]
pub(crate) struct Seat {
    pub place: Place,
    /// Where `Space::map` puts its boxes from
    space: Option<Place>,
}

impl Seat {
    /// The seat of `node`: `at` is where its border box is laid out, `space` the 3D rendering
    /// context around it
    pub fn of(node: &Node, at: Place, space: Option<Place>) -> Self {
        let Some(own) = node.space() else {
            return Self { place: at, space };
        };
        let space = match own.root == node.id {
            true => at,
            false => space.unwrap_or(at),
        };
        Self {
            place: space.after_seen(&own.map),
            space: Some(space),
        }
    }

    /// The seat of `node`, put at `at` without any transform of its own
    pub fn untransformed(node: &Node, at: Place) -> Option<Self> {
        let own = node.transform().as_deref().copied();
        let own = own.filter(|_| node.space().is_none()).unwrap_or_default();
        (own.determinant().abs() > 1e-12).then(|| Self {
            place: at.after(own.inverse()),
            space: None,
        })
    }

    /// The seat of `child`, which the fragment here has painted at `transform`
    pub fn of_child(&self, child: &Node, transform: Affine, scale: f64) -> Self {
        let at = self.place.after(PaintCache::place(child, transform, scale));
        Self::of(child, at, self.space)
    }
}

/// How often a box may be painted in one frame, a part at a time, because other planes go through
/// the one it is in: contexts in contexts multiply. A plane that would be painted more often is
/// not cut
const MOST_PARTS: usize = 64;

/// The frame being put together
pub(crate) struct Flattening<'f> {
    cache: &'f PaintCache,
    dom: &'f BaseDocument,
    painter: &'f DocumentPainter<'f, 'f>,
    /// What shows of the frame
    area: Rect,
    /// How many parts what is being appended is painted in
    parts: usize,
    at: usize,
    pub pieces: Vec<Piece>,
    /// Each run of a fragment's own commands, with where the fragment is placed (there is none for
    /// commands made anew: they are compared one by one)
    pub runs: Vec<(Run, Affine)>,
    /// The pinned elements, which are not in the frame, with where they go
    pub deferred: Vec<(NodeId, Seat)>,
}

impl<'f> Flattening<'f> {
    /// `area`: what shows of the frame; `at`: how many commands it has already
    pub fn new(
        cache: &'f PaintCache,
        painter: &'f DocumentPainter<'f, 'f>,
        area: Rect,
        at: usize,
    ) -> Self {
        Self {
            cache,
            dom: painter.dom,
            painter,
            area,
            parts: 1,
            at,
            pieces: Vec::new(),
            runs: Vec::new(),
            deferred: Vec::new(),
        }
    }

    /// Appends the fragment of `id` (what `phase` paints of it, see `Fragment::range`), what it
    /// references in place. A pinned reference is not appended: it goes to `deferred`
    pub fn add(&mut self, id: NodeId, phase: Phase, seat: Seat) {
        let space = self.dom.get_node(id).and_then(|node| node.space());
        let Some(space) = space else {
            return self.fragment(id, phase, seat, Boxes::All);
        };
        let planes = space.planes().filter(|_| space.root == id);
        let (Some(planes), Some(around)) = (planes, seat.space) else {
            let boxes = match space.hidden {
                true => Boxes::Others,
                false => Boxes::All,
            };
            return self.fragment(id, phase, seat, boxes);
        };
        let parts_of = parts_of(planes);
        for (i, plane) in planes.iter().enumerate() {
            let Some(own) = self.dom.get_node(plane.node).and_then(|node| node.space()) else {
                continue;
            };
            let before = self.parts;
            let part = match parts_of.get(&plane.node) {
                Some(parts) if before * parts.count <= MOST_PARTS => {
                    self.parts *= parts.count;
                    plane.part.as_deref()
                }
                Some(parts) if parts.largest != i => continue,
                _ => None,
            };
            if part.is_some_and(|part| !self.clip(part, around)) {
                self.parts = before;
                continue;
            }
            let seat = Seat {
                place: around.after_seen(&own.map),
                space: Some(around),
            };
            self.fragment(plane.node, Phase::All, seat, Boxes::Own);
            self.parts = before;
            if part.is_some() {
                self.push(Arc::new([RenderCommand::PopLayer]), Affine::IDENTITY);
            }
        }
    }

    /// Cuts what follows to `part`, and says whether any of that shows
    fn clip(&mut self, part: &[Point], around: Place) -> bool {
        let (transform, points) = match around {
            Place::Flat(affine) => (affine, part.to_vec()),
            Place::Seen(seen) => (Affine::IDENTITY, seen.polygon(part)),
        };
        let shown = (points.iter().map(|point| transform * *point))
            .map(|at| Rect::from_points(at, at))
            .reduce(|all, at| all.union(at));
        if !shown.is_some_and(|shown| shown.overlaps(self.area)) {
            return false;
        }
        let mut clip = BezPath::new();
        for (i, point) in points.into_iter().enumerate() {
            match i {
                0 => clip.move_to(point),
                _ => clip.line_to(point),
            }
        }
        clip.close_path();
        let fill = Fill::NonZero;
        let command = RenderCommand::PushClipLayer(ClipCommand {
            fill,
            transform,
            clip,
        });
        self.push(Arc::new([command]), Affine::IDENTITY);
        true
    }

    fn push(&mut self, commands: Arc<[RenderCommand]>, transform: Affine) {
        let range = 0..commands.len();
        self.at += range.len();
        if !range.is_empty() {
            self.pieces.push(Piece {
                commands,
                range,
                transform,
            });
        }
    }

    fn fragment(&mut self, id: NodeId, phase: Phase, seat: Seat, boxes: Boxes) {
        let cache = self.cache;
        let Some(fragment) = cache.get(id) else {
            return;
        };
        let range = fragment.range(phase);
        let slice = fragment.slice_of(phase);
        let mut start = range.start;
        let refs = fragment
            .refs
            .iter()
            .filter(|r| slice.is_none_or(|slice| usize::from(r.slice) == slice));
        for r in refs {
            // acrender: a slice of a box painted in phases that is empty (most are) adds nothing
            if cache
                .get(r.node)
                .is_some_and(|child| !child.paints(r.phase))
            {
                continue;
            }
            let child = self.dom.get_node(r.node);
            // (one that is gone still ends the run, as the frame before had it)
            let other = child.is_some_and(|child| child.space_of_other().is_some());
            let left_out = match boxes {
                Boxes::All => false,
                Boxes::Own => other,
                Boxes::Others => !other,
            };
            if left_out {
                continue;
            }
            self.run(id, start..r.at, seat, boxes);
            start = r.at;
            if self.painter.is_left_out(r) {
                continue;
            }
            if r.shows == Shows::Picture {
                self.picture(r, seat.place);
                continue;
            }
            if let Some(child) = child
                && let Some(seat) = self.painter.seat_of(&seat, child, r)
            {
                // (one seen in perspective cannot be put there on its own)
                let flat = matches!(seat.place, Place::Flat(_));
                match flat && self.painter.pinned.contains(&r.node) {
                    true => self.deferred.push((r.node, seat)),
                    false => acdom::with_stack(|| self.add(r.node, r.phase, seat)),
                }
            }
        }
        self.run(id, start..range.end, seat, boxes);
    }

    /// Appends what was recorded for the `::view-transition-old()` `r` is to
    fn picture(&mut self, r: &Ref, place: Place) {
        let picture = self.dom.transition_picture(r.node);
        let Some(TransitionPicture::Old(commands, _)) = picture else {
            return;
        };
        match place.after(r.transform) {
            Place::Flat(transform) => self.push(commands.clone(), transform),
            Place::Seen(seen) => {
                let commands = crate::project::project(commands, &seen, self.area);
                self.push(commands.into(), Affine::IDENTITY);
            }
        }
    }

    /// Appends the commands `range` of the fragment of `id`
    fn run(&mut self, id: NodeId, range: Range<usize>, seat: Seat, boxes: Boxes) {
        let Some(fragment) = self.cache.get(id).filter(|_| boxes != Boxes::Others) else {
            return;
        };
        match seat.place {
            Place::Flat(transform) => {
                let run = Run {
                    start: self.at,
                    len: range.len(),
                    node: id,
                    local: range.start,
                };
                self.runs.push((run, transform));
                self.at += range.len();
                if !range.is_empty() {
                    self.pieces.push(Piece {
                        commands: fragment.commands.clone(),
                        range,
                        transform,
                    });
                }
            }
            Place::Seen(seen) if !range.is_empty() => {
                let commands = fragment.seen(range, (&seen, self.area), self.cache.sequence());
                self.push(commands, Affine::IDENTITY);
            }
            Place::Seen(_) => {}
        }
    }
}

/// The parts a plane is cut into: how many, and which of the planes is the largest of them
struct Parts {
    count: usize,
    largest: usize,
    area: f64,
}

/// The planes among `planes` that are cut
fn parts_of(planes: &[Plane]) -> HashMap<NodeId, Parts> {
    let mut all: HashMap<NodeId, Parts> = HashMap::new();
    for (i, plane) in planes.iter().enumerate() {
        let Some(part) = &plane.part else {
            continue;
        };
        let next = part.iter().cycle().skip(1);
        let twice: f64 = part
            .iter()
            .zip(next)
            .map(|(a, b)| a.x * b.y - b.x * a.y)
            .sum();
        let parts = all.entry(plane.node).or_insert(Parts {
            count: 0,
            largest: i,
            area: 0.0,
        });
        parts.count += 1;
        if twice.abs() > parts.area {
            (parts.largest, parts.area) = (i, twice.abs());
        }
    }
    all
}

/// What of a box that is in space goes into the frame with it
#[derive(Clone, Copy, PartialEq)]
enum Boxes {
    All,
    /// All but the other boxes of its 3D rendering context
    Own,
    /// Only those: its own back is to the viewer, and hidden
    Others,
}
