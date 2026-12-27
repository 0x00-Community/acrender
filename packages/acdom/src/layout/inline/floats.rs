//! acrender: the lines of an inline root beside the floats of its block formatting context
//! (CSS2 §9.5): each line is as wide as the floats beside it leave it, and moves down past them
//! when what is in it does not fit there.

use parley::layout::{BreakLines, BreakerState, LineBreakData};
use taffy::{
    AvailableSpace, BlockContext, BlockItemStyle as _, Clear, ContentSlot, CoreStyle as _,
    Direction, Float, FloatDirection, LayoutInput, LayoutOutput, LayoutPartialTree as _,
    MaybeResolve as _, OofCandidates, Point, ResolveOrZero as _, Size,
};

use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::TextBrush;
use crate::traits::node_id::NodeId;

use super::boxes::inline_box_inputs;

/// What rounding may make a line longer than the room it was measured for, in device pixels.
const SLACK: f32 = 0.01;

/// A float of an inline root that is measured but not placed yet.
pub(super) struct MeasuredFloat {
    node: NodeId,
    output: LayoutOutput,
    direction: FloatDirection,
    clear: Clear,
    margin: taffy::Rect<f32>,
    /// How far `position: relative` moves it.
    offset: Point<f32>,
}

/// Where the line being broken goes, among the floats placed so far.
pub(super) struct LinesBesideFloats {
    /// The width of the content box, in device pixels.
    width: f32,
    scale: f32,
    /// Whether the root's text wraps: a line of one that does not stays beside the floats, however
    /// long it is, as in Chrome.
    wraps: bool,
    /// The room the line is broken in, in CSS pixels.
    pub slot: ContentSlot,
    /// The height the room is looked for, as high as the line came out in a wider one.
    height: f32,
    /// The breaker where the line starts, for a line that starts beside floats.
    start: Option<BreakerState>,
    /// How far the line has moved down, in device pixels; the same of the line before it, and of
    /// all the lines before it together.
    moved: f32,
    pub skipped_last: f32,
    pub skipped: f32,
    /// How many of the root's floats (in tree order) are placed.
    pub placed: usize,
    /// The floats met in the line that go below it.
    pub waiting: Vec<(usize, MeasuredFloat)>,
}

impl LinesBesideFloats {
    pub fn new(width: f32, scale: f32, wraps: bool) -> Self {
        Self {
            width,
            scale,
            wraps,
            slot: ContentSlot::default(),
            height: 0.0,
            start: None,
            moved: 0.0,
            skipped_last: 0.0,
            skipped: 0.0,
            placed: 0,
            waiting: Vec::new(),
        }
    }

    /// Starts a line at the bottom of the lines there are.
    pub fn start(&mut self, breaker: &mut BreakLines<'_, TextBrush>, block: &BlockContext<'_>) {
        self.skipped_last = std::mem::take(&mut self.moved);
        self.skipped += self.skipped_last;
        self.height = 0.0;
        let y = breaker.state().line_y() as f32 / self.scale;
        self.slot = block.find_content_slot(y, 0.0, Clear::None, None);
        self.take(breaker);
        self.keep_start(breaker);
    }

    /// Keeps the breaker as it is, before anything in the line, to break the line again from.
    fn keep_start(&mut self, breaker: &BreakLines<'_, TextBrush>) {
        match (self.slot.segment_id, &mut self.start) {
            (None, start) => *start = None,
            (Some(_), Some(start)) => start.clone_from(breaker.state()),
            (Some(_), start) => *start = Some(breaker.state().clone()),
        }
    }

    /// Whether the root's float `index` has its place already: a line that ends before a float it
    /// has met leaves it to the next line to meet again.
    pub fn has_placed(&self, index: usize) -> bool {
        index < self.placed || self.waiting.iter().any(|(waiting, _)| *waiting == index)
    }

