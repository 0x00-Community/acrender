//! acrender: what a hit test meets on its way down, and what of the lines of an inline root is at
//! a point

use acss::properties::keywords::{PointerEvents, Visibility};
use parley::PositionedLayoutItem;

use super::{InlineEdge, Node, ScrollbarRef, hanging_white_space, outside_hanging};
use crate::traits::events::HitResult;
use crate::traits::node_id::NodeId;

/// What a hit test meets: it goes down from the top, and [`met`](Self::met) tells at each box, run
/// of text and shape at the point whether it stops there
#[derive(Default)]
pub(crate) struct HitWalk {
    /// The innermost overlay scrollbar thumb at the point
    pub scrollbar: Option<ScrollbarRef>,
    /// All that is at the point, from the top, each once, when all is asked for
    pub all: Option<Vec<HitResult>>,
}

impl HitWalk {
    /// A hit test that goes on to the bottom and keeps all it meets
    pub fn of_all() -> Self {
        Self {
            all: Some(Vec::new()),
            ..Self::default()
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

impl Node {
    /// Whether `pointer-events` or `visibility` keeps this node's own boxes and text from hits
    fn lets_hits_through(&self) -> bool {
        self.style().is_some_and(|style| {
            *style.groups.pointer_events() == PointerEvents::None
                || *style.groups.visibility() != Visibility::Visible
        })
    }

    /// [`hit_lines`](Self::hit_lines), and this box itself for its outside marker as a list item
    pub(super) fn hit_marker_and_lines(
        &self,
        x: f32,
        y: f32,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        if let Some(hit) = self.hit_lines(x, y, walk) {
            return Some(hit);
        }
        let on_marker = || {
            let area = self.outside_marker_area()?;
            Some((area.left..area.right).contains(&x) && (area.top..area.bottom).contains(&y))
        };
        if self.lets_hits_through() || on_marker() != Some(true) {
            return None;
        }
        walk.met(HitResult {
            node_id: self.id,
            x,
            y,
            is_text: false,
        })
    }

    /// Hit-tests this box's own inline content at `(x, y)` (its border-box space with its scroll
    /// applied), but for its positioned spans, which are layers ([`hit_span_layer`])
    ///
    /// [`hit_span_layer`]: Self::hit_span_layer
    fn hit_lines(&self, x: f32, y: f32, walk: &mut HitWalk) -> Option<HitResult> {
        if !self.flags.is_inline_root() {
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
        // the point and where the lines start, in device pixels of the border box
        let (px, py) = (x * scale, y * scale);
        let (dx, dy) = (
            (inset.left + shift.x) * scale,
            (inset.top + text.block_offset + shift.y) * scale,
        );
        let hit = |node_id, is_text| HitResult {
            node_id,
            x: x - inset.left,
            y: y - inset.top,
            is_text,
        };
        let shown = text.clamp.unwrap_or(layout.len()).min(layout.len());
        for index in (0..shown).rev() {
            let Some(line) = layout.get(index) else {
                continue;
            };
            let metrics = line.metrics();
            let reach = text.span_layers.reach * scale;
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
                let font = run.span_metrics();
                let baseline = dy + run.baseline();
                let (top, bottom) = (baseline - font.ascent, baseline + font.descent);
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
            let origin = taffy::Point {
                x: inset.left,
                y: inset.top + text.block_offset,
            };
            let basis = geometry.size.width - inset.left - inset.right;
            let around = |(id, _): &(NodeId, _)| self.inline_elements_from(*id, layer);
            for element in items.iter().flat_map(around) {
                let of_layer = text.layer_of(element.id) == layer_id;
                if !of_layer || element.lets_hits_through() {
                    continue;
                }
                let lines = index..index + 1;
                let mut boxes =
                    element.inline_fragment_boxes_on(self, text, origin, basis, lines);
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
        let contents = |node: &Node| {
            (node.display_style()).is_some_and(|display| display.is_contents())
        };
        node.id != self.id && (node.is_non_atomic_inline() || contents(node))
    }
}
