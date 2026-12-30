//! acrender: what a hit test meets on its way down, and what of the lines of an inline root is at
//! a point

use acss::ComputedStyle;
use acss::properties::keywords::{Interactivity, PointerEvents};
use kurbo::Point;
use parley::PositionedLayoutItem;

use super::{InlineEdge, Node, ResizerHit, ScrollbarRef, hanging_white_space, outside_hanging};
use crate::BaseDocument;
use crate::traits::events::HitResult;
use crate::traits::node_id::NodeId;

/// What a scroll container has over its content for the pointer
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum OverContent {
    Scrollbar(ScrollbarRef),
    Resizer(ResizerHit),
}

/// What a hit test meets: it goes down from the top, and [`met`](Self::met) tells at each box, run
/// of text and shape at the point whether it stops there
pub(crate) struct HitWalk<'d> {
    /// The document of the boxes, in which a `clip-path` may refer to a `<clipPath>`
    pub doc: Option<&'d BaseDocument>,
    /// What of the innermost scroll container takes the pointer at the point over its content
    pub over_content: Option<OverContent>,
    /// All that is at the point, from the top, each once, when all is asked for
    pub all: Option<Vec<HitResult>>,
    /// In a 3D rendering context: the point where `Space::map` puts its boxes
    pub in_space: Option<Point>,
    /// The boxes of the 3D rendering context are gone through one by one: a box is hit without the
    /// others in it
    pub alone: bool,
}

impl<'d> HitWalk<'d> {
    pub fn new(doc: Option<&'d BaseDocument>) -> Self {
        Self {
            doc,
            over_content: None,
            all: None,
            in_space: None,
            alone: false,
        }
    }

    /// A hit test that goes on to the bottom and keeps all it meets
    pub fn of_all(doc: &'d BaseDocument) -> Self {
        Self {
            all: Some(Vec::new()),
            ..Self::new(Some(doc))
        }
    }

    /// Takes in `hit`: the hit test ends with it, or keeps it and goes on (`None`)
    pub fn met(&mut self, hit: HitResult) -> Option<HitResult> {
        let Some(all) = &mut self.all else {
            return Some(hit);
        };
        let known = |met: &HitResult| (met.node_id, met.is_text) == (hit.node_id, hit.is_text);
        if !all.iter().any(known) {
            all.push(hit);
        }
        None
    }
}

/// Whether the device pixel `at` is in reaches into `from..to`: Chrome hits what is in the lines,
/// whose edges are between pixels, by the pixel the point is in
fn meets(at: f32, from: f32, to: f32) -> bool {
    let pixel = at.floor();
    from < pixel + 1.0 && to > pixel
}

/// Whether `at` is in the convex polygon `part`
fn is_in(part: &[Point], at: Point) -> bool {
    let next = part.iter().cycle().skip(1);
    let mut sides = part.iter().zip(next).map(|(a, b)| (*b - *a).cross(at - *a));
    let side = sides.next().unwrap_or_default();
    sides.all(|other| other * side >= 0.0)
}

/// What of an element with this style takes hits: nothing of an inert one
pub(crate) fn pointer_events(style: &ComputedStyle) -> PointerEvents {
    match *style.groups.interactivity() {
        Interactivity::Inert => PointerEvents::None,
        Interactivity::Auto => *style.groups.pointer_events(),
    }
}

impl Node {
    /// [`hit_inner`](Self::hit_inner) for a box in space, `at` in device pixels from the top left
    /// of its border box before any transform
    pub(super) fn hit_in_space(
        &self,
        space: &crate::Space,
        at: Point,
        scale: f64,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        if space.root != self.id {
            return self.hit_plane(space, scale, walk);
        }
        let around = (walk.in_space.replace(at), std::mem::take(&mut walk.alone));
        let hit = match space.planes() {
            None => self.hit_plane(space, scale, walk),
            Some(planes) => {
                walk.alone = true;
                let drawn = (planes.iter().rev())
                    .filter(|plane| plane.part.as_ref().is_none_or(|part| is_in(part, at)))
                    .map(|plane| plane.node);
                let bare = space.bare().iter().rev().copied();
                drawn.chain(bare).find_map(|id| {
                    let node = self.tree().get(id)?;
                    node.hit_plane(node.space()?, scale, walk)
                })
            }
        };
        (walk.in_space, walk.alone) = around;
        hit
    }

