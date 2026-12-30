//! acrender: what the runs of a line add to the pieces of the inline elements they are in, for
//! [`draw_inline_backgrounds`](super::draw_inline_backgrounds). A run stretches the piece of each
//! element open around it (one with edges, between its edge boxes) and of each edge-less element
//! with something to draw it is in: added to every one of those pieces as it comes, a run costs
//! as much as spans are nested around it. Here a run goes to the innermost of them only, and
//! what a piece gathered is handed on to the one around it when it closes, when the elements a
//! run is in change, or at the end of the line, so that a line costs its runs and its pieces.
//! What each piece ends up with is what adding each run to it in turn gives

use acdom::maps::{HashMap, HashSet};
use std::collections::BTreeSet;

use acdom::NodeId;
use acdom::acss::values::display::{Display, Inside, Outside};
use acdom::node::{BaselineChains, BaselinePlace};

use super::{InlineFragment, InlinePaint, LinePart};

/// What some runs of a line add to a piece, the runs folded in the order they came
#[derive(Clone, Copy, Debug)]
pub(super) struct Cover {
    /// Where the first run starts: the piece's left when it covered nothing before
    first: f64,
    /// Where the leftmost run starts
    start: f64,
    right: f64,
    top: f64,
    bottom: f64,
    /// The first run on the baseline of the element the cover is kept for: where that run is
    /// among the boxes of the lines, and its baseline
    witness: Option<(BaselinePlace, f64)>,
}

impl Cover {
    /// A run from `x0` to `x1` whose content area is from `y0` to `y1`
    pub(super) fn run(x0: f64, x1: f64, y0: f64, y1: f64) -> Self {
        Self {
            first: x0,
            start: x0,
            right: x1,
            top: y0,
            bottom: y1,
            witness: None,
        }
    }

    /// The runs of `self`, then those of `later`
    fn then(self, later: Cover) -> Cover {
        Cover {
            first: self.first,
            start: self.start.min(later.start),
            right: self.right.max(later.right),
            top: self.top.min(later.top),
            bottom: self.bottom.max(later.bottom),
            witness: self.witness.or(later.witness),
        }
    }

    /// Kept for the element at `place`, around the one it was kept for: a run on that one's
    /// baseline is on this one's only when no box between shifts off its parent's baseline
    fn for_element(mut self, place: BaselinePlace) -> Cover {
        self.witness = self.witness.filter(|(run, _)| run.on_baseline_of(place));
        self
    }
}

/// `earlier`'s runs, then `later`'s
fn then(earlier: Option<Cover>, later: Option<Cover>) -> Option<Cover> {
    match (earlier, later) {
        (Some(earlier), Some(later)) => Some(earlier.then(later)),
        (earlier, later) => earlier.or(later),
    }
}

impl InlineFragment {
    /// Stretch the piece over the runs of `cover`, as covering each in turn does
    fn take(&mut self, cover: &Cover) {
        self.cover(cover.first, cover.right, cover.top, cover.bottom);
    }

    /// The piece of an edge-less element: stretched over the runs of `cover`, its baseline told
    /// by the first one on it, its start at the leftmost and its end at its right
    fn take_runs(&mut self, cover: &Cover) {
        self.take(cover);
        if let Some((_, baseline)) = cover.witness {
            self.witness(2, baseline);
        }
        self.start = self.start.map(|start| start.min(cover.start));
        self.end = Some(self.right);
    }
}

/// The pieces of the elements with edges open on a line (between their start and end edge
/// boxes, or carried on from the line before)
#[derive(Default)]
pub(super) struct OpenPieces {
    /// In the order they opened, each with what the runs since added to it and not to it yet,
    /// nor to the pieces it is in (each of the runs since an element opened is in all the pieces
    /// open then)
    open: Vec<(InlineFragment, Option<Cover>)>,
    ids: HashSet<NodeId>,
    /// The pieces carried on from the line before with no baseline yet, the deepest last: a run
    /// on the baseline of an element is on that of each deeper one, so those a run tells their
    /// baseline are the last few
    waiting: Vec<(u32, BaselinePlace, NodeId)>,
    /// The baseline of the first run of each element's own text since it opened
    own: HashMap<NodeId, f64>,
    /// The baseline of the first run on each waiting element's baseline
    on_baseline: HashMap<NodeId, f64>,
}