    /// Whether `float`, met `advance` into the line (after `indent`, in CSS pixels), goes below it.
    pub fn waits(
        &self,
        breaker: &BreakLines<'_, TextBrush>,
        advance: f32,
        indent: f32,
        float: &MeasuredFloat,
    ) -> bool {
        let width = float.output.size.width + float.margin.left + float.margin.right;
        let taken = advance + indent.max(0.0) * self.scale + width * self.scale;
        advance > 0.0
            && (!self.waiting.is_empty() || taken > breaker.state().line_max_advance() + SLACK)
    }

    /// Takes the room of the line again, after a float was placed beside it, `advance` into it.
    pub fn look_again(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        block: &BlockContext<'_>,
        advance: f32,
    ) {
        self.slot = block.find_content_slot(self.slot.y, self.height, Clear::None, None);
        self.take(breaker);
        if advance == 0.0 {
            self.keep_start(breaker);
        }
    }

    /// Whether `line`, just broken, does not fit where it is, in width or beside all of its
    /// height, and is to be broken again: the breaker is back at its start then, in the next room.
    /// The hyphen it ends with is `hyphen` wide.
    pub fn moves_down(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        block: &BlockContext<'_>,
        line: &LineBreakData,
        hyphen: f32,
    ) -> bool {
        let Some(start) = &self.start else {
            return false;
        };
        let metrics = &line.metrics;
        let width = metrics.indent.max(0.0) + metrics.advance - metrics.hanging_advance + hyphen;
        let height = metrics.line_height / self.scale;
        let fits = |slot: &ContentSlot| {
            !self.wraps
                || slot.segment_id.is_none()
                || width <= slot.width.max(0.0) * self.scale + 2.0 * SLACK
        };
        let mut slot = self.slot;
        if fits(&slot) {
            if height <= self.height.max(slot.height) + SLACK {
                return false;
            }
            self.height = height;
            slot = block.find_content_slot(slot.y, height, Clear::None, None);
        } else {
            // (what does not fit has no place to break before that: it needs all of its width)
            while !fits(&slot) {
                slot = block.find_content_slot(slot.y, self.height, Clear::None, slot.segment_id);
                if slot.segment_id.is_none() {
                    // (below all the floats, which Taffy leaves at the `y` asked for)
                    let bottom = block.cleared_threshold(Clear::Both);
                    slot.y = bottom.map_or(slot.y, |bottom| bottom.max(slot.y));
                }
            }
        }
        breaker.revert_to(start.clone());
        self.waiting.clear();
        self.moved += ((slot.y - self.slot.y) * self.scale).max(0.0);
        self.slot = slot;
        self.take(breaker);
        true
    }

    /// Puts the breaker's line in `slot`.
    fn take(&self, breaker: &mut BreakLines<'_, TextBrush>) {
        let slot = &self.slot;
        let state = breaker.state_mut();
        if slot.segment_id.is_none() {
            state.set_line_x(0.0);
            state.set_line_max_advance(self.width + SLACK);
        } else {
            state.set_line_x(slot.x * self.scale);
            state.set_line_max_advance(slot.width.max(0.0) * self.scale + SLACK);
        }
        let top = f64::from(slot.y * self.scale);
        if top > state.line_y() + f64::from(SLACK) {
            state.set_line_y(top);
        }
    }
}