    /// What of the box's own plane is at the point, and of those of the boxes of its 3D rendering
    /// context in it
    fn hit_plane(&self, space: &crate::Space, scale: f64, walk: &mut HitWalk) -> Option<HitResult> {
        let at = walk.in_space?;
        let own = (!space.hidden).then(|| space.map.seen_at(at)).flatten();
        if let Some(own) = own {
            let (x, y) = ((own.x / scale) as f32, (own.y / scale) as f32);
            return self.hit_local(x, y, scale, walk);
        }
        if walk.alone {
            return None;
        }
        // its plane is not seen there, but the others may be
        let layers = self.stacking_context.as_deref()?.children.iter().rev();
        layers
            .filter_map(|layer| self.tree().get(layer.node_id))
            .find_map(|node| {
                let space = node.space_of_other()?;
                crate::with_stack(|| node.hit_plane(space, scale, walk))
            })
    }

    /// [`hit_lines`](Self::hit_lines), and this box itself for its outside marker as a list item
    pub(super) fn hit_marker_and_lines(
        &self,
        x: f32,
        y: f32,
        scale: f64,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        if let Some(hit) = self.hit_lines(x, y, walk) {
            return Some(hit);
        }
        let on_marker = || {
            let area = self.outside_marker_target()?;
            let (x, y) = (x * scale as f32, y * scale as f32);
            Some(meets(x, area.left, area.right) && meets(y, area.top, area.bottom))
        };
        if self.lets_hits_through() || on_marker() != Some(true) {
            return None;
        }
        walk.met(HitResult {
            node_id: self.id,
            x,
            y,
            is_text: false,
            inline_root: None,
        })
    }

    /// Hit-tests this box's own inline content at `(x, y)` (its border-box space with its scroll
    /// applied), but for its positioned spans, which are layers ([`hit_span_layer`])
    ///
    /// [`hit_span_layer`]: Self::hit_span_layer
    fn hit_lines(&self, x: f32, y: f32, walk: &mut HitWalk) -> Option<HitResult> {
        if !self.flags.is_inline_root() || self.hides_contents() {
            return None;
        }
        self.hit_lines_of(None, x, y, walk)
    }

    /// The hit on this positioned inline span (see
    /// [`is_layered_inline`](Self::is_layered_inline)) at `(x, y)` in the border-box space of
    /// `root`, its inline root: what it draws of the lines itself (not the positioned spans in it,
    /// nor its atomic boxes, which are layers of their own), moved by its offsets
    pub(super) fn hit_span_layer(
        &self,
        root: &Node,
        x: f32,
        y: f32,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        if let Some(bounds) = self.inline_bounds()
            && self.cuts_off(x - bounds.x0 as f32, y - bounds.y0 as f32, walk)
        {
            return None;
        }
        root.hit_lines_of(Some(self), x, y, walk)
    }