impl OpenPieces {
    /// A line starts with the pieces carried on from the one before, in the order they opened
    pub(super) fn start_line(&mut self, carried: impl Iterator<Item = InlineFragment>) {
        for fragment in carried {
            self.ids.insert(fragment.node);
            if fragment.baseline.is_none() {
                self.waiting
                    .push((fragment.place.depth(), fragment.place, fragment.node));
            }
            self.open.push((fragment, None));
        }
        self.waiting.sort_by_key(|&(depth, ..)| depth);
    }

    pub(super) fn contains(&self, id: NodeId) -> bool {
        self.ids.contains(&id)
    }

    /// The start edge of an element: its piece opens
    pub(super) fn open(&mut self, fragment: InlineFragment) {
        self.ids.insert(fragment.node);
        self.open.push((fragment, None));
    }

    /// The end edge of the element `id`: its piece, stretched over the runs since it opened
    pub(super) fn close(&mut self, id: NodeId) -> Option<InlineFragment> {
        if !self.ids.remove(&id) {
            return None;
        }
        let at = self.open.iter().rposition(|(f, _)| f.node == id)?;
        // the runs since it opened went to it or to a piece opened after it (the last, when the
        // elements nest)
        let gathered = self.open[at..].iter().fold(None, |gathered, &(_, cover)| {
            #[cfg(test)]
            super::steps::step();
            then(gathered, cover)
        });
        let (mut fragment, own) = self.open.remove(at);
        // its own runs are in the piece it was opened in too, before those of the pieces opened
        // after it, which go there when they close
        if let Some((_, below)) = at.checked_sub(1).and_then(|below| self.open.get_mut(below)) {
            *below = then(*below, own);
        }
        if let Some(cover) = gathered {
            fragment.take(&cover);
        }
        self.witnesses(&mut fragment);
        Some(fragment)
    }

    /// A run of the text of `node` (at `place`, on `baseline`) covering `cover`
    pub(super) fn add_run(
        &mut self,
        (node, place, baseline): (NodeId, BaselinePlace, f64),
        cover: Cover,
    ) {
        if let Some((_, last)) = self.open.last_mut() {
            *last = then(*last, Some(cover));
        }
        if self.ids.contains(&node) {
            self.own.entry(node).or_insert(baseline);
        }
        while let Some(&(_, waiting, id)) = self.waiting.last()
            && place.on_baseline_of(waiting)
        {
            self.waiting.pop();
            self.on_baseline.entry(id).or_insert(baseline);
        }
    }

    /// The end of the line: the pieces still open, sliced there, in the order they opened
    pub(super) fn end_line(&mut self) -> Vec<InlineFragment> {
        let mut gathered = None;
        for (fragment, cover) in self.open.iter_mut().rev() {
            #[cfg(test)]
            super::steps::step();
            gathered = then(*cover, gathered);
            if let Some(cover) = &gathered {
                fragment.take(cover);
            }
        }
        let mut open: Vec<InlineFragment> = self.open.drain(..).map(|(f, _)| f).collect();
        for fragment in &mut open {
            self.witnesses(fragment);
        }
        self.ids.clear();
        self.waiting.clear();
        self.own.clear();
        self.on_baseline.clear();
        open
    }

    /// What the runs told of the baseline of a piece that closes
    fn witnesses(&mut self, fragment: &mut InlineFragment) {
        if let Some(baseline) = self.own.remove(&fragment.node) {
            fragment.witness(0, baseline);
        }
        if let Some(baseline) = self.on_baseline.remove(&fragment.node) {
            fragment.witness(2, baseline);
        }
    }
}

/// What the walk up from a run does at a node
enum Step {
    /// An element whose piece the run stretches (drawn in this pass, an inline box, with
    /// something to draw)
    Painter,
    /// Not one: on to its parent
    Skip,
    /// The inline root, or a box drawn in this pass that is not an inline box: the walk ends
    End,
}