impl LayoutPassState<'_> {
    /// Lays out the float `node` of an inline root whose content box is as wide as `inputs` say;
    /// `None` for an out-of-flow box, which has no place among the lines.
    pub(super) fn measure_float(
        &mut self,
        node: NodeId,
        inputs: LayoutInput,
        container: Direction,
    ) -> Option<MeasuredFloat> {
        let style = self.child_layout_style(&self.nodes[node]);
        if style.position().is_out_of_flow() {
            return None;
        }
        let direction = match style.float() {
            Float::Left => FloatDirection::Left,
            Float::Right => FloatDirection::Right,
            Float::None => return None,
        };
        let clear = style.clear();
        let margin = style
            .margin()
            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
        let offset = relative_offset(&style, inputs.parent_size, container);
        let inputs = LayoutInput {
            available_space: Size {
                height: AvailableSpace::MaxContent,
                ..inputs.available_space
            },
            ..inputs
        };
        let inputs = inline_box_inputs(style.size().width, margin, inputs);
        drop(style);
        let output = self.compute_child_layout(crate::taffy_node_id(node), inputs);
        Some(MeasuredFloat {
            node,
            output,
            direction,
            clear,
            margin,
            offset,
        })
    }

    /// Places `float` at `top` or below it, in a root whose content box is `inset` into it.
    pub(super) fn place_float(
        &mut self,
        float: MeasuredFloat,
        top: f32,
        inset: taffy::Rect<f32>,
        block: &mut BlockContext<'_>,
        candidates: &mut OofCandidates,
    ) {
        let MeasuredFloat {
            node,
            mut output,
            direction,
            clear,
            margin,
            offset,
        } = float;
        // (relative to the content box)
        let place = block.place_floated_box(
            crate::taffy_node_id(node).into(),
            output.size + margin.sum_axes(),
            top,
            direction,
            clear,
            false,
        );
        let location = Point {
            x: place.x + margin.left + inset.left + offset.x,
            y: place.y + margin.top + inset.top + offset.y,
        };
        let layout = self.nodes[node].unrounded_layout_mut();
        layout.size = output.size;
        layout.scrollable_overflow_rect = output.scrollable_overflow_rect;
        layout.location = location;
        layout.margin = margin;
        // Translate anchors from item-relative to container-relative coordinates and collect
        // candidates bubbled from the float's subtree
        if !output.oof_candidates.is_empty() {
            output.oof_candidates.translate(location);
            candidates.append(&mut output.oof_candidates);
        }
    }
}