    /// Hit-tests the lines of this inline root at `(x, y)` (its border-box space with its scroll
    /// applied), what the positioned span `layer` draws of them or, without one, what is in no
    /// positioned span: from the last line to the first, in each the text at the point, then the
    /// boxes of the inline elements there, inner before outer. As Chrome hits them, text is as
    /// tall as its font's content area and an element's box adds its vertical padding and border,
    /// whatever the height of the line, and collapsible white space a line ends with is not there
    fn hit_lines_of(
        &self,
        layer: Option<&Node>,
        x: f32,
        y: f32,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        let text = self.element_data()?.inline_layout_data.as_deref()?;
        let layout = &text.layout;
        let scale = layout.scale();
        let geometry = self.final_layout();
        let inset = geometry.padding + geometry.border;
        let layer_id = layer.map(|layer| layer.id);
        let shift = layer_id.map_or(taffy::Point::ZERO, |id| text.shift_of(id));
        // the point in the lines and how far they are moved, in device pixels
        let at = text.line_space().from_box(taffy::Point {
            x: x - inset.left,
            y: y - inset.top,
        });
        let (px, py) = (at.x * scale, at.y * scale);
        let (dx, dy) = (shift.x * scale, shift.y * scale);
        let hit = |node_id, is_text| HitResult {
            node_id,
            x: x - inset.left,
            y: y - inset.top,
            is_text,
            inline_root: Some(self.id),
        };
        let shown = text.clamp.unwrap_or(layout.len()).min(layout.len());
        for index in (0..shown).rev().filter(|index| text.shows_line(*index)) {
            let Some(line) = layout.get(index) else {
                continue;
            };
            let metrics = line.metrics();
            let reach = text.span_layers.reach * scale;
            let dy = dy + text.line_part(index);
            let (top, bottom) = (metrics.block_min_coord, metrics.block_max_coord);
            if !(top - reach..bottom + reach).contains(&(py - dy)) {
                continue;
            }
            // the items there, the last first
            let mut items: Vec<_> = (line.items())
                .filter_map(|item| {
                    #[cfg(test)]
                    crate::node::shift_work::step();
                    let (id, x0, x1) = match &item {
                        PositionedLayoutItem::GlyphRun(run) => (
                            run.style().brush.id,
                            run.offset(),
                            run.offset() + run.advance(),
                        ),
                        PositionedLayoutItem::InlineBox(b) => (
                            InlineEdge::of(b.id).map_or(NodeId::from_u64(b.id), |edge| edge.node),
                            b.x,
                            b.x + b.width,
                        ),
                    };
                    meets(px, dx + x0, dx + x1).then_some((id, item))
                })
                .collect();
            items.reverse();
            for (id, item) in &items {
                let id = *id;
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                if text.layer_of(id) != layer_id || self.with(id).lets_hits_through() {
                    continue;
                }
                let (ascent, descent) = text.font_height(run);
                let baseline = dy + run.baseline();
                let (top, bottom) = (baseline - ascent, baseline + descent);
                let hangs = || {
                    let strip = hanging_white_space(&line, layout.is_rtl());
                    let (x0, x1) = (run.offset(), run.offset() + run.advance());
                    !outside_hanging(x0, x1, strip).is_some_and(|(a, b)| meets(px, dx + a, dx + b))
                };
                if meets(py, top, bottom) && (self.with(id).preserves_white_space() || !hangs()) {
                    // acrender: text a slot was given is that of the host
                    let id = self.with(id).host_of_given().unwrap_or(id);
                    if let Some(met) = walk.met(hit(id, true)) {
                        return Some(met);
                    }
                }
            }
            let basis = match text.line_space().is_turned() {
                true => geometry.size.height - inset.top - inset.bottom,
                false => geometry.size.width - inset.left - inset.right,
            };
            // acrender: and the edges repeated on the line
            let repeated = (text.clones.on_line(index))
                .filter(|side| meets(px, dx + side.x0, dx + side.x1))
                .map(|side| side.node);
            let there = items.iter().map(|(id, _)| *id).chain(repeated);
            for element in there.flat_map(|id| self.inline_elements_from(id, layer)) {
                let of_layer = text.layer_of(element.id) == layer_id;
                if !of_layer || element.lets_hits_through() {
                    continue;
                }
                let lines = index..index + 1;
                let mut boxes = element.inline_fragment_boxes_on(self, text, basis, lines);
                let inside = boxes.any(|area| {
                    meets(px, area.left * scale, area.right * scale)
                        && meets(py, area.top * scale, area.bottom * scale)
                });
                if inside && let Some(met) = walk.met(hit(element.id, false)) {
                    return Some(met);
                }
            }
        }
        None
    }

    /// The non-atomic inline elements of this inline root that `id`, a node of its lines, is in,
    /// from the inside out (itself first, if it is one), up to `last`
    fn inline_elements_from<'a>(
        &'a self,
        id: NodeId,
        last: Option<&'a Node>,
    ) -> impl Iterator<Item = &'a Node> {
        let last = last.map(|last| last.id);
        let up = move |node: &&'a Node| {
            let next = node.parent.filter(|_| Some(node.id) != last)?;
            self.tree().get(next)
        };
        let first = self.tree().get(id);
        // an atomic box is in the elements around it
        let first = match first {
            Some(node) if node.is_element() && !self.is_in_lines(node) => up(&node),
            first => first,
        };
        std::iter::successors(first, up)
            .take_while(|node| self.is_in_lines(node))
            .filter(|node| node.is_non_atomic_inline())
    }

    /// Whether `node` has no box but its part of this inline root's lines, or that of its children
    fn is_in_lines(&self, node: &Node) -> bool {
        let contents =
            |node: &Node| (node.display_style()).is_some_and(|display| display.is_contents());
        node.id != self.id && (node.is_non_atomic_inline() || contents(node))
    }
}