/// The elements with something to draw that runs are in, up from a run to its inline root:
/// each node is looked at once
pub(super) struct PainterWalk<'a> {
    doc: &'a acdom::BaseDocument,
    root: NodeId,
    part: LinePart<'a>,
    what: InlinePaint,
    /// The first painter at or above each node looked at
    first: HashMap<NodeId, Option<NodeId>>,
}

impl<'a> PainterWalk<'a> {
    pub(super) fn new(
        doc: &'a acdom::BaseDocument,
        root: NodeId,
        part: LinePart<'a>,
        what: InlinePaint,
    ) -> Self {
        Self {
            doc,
            root,
            part,
            what,
            first: HashMap::default(),
        }
    }

    /// What the walk does at `id`, and its parent
    fn step(&self, id: NodeId) -> (Step, Option<NodeId>) {
        #[cfg(test)]
        super::steps::step();
        if id == self.root {
            return (Step::End, None);
        }
        let node = self.doc.get_node(id);
        let parent = node.and_then(|n| n.parent);
        // (inline boxes only: the walk stops at the first box that is not one, as the inline
        // root may be an anonymous block that is not a DOM ancestor)
        if !self.part.draws(id) {
            return (Step::Skip, parent);
        }
        let Some(style) = node.and_then(|n| n.style()).filter(|s| {
            matches!(
                s.groups.display(),
                Display::Pair {
                    outside: Outside::Inline,
                    inside: Inside::Flow,
                    ..
                }
            )
        }) else {
            return (Step::End, None);
        };
        match self.what.paints(style) {
            true => (Step::Painter, parent),
            false => (Step::Skip, parent),
        }
    }

    /// The first painter at or above `id`, below the inline root
    fn first_at(&mut self, id: Option<NodeId>) -> Option<NodeId> {
        let mut path = Vec::new();
        let mut at = id;
        let found = loop {
            let Some(id) = at else {
                break None;
            };
            if let Some(&found) = self.first.get(&id) {
                break found;
            }
            path.push(id);
            match self.step(id) {
                (Step::Painter, _) => break Some(id),
                (Step::End, _) => break None,
                (Step::Skip, parent) => at = parent,
            }
        };
        for id in path {
            self.first.insert(id, found);
        }
        found
    }

    /// The first painter above the painter `id`
    fn above(&mut self, id: NodeId) -> Option<NodeId> {
        let parent = self.doc.get_node(id).and_then(|n| n.parent);
        self.first_at(parent)
    }
}

/// The elements with something to draw that the last run of a line is in, each with its piece of
/// the line: an edge-less one's, or that of one with edges when it is not open there (its edge
/// pieces draw it while it is)
#[derive(Default)]
pub(super) struct Painters {
    /// Outermost first
    chain: Vec<Painter>,
    at: HashMap<NodeId, usize>,
    /// Those not open with no piece on the line yet: the next run is in them and gives them one
    needy: BTreeSet<usize>,
    /// The painters from here in have gathered nothing (spans closing one after another hand on
    /// what they gathered once, not each time one closes)
    idle_from: usize,
}

struct Painter {
    id: NodeId,
    place: BaselinePlace,
    /// Its piece of the line (in the line's pieces of edge-less elements), once a run gave it one
    piece: Option<usize>,
    /// What the runs added to it and to the painters around it, and not to them yet: the runs
    /// since it was the innermost (each run goes to the innermost), and what the painters it
    /// held then gathered
    cover: Option<Cover>,
}

impl Painters {
    /// A line starts: each painter needs a piece of it, but those open on it
    pub(super) fn start_line(&mut self, open: &OpenPieces) {
        self.needy = (0..self.chain.len())
            .filter(|&i| !open.contains(self.chain[i].id))
            .collect();
    }