/// acrender: how far `position: relative` moves a box in a container of `size`
fn relative_offset(
    style: &crate::layout::taffy_style::LayoutStyle<'_>,
    size: Size<Option<f32>>,
    direction: Direction,
) -> Point<f32> {
    if style.position() != taffy::Position::Relative {
        return Point::ZERO;
    }
    let inset = style.inset();
    let along =
        |side: taffy::LengthPercentageAuto| side.maybe_resolve(size.width, resolve_calc_value);
    let down =
        |side: taffy::LengthPercentageAuto| side.maybe_resolve(size.height, resolve_calc_value);
    let (left, right) = (along(inset.left), along(inset.right).map(|right| -right));
    let (top, bottom) = (down(inset.top), down(inset.bottom).map(|bottom| -bottom));
    let x = match direction.is_rtl() {
        true => right.or(left),
        false => left.or(right),
    };
    Point {
        x: x.unwrap_or(0.0),
        y: top.or(bottom).unwrap_or(0.0),
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    const STYLE: &str = "body { margin: 0; width: 200px; font: 0/20px monospace } \
                         i { display: inline-block; width: 60px; height: 10px; vertical-align: top }";

    fn page(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!("<!DOCTYPE html><style>{STYLE}</style>{body}");
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The border boxes of the elements of class `r`: x, y, width and height
    fn boxes(doc: &BaseDocument) -> Vec<[f32; 4]> {
        let found = doc.query_selector_all(".r").unwrap();
        let of = |id: &crate::NodeId| {
            let node = &doc.nodes[*id];
            let at = node.absolute_position(0.0, 0.0);
            let size = node.final_layout().size;
            [at.x, at.y, size.width, size.height]
        };
        found.iter().map(of).collect()
    }

    /// What Chrome 159 gives
    #[test]
    fn lines_go_beside_floats_or_below_them() {
        let cases: &[(&str, &str, &[[f32; 4]])] = &[
            (
                "a word that does not fit beside a float",
                "<div class=r style='float:left;width:150px;height:30px'></div><i class=r></i> <i class=r></i>",
                &[
                    [0.0, 0.0, 150.0, 30.0],
                    [0.0, 30.0, 60.0, 10.0],
                    [60.0, 30.0, 60.0, 10.0],
                ],
            ),
            (
                "words that fit beside one",
                "<div class=r style='float:left;width:70px;height:30px'></div><i class=r></i> <i class=r></i> <i class=r></i> <i class=r></i> <i class=r></i>",
                &[
                    [0.0, 0.0, 70.0, 30.0],
                    [70.0, 0.0, 60.0, 10.0],
                    [130.0, 0.0, 60.0, 10.0],
                    [70.0, 20.0, 60.0, 10.0],
                    [130.0, 20.0, 60.0, 10.0],
                    [0.0, 40.0, 60.0, 10.0],
                ],
            ),
            (
                "in the first room wide enough",
                "<div class=r style='float:left;width:100px;height:25px'></div><div class=r style='float:right;width:50px;height:55px'></div><i class=r></i> <i class=r></i> <i class=r></i>",
                &[
                    [0.0, 0.0, 100.0, 25.0],
                    [150.0, 0.0, 50.0, 55.0],
                    [0.0, 25.0, 60.0, 10.0],
                    [60.0, 25.0, 60.0, 10.0],
                    [0.0, 45.0, 60.0, 10.0],
                ],
            ),
            (
                "a float with no room beside the words before it",
                "<i class=r></i> <i class=r></i><div class=r style='float:left;width:100px;height:30px'></div> <i class=r></i>",
                &[
                    [0.0, 0.0, 60.0, 10.0],
                    [60.0, 0.0, 60.0, 10.0],
                    [0.0, 20.0, 100.0, 30.0],
                    [120.0, 0.0, 60.0, 10.0],
                ],
            ),
            (
                "one with room",
                "<i class=r></i> <div class=r style='float:left;width:100px;height:30px'></div><i class=r></i> <i class=r></i>",
                &[
                    [100.0, 0.0, 60.0, 10.0],
                    [0.0, 0.0, 100.0, 30.0],
                    [100.0, 20.0, 60.0, 10.0],
                    [0.0, 40.0, 60.0, 10.0],
                ],
            ),
            (
                "the floats after one that waits",
                "<i class=r></i> <i class=r></i><div class=r style='float:right;width:100px;height:30px'></div><div class=r style='float:left;width:10px;height:10px'></div> <i class=r></i>",
                &[
                    [0.0, 0.0, 60.0, 10.0],
                    [60.0, 0.0, 60.0, 10.0],
                    [100.0, 20.0, 100.0, 30.0],
                    [0.0, 20.0, 10.0, 10.0],
                    [120.0, 0.0, 60.0, 10.0],
                ],
            ),
            (
                "as high as the line is",
                "<div class=r style='float:left;width:50px;height:5px'></div><div class=r style='float:left;width:150px;height:30px;clear:left'></div><i class=r style='height:20px'></i> <i class=r></i>",
                &[
                    [0.0, 0.0, 50.0, 5.0],
                    [0.0, 5.0, 150.0, 30.0],
                    [0.0, 35.0, 60.0, 20.0],
                    [60.0, 35.0, 60.0, 10.0],
                ],
            ),
            (
                "text that does not wrap stays",
                "<span style='white-space:pre'></span><div class=r style='white-space:nowrap'><div class=r style='float:left;width:150px;height:30px'></div><i class=r></i> <i class=r></i></div>",
                &[
                    [0.0, 0.0, 200.0, 20.0],
                    [0.0, 0.0, 150.0, 30.0],
                    [150.0, 0.0, 60.0, 10.0],
                    [210.0, 0.0, 60.0, 10.0],
                ],
            ),
            (
                "the lines of a block beside a float of another",
                "<div class=r style='float:left;width:150px;height:30px'></div><div class=r><i class=r></i></div>",
                &[
                    [0.0, 0.0, 150.0, 30.0],
                    [0.0, 0.0, 200.0, 50.0],
                    [0.0, 30.0, 60.0, 10.0],
                ],
            ),
            (
                "a float sized by its contents in the room there is",
                "<i class=r></i> <div class=r style='float:left'><i class=r></i> <i class=r></i> <i class=r></i> <i class=r></i></div>",
                &[
                    [0.0, 0.0, 60.0, 10.0],
                    [0.0, 20.0, 200.0, 40.0],
                    [0.0, 20.0, 60.0, 10.0],
                    [60.0, 20.0, 60.0, 10.0],
                    [120.0, 20.0, 60.0, 10.0],
                    [0.0, 40.0, 60.0, 10.0],
                ],
            ),
            (
                "percentage margins, of the width",
                "<i class=r></i> <div class=r style='float:left;width:20px;height:20px;margin:10%'></div><i class=r></i>",
                &[
                    [60.0, 0.0, 60.0, 10.0],
                    [20.0, 20.0, 20.0, 20.0],
                    [120.0, 0.0, 60.0, 10.0],
                ],
            ),
            (
                "a relatively positioned float",
                "<div class=r style='float:left;width:20px;height:20px;position:relative;left:5px;top:7px'></div><i class=r></i>",
                &[[5.0, 7.0, 20.0, 20.0], [20.0, 0.0, 60.0, 10.0]],
            ),
        ];
        for (name, body, expected) in cases {
            assert_eq!(boxes(&page(body)), *expected, "{name}");
        }
    }

    /// Blocks that are laid out again beside floats of ones that are not, and the other way round:
    /// what Chrome 159 gives
    #[test]
    fn what_changes_later_stays_beside_floats() {
        let body = "<div><b style='float:left;width:50px;height:10px'></b></div>\
                    <div><i class=r></i> <i class=r></i> <i class=r></i> <i class=r></i></div>\
                    <div><div><i class=r></i></div></div><p style='margin:0'><i class=r></i></p>";
        let mut doc = page(body);
        let node = |doc: &BaseDocument, name: &str| doc.query_selector(name).unwrap().unwrap();
        let (float, last) = (node(&doc, "b"), node(&doc, "p"));
        let mut then = |node: crate::NodeId, css: &str| {
            let style = markup5ever::QualName::new(
                None,
                markup5ever::ns!(),
                markup5ever::local_name!("style"),
            );
            doc.mutate().set_attribute(node, style, css);
            doc.resolve(0.0);
            let places = boxes(&doc).iter().map(|[x, y, ..]| (*x, *y)).collect();
            let places: Vec<(f32, f32)> = places;
            places
        };
        let two = |x: f32, y: f32| [(x, y), (x + 60.0, y)];
        let low = [
            &two(50.0, 0.0)[..],
            &two(0.0, 20.0),
            &[(0.0, 40.0), (0.0, 60.0)],
        ]
        .concat();
        assert_eq!(then(last, "margin:0;color:red"), low);
        let high = [
            &two(50.0, 0.0)[..],
            &two(50.0, 20.0),
            &[(50.0, 40.0), (0.0, 60.0)],
        ]
        .concat();
        assert_eq!(then(float, "float:left;width:50px;height:50px"), high);
        assert_eq!(then(last, "margin:0;color:blue"), high);
        assert_eq!(then(last, "margin:0;width:90px"), high);
        assert_eq!(then(float, "float:left;width:50px;height:10px"), low);
        let none = [
            (0.0, 0.0),
            (60.0, 0.0),
            (120.0, 0.0),
            (0.0, 20.0),
            (0.0, 40.0),
            (0.0, 60.0),
        ];
        assert_eq!(then(float, "display:none"), none);
        assert_eq!(then(float, "float:left;width:50px;height:50px"), high);
    }

    /// What a float takes of the page is in the scrollable overflow of the text it is in
    #[test]
    fn a_float_can_be_scrolled_to() {
        let body = "<div class=r style='height:30px;overflow:auto'><i></i>\
                    <div style='float:left;width:300px;height:80px'></div></div>";
        let doc = page(body);
        let id = doc.query_selector_all(".r").unwrap()[0];
        let reach = doc.nodes[id].final_layout().scrollable_overflow_rect;
        assert_eq!((reach.right(), reach.bottom()), (300.0, 100.0));
    }
}