    /// Before a run of `node`: the painters it is in are the chain. Those the last run was in
    /// and this one is not hand on what they gathered
    pub(super) fn enter(
        &mut self,
        node: NodeId,
        (walk, chains): (&mut PainterWalk, &mut BaselineChains),
        open: &OpenPieces,
        pieces: &mut [InlineFragment],
    ) {
        let mut fresh = Vec::new();
        let mut at = walk.first_at(Some(node));
        let keep = loop {
            let Some(id) = at else {
                break 0;
            };
            if let Some(&i) = self.at.get(&id) {
                break i + 1;
            }
            fresh.push(id);
            at = walk.above(id);
        };
        if keep < self.chain.len() {
            self.flush(keep, open, pieces);
            for painter in self.chain.drain(keep..) {
                self.at.remove(&painter.id);
            }
            self.needy.split_off(&keep);
        }
        self.idle_from = self.idle_from.min(self.chain.len());
        for id in fresh.into_iter().rev() {
            if !open.contains(id) {
                self.needy.insert(self.chain.len());
            }
            self.at.insert(id, self.chain.len());
            self.chain.push(Painter {
                id,
                place: chains.place(id),
                piece: None,
                cover: None,
            });
        }
    }

    /// Each painter the run is in with no piece on the line and not open gets one, the
    /// outermost first, from `new_piece` (given the element and its place, it gives the piece's
    /// index in `pieces`)
    pub(super) fn place_pieces(
        &mut self,
        mut new_piece: impl FnMut((NodeId, BaselinePlace)) -> usize,
    ) {
        for i in std::mem::take(&mut self.needy) {
            let painter = &mut self.chain[i];
            painter.piece = Some(new_piece((painter.id, painter.place)));
        }
    }

    /// A run of the text of `node` (at `place`, on `baseline`) covering `cover`: it goes to
    /// the innermost painter it is in
    pub(super) fn add_run(
        &mut self,
        (node, place, baseline): (NodeId, BaselinePlace, f64),
        cover: Cover,
        open: &OpenPieces,
        pieces: &mut [InlineFragment],
    ) {
        let Some(last) = self.chain.last_mut() else {
            return;
        };
        if last.id == node
            && !open.contains(node)
            && let Some(piece) = last.piece
        {
            pieces[piece].witness(0, baseline);
        }
        let cover = Cover {
            witness: place
                .on_baseline_of(last.place)
                .then_some((place, baseline)),
            ..cover
        };
        last.cover = then(last.cover, Some(cover));
        self.idle_from = self.chain.len();
    }

    /// Before the element `id` opens or closes: what the runs gave it and the painters in it goes
    /// to their pieces while it is still open, or not, as it was for those runs
    pub(super) fn before_toggle(
        &mut self,
        id: NodeId,
        open: &OpenPieces,
        pieces: &mut [InlineFragment],
    ) {
        if let Some(&i) = self.at.get(&id) {
            self.flush(i, open, pieces);
        }
    }

    /// After the element `id` opened or closed: a painter that closed with no piece on the line
    /// gets one at the next run in it
    pub(super) fn after_toggle(&mut self, id: NodeId, open: &OpenPieces) {
        if let Some(&i) = self.at.get(&id) {
            match open.contains(id) || self.chain[i].piece.is_some() {
                true => self.needy.remove(&i),
                false => self.needy.insert(i),
            };
        }
    }

    /// The end of the line: each painter's piece has what its runs gave it
    pub(super) fn end_line(&mut self, open: &OpenPieces, pieces: &mut [InlineFragment]) {
        self.flush(0, open, pieces);
        for painter in &mut self.chain {
            painter.piece = None;
        }
    }

    /// What the painters from `from` in gathered goes to their pieces (those not open), and on
    /// to the painter around them
    fn flush(&mut self, from: usize, open: &OpenPieces, pieces: &mut [InlineFragment]) {
        let mut gathered = None;
        let to = self.idle_from.max(from);
        self.idle_from = self.idle_from.min(from);
        for painter in self.chain[from..to].iter_mut().rev() {
            #[cfg(test)]
            super::steps::step();
            gathered = then(painter.cover.take(), gathered).map(|c| c.for_element(painter.place));
            if let (Some(cover), Some(piece)) = (&gathered, painter.piece)
                && !open.contains(painter.id)
            {
                pieces[piece].take_runs(cover);
            }
        }
        if let Some(around) = from.checked_sub(1).and_then(|i| self.chain.get_mut(i)) {
            around.cover = then(around.cover, gathered);
        }
    }
}
