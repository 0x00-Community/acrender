//! acrender: the lines of an inline root beside the floats of its block formatting context
//! (CSS2 §9.5): each line is as wide as the floats beside it leave it, and moves down past them
//! when what is in it does not fit there.

use parley::layout::{BreakLines, BreakReason, BreakerState, LineBreakData};
use taffy::{
    AvailableSpace, BlockContext, BlockFormattingContext, BlockItemStyle as _, Clear, ContentSlot,
    CoreStyle as _, Direction, Float, FloatDirection, LayoutInput, LayoutOutput,
    LayoutPartialTree as _, MaybeResolve as _, OofCandidates, Point, ResolveOrZero as _, Size,
};

use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::TextBrush;
use crate::traits::node_id::NodeId;

use super::boxes::inline_box_inputs;
use super::shapes::FloatShapes;

/// What rounding may make a line longer than the room it was measured for, in device pixels.
const SLACK: f32 = 0.01;

/// A float of an inline root that is measured but not placed yet.
pub(super) struct MeasuredFloat {
    pub node: NodeId,
    pub output: LayoutOutput,
    pub direction: FloatDirection,
    clear: Clear,
    pub margin: taffy::Rect<f32>,
    /// How far `position: relative` moves it.
    offset: Point<f32>,
    /// Where an initial letter goes, which is not at the top of its room.
    pub beside_lines: Option<BesideLines>,
}

/// Where a box beside lines goes that is placed by them, from the top of the first of them.
pub(super) struct BesideLines {
    pub top: f32,
    /// How far down it takes room from them.
    pub extent: f32,
    /// How far it is out of its room at the start of the lines.
    pub out: f32,
    /// Where the text of the first of them starts beside it (`LineLetter::edge`), and how far both
    /// are moved from the side the lines start at.
    pub edge: f32,
    pub aligned: f32,
}

/// The room an initial letter takes above a float placed before it: no float goes above an earlier
/// one, so the block formatting context has none of the letter there.
pub(super) struct AboveFloats {
    pub side: FloatDirection,
    pub edge: f32,
    pub bottom: f32,
}

/// The initial letter of the line being broken, which goes where that line comes to be.
pub(super) struct LineLetter {
    pub side: FloatDirection,
    /// Where the line's text starts beside it.
    pub edge: f32,
    /// How far it has been moved from the side the lines start at, if it has its place already.
    pub aligned: f32,
    /// The letter, and the top of its room, while it has no place.
    pub waiting: Option<(MeasuredFloat, f32)>,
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
    /// Whether that was made less again, where a line beside a shape came out lower than before.
    is_lowered: bool,
    /// The breaker where the line starts, for a line that starts beside floats.
    start: Option<BreakerState>,
    /// How far the line has moved down, in device pixels; the same of the line before it, and of
    /// all the lines before it together.
    moved: f32,
    pub skipped_last: f32,
    pub skipped: f32,
    /// The bottom of the floats that a line is under because of `clear`, in CSS pixels.
    pub cleared: f32,
    /// How many of the root's floats (in tree order) are placed.
    pub placed: usize,
    /// The lines start at the right.
    pub is_rtl: bool,
    /// Whether the lines are laid out from the end of the inline axis (`sideways-lr`).
    pub is_mirrored: bool,
    /// See [`super::before_slack`].
    pub before: f32,
    /// Where the line of an initial letter starts, which nothing is beside, in device pixels.
    pub letter: Option<f32>,
    /// The initial letter the line starts with.
    pub initial: Option<LineLetter>,
    pub above_floats: Option<AboveFloats>,
    /// The floats met in the line that go below it.
    pub waiting: Vec<(usize, MeasuredFloat)>,
    /// What the edges take that are repeated on the line, in device pixels.
    pub edges: super::clones::Taken,
    /// How much of the line is cut off over `slot`, and of the first one before it starts
    /// (`text-box-trim`), in CSS pixels.
    cut: f32,
    first_cut: f32,
    shapes: FloatShapes,
}

/// The line breaks of an inline root that clear floats: `<br>`s with `clear`.
pub(super) struct ClearingBreaks {
    /// How many line breaks are before each, and what it clears.
    clears: Vec<(usize, Clear)>,
    /// How many line breaks there were, and how many of `clears`.
    met: usize,
    cleared: usize,
    /// How many characters are in the lines there were, while that is known.
    chars: Option<usize>,
}

impl ClearingBreaks {
    pub fn of(state: &LayoutPassState<'_>, breaks: &[(usize, NodeId)]) -> Self {
        let clears = breaks.iter().filter_map(|&(before, node)| {
            let clear = state.child_layout_style(state.nodes.get(node)?).clear();
            (clear != Clear::None).then_some((before, clear))
        });
        Self {
            clears: clears.collect(),
            met: 0,
            cleared: 0,
            chars: Some(0),
        }
    }

    /// What is cleared after the next line of `text`: `line`, or one made to end after `forced`
    /// characters.
    pub fn after(
        &mut self,
        line: Option<&LineBreakData>,
        forced: Option<u32>,
        text: &str,
    ) -> Clear {
        if self.clears.is_empty() {
            return Clear::None;
        }
        // (a line that is made to end after others that are not ends before a line break: they are
        // all as they were, up to where a line is to start)
        let forced = forced.and_then(|chars| usize::try_from(chars).ok());
        self.chars = (self.chars.zip(forced)).map(|(before, chars)| before + chars.max(1));
        let breaks = match line {
            Some(line) => line.reason == BreakReason::Explicit,
            None => {
                let last = (self.chars).and_then(|chars| text.chars().nth(chars - 1));
                last.is_some_and(super::ends_line)
            }
        };
        if !breaks {
            return Clear::None;
        }
        let before = self.met;
        self.met += 1;
        match self.clears.get(self.cleared) {
            Some(&(at, clear)) if at == before => {
                self.cleared += 1;
                clear
            }
            _ => Clear::None,
        }
    }
}

impl LinesBesideFloats {
    pub fn new(width: f32, scale: f32, wraps: bool, first_cut: f32, shapes: FloatShapes) -> Self {
        Self {
            width,
            scale,
            wraps,
            slot: ContentSlot::default(),
            height: 0.0,
            is_lowered: false,
            start: None,
            moved: 0.0,
            skipped_last: 0.0,
            skipped: 0.0,
            cleared: f32::NEG_INFINITY,
            placed: 0,
            is_rtl: false,
            is_mirrored: false,
            before: 0.0,
            letter: None,
            initial: None,
            above_floats: None,
            waiting: Vec::new(),
            edges: super::clones::Taken::default(),
            cut: 0.0,
            first_cut,
            shapes,
        }
    }

    /// Where the line box is, in CSS pixels.
    pub fn top(&self) -> f32 {
        self.slot.y - self.cut
    }

    /// Starts a line at the bottom of the lines there are, and under the floats that `clear` says.
    pub fn start(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        block: &BlockContext<'_>,
        clear: Clear,
    ) {
        self.skipped_last = std::mem::take(&mut self.moved);
        self.skipped += self.skipped_last;
        self.height = 0.0;
        self.is_lowered = false;
        self.cut = std::mem::take(&mut self.first_cut);
        let mut y = breaker.state().line_y() as f32 / self.scale + self.cut;
        if let Some(cleared) = block.cleared_threshold(clear) {
            self.moved = ((cleared - y) * self.scale).max(0.0);
            self.cleared = self.cleared.max(cleared);
            y = y.max(cleared);
        }
        self.slot = self.shapes.find(block, y, 0.0, None);
        self.take(breaker);
        self.keep_start(breaker);
    }

    /// Keeps the breaker as it is, before anything in the line, to break the line again from.
    fn keep_start(&mut self, breaker: &BreakLines<'_, TextBrush>) {
        let beside = self.slot.segment_id.is_some() || self.initial.is_some();
        match (beside, &mut self.start) {
            (false, start) => *start = None,
            (true, Some(start)) => start.clone_from(breaker.state()),
            (true, start) => *start = Some(breaker.state().clone()),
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
        self.look_for_letter(block);
        self.slot = self.shapes.find(block, self.slot.y, self.height, None);
        self.take(breaker);
        if advance == 0.0 {
            self.keep_start(breaker);
        }
    }

    /// Finds where the line's text starts beside the initial letter it waits for.
    pub fn look_for_letter(&mut self, block: &BlockContext<'_>) {
        let (shapes, Some(letter)) = (&self.shapes, &mut self.initial) else {
            return;
        };
        let Some((float, y)) = &letter.waiting else {
            return;
        };
        let beside = float.beside_lines.as_ref();
        let (extent, out) = beside.map_or((0.0, 0.0), |beside| (beside.extent, beside.out));
        let width = float.output.size.width + float.margin.left + float.margin.right - out;
        let slot = shapes.find(block, *y, extent, None);
        let (start, end) = match slot.segment_id {
            Some(_) => (slot.x, slot.x + slot.width.max(0.0)),
            None => (0.0, self.width / self.scale),
        };
        letter.edge = match letter.side {
            FloatDirection::Left => start + width,
            FloatDirection::Right => end - width,
        };
    }

    /// Moves the line, which has nothing in it yet, down to `y`.
    pub fn move_down(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        block: &BlockContext<'_>,
        y: f32,
    ) {
        let slot = self.shapes.find(block, y, 0.0, None);
        self.moved += ((slot.y - self.slot.y) * self.scale).max(0.0);
        self.slot = slot;
        self.take(breaker);
        self.keep_start(breaker);
    }

    /// The room `line` takes, with a hyphen `hyphen` wide at its end.
    fn width_of(&self, line: &LineBreakData, hyphen: f32) -> f32 {
        let metrics = &line.metrics;
        let own = metrics.indent.max(0.0) + metrics.advance - metrics.hanging_advance + hyphen;
        own + self.edges.taken
    }

    /// Whether `line` fits beside its initial letter, and how much room is left there then, in CSS
    /// pixels.
    pub fn fits_letter(&self, line: &LineBreakData, hyphen: f32) -> Option<f32> {
        let (_, room) = self.room(&self.slot)?;
        let left = room - self.width_of(line, hyphen) / self.scale;
        (left >= -2.0 * SLACK || !self.wraps).then_some(left.max(0.0))
    }

    /// Breaks the line from its start again, in the room there is now.
    pub fn break_again(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        block: &BlockContext<'_>,
    ) {
        if let Some(start) = &self.start {
            breaker.revert_to(start.clone());
        }
        self.waiting.clear();
        self.look_again(breaker, block, 0.0);
    }

    /// Where the line starts in `slot` and how wide it can be; `None` for all of the root's width.
    fn room(&self, slot: &ContentSlot) -> Option<(f32, f32)> {
        let (start, end) = match slot.segment_id {
            Some(_) => (slot.x, slot.x + slot.width),
            None => (0.0, self.width / self.scale),
        };
        let (start, end) = match &self.initial {
            None => match (self.above_floats.as_ref()).filter(|above| slot.y < above.bottom) {
                Some(above) if above.side == FloatDirection::Left => (start.max(above.edge), end),
                Some(above) => (start, end.min(above.edge)),
                None => {
                    slot.segment_id?;
                    (start, end)
                }
            },
            // (its own room is not in the way of the line it goes with, which is aligned with it)
            Some(letter) if letter.side == FloatDirection::Left => {
                let own = start <= letter.edge + letter.aligned + SLACK;
                (if own { letter.edge } else { start }, end)
            }
            Some(letter) => {
                let own = end >= letter.edge - letter.aligned - SLACK;
                (start, if own { letter.edge } else { end })
            }
        };
        // (without any, the line goes out of it from the side it starts at)
        let start = if self.is_rtl { start.min(end) } else { start };
        Some((start, (end - start).max(0.0)))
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
        enough: f32,
    ) -> bool {
        let Some(start) = &self.start else {
            return false;
        };
        let width = self.width_of(line, hyphen).min(enough);
        let height = (line.metrics.line_height / self.scale - self.cut).max(0.0);
        // (nothing goes on for a line with an initial letter that does not fit: `fits_letter`)
        let fits = |slot: &ContentSlot| {
            !self.wraps
                || slot.segment_id.is_none()
                || self.initial.is_some()
                // (floats without a width: there is no more room below them)
                || slot.width * self.scale >= self.width - super::slack(self.scale)
                || width <= slot.width.max(0.0) * self.scale + super::slack(self.scale) + SLACK
        };
        let mut slot = self.slot;
        if fits(&slot) {
            if height <= self.height.max(slot.height) + SLACK {
                // (what made it higher may be on the next line now, and there be more room for it)
                let is_lower = height + SLACK < self.height && !self.is_lowered;
                if !is_lower || !self.shapes.is_any() {
                    return false;
                }
                let wider = self.shapes.find(block, slot.y, height, None);
                if wider.width <= slot.width + SLACK {
                    return false;
                }
                self.is_lowered = true;
            }
            self.height = height;
            slot = self.shapes.find(block, slot.y, height, None);
        } else {
            // (what does not fit has no place to break before that: it needs all of its width)
            while !fits(&slot) {
                slot = self.shapes.find(block, slot.y, self.height, Some(&slot));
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

    /// How long the line can be, with the edges repeated on it, in device pixels.
    pub fn all_room(&self) -> f32 {
        match (self.letter, self.room(&self.slot)) {
            (Some(_), _) => f32::INFINITY,
            (None, Some((_, width))) => width * self.scale + super::slack(self.scale),
            (None, None) => self.width + super::slack(self.scale),
        }
    }

    /// Puts the breaker's line in `slot`.
    pub fn take(&self, breaker: &mut BreakLines<'_, TextBrush>) {
        let slot = &self.slot;
        let room = self.room(slot);
        let state = breaker.state_mut();
        if let Some(start) = self.letter {
            state.set_line_x(start);
            state.set_layout_max_advance(f32::INFINITY);
            state.set_line_max_advance(f32::INFINITY);
        } else if let Some((x, width)) = room {
            let x = match self.is_mirrored {
                true => self.width / self.scale - x - width,
                false => x,
            };
            let room = width * self.scale + super::slack(self.scale);
            (self.edges).give(
                state,
                x * self.scale + self.before,
                room,
                self.width + super::slack(self.scale),
            );
        } else {
            let room = self.width + super::slack(self.scale);
            self.edges.give(state, self.before, room, room);
        }
        let top = f64::from(self.top() * self.scale);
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
            beside_lines: None,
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
            beside_lines,
        } = float;
        let mut room = output.size + margin.sum_axes();
        let mut top = top;
        match &beside_lines {
            Some(letter) => {
                let none = BlockFormattingContext::new()
                    .root_block_context()
                    .float_mark();
                let floats = block.floats_placed_since(none).map(|(_, place)| place.y);
                let above = floats.fold(0.0, |above: f32, y| above.max(y - top));
                room.height = (letter.extent - above).max(0.0);
                room.width += letter.aligned - letter.out;
            }
            None => {
                let letters = self.initial_letters_bottom(block, Some(direction));
                top = letters.map_or(top, |bottom| bottom.max(top));
            }
        }
        self.note_room(node, direction, room);
        // (relative to the content box)
        let place = block.place_floated_box(
            crate::taffy_node_id(node).into(),
            room,
            top,
            direction,
            clear,
            false,
        );
        let (x, y) = match (&beside_lines, direction) {
            (Some(letter), FloatDirection::Left) => {
                let width = output.size.width + margin.left + margin.right;
                (letter.edge + letter.aligned - width, top + letter.top)
            }
            (Some(letter), FloatDirection::Right) => {
                (letter.edge - letter.aligned, top + letter.top)
            }
            (None, _) => (place.x, place.y + margin.top),
        };
        let location = Point {
            x: x + margin.left + inset.left + offset.x,
            y: y + inset.top + offset.y,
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

    /// Lines of 20 px, and where the `<i>`s in them are: `x y`; then how high the first block is
    fn cleared(html: &str) -> String {
        let doc = page(&format!("<div id=a>{html}</div>"));
        let mut all: Vec<String> = Vec::new();
        for (id, node) in doc.nodes.iter() {
            if (node.element_data()).is_some_and(|element| *element.name.local == *"i") {
                let rect = doc.node_client_rects(id)[0];
                all.push(format!("{} {}", rect.x, rect.y));
            }
        }
        all.sort();
        let block = doc.get_element_by_id("a").unwrap();
        all.push(doc.nodes[block].final_layout().size.height.to_string());
        all.join(", ")
    }

    #[test]
    fn a_line_break_clears_floats() {
        const LEFT: &str = "<div style='float: left; width: 30px; height: 50px'></div>";
        const RIGHT: &str = "<div style='float: right; width: 30px; height: 70px'></div>";
        let both = format!("{LEFT}{RIGHT}");
        for (html, expected) in [
            (format!("{both}<i></i><br><i></i>"), "30 0, 30 20, 40"),
            (
                format!("{both}<i></i><br clear=left><i></i>"),
                "0 50, 30 0, 70",
            ),
            (
                format!("{both}<i></i><br clear=RIGHT><i></i>"),
                "0 70, 30 0, 90",
            ),
            (
                format!("{both}<i></i><br clear=all><i></i>"),
                "0 70, 30 0, 90",
            ),
            (
                format!("{both}<i></i><br style='clear: inline-end'><i></i>"),
                "0 70, 30 0, 90",
            ),
            (
                format!("{both}<div dir=rtl><i></i><br style='clear: inline-end'><i></i></div>"),
                "110 0, 110 50, 70",
            ),
            // (with nothing after it, it ends under them)
            (format!("{LEFT}<i></i><br clear=all>"), "30 0, 50"),
            (format!("{LEFT}<br clear=all>"), "50"),
            // (only the one that clears, and only the floats before it)
            (
                format!("{LEFT}<i></i><br><i></i><br clear=all><i></i>"),
                "0 50, 30 0, 30 20, 70",
            ),
            (
                format!("<i></i><br clear=all>{LEFT}<i></i>"),
                "0 0, 30 20, 40",
            ),
            (
                format!("{LEFT}<i></i><br clear=all>{LEFT}<i></i><br clear=all><i></i>"),
                "0 100, 30 0, 30 50, 120",
            ),
            (
                format!("{LEFT}<b><i></i><br clear=all></b><i></i>"),
                "0 50, 30 0, 70",
            ),
        ] {
            assert_eq!(cleared(&html), expected, "{html}");
        }
    }

    #[test]
    fn a_line_break_clears_floats_in_lines_that_are_made_to_end() {
        let float = "<div style='float: left; width: 30px; height: 50px'></div>";
        let html = format!(
            "<style>#a {{ text-wrap: balance }} #a::first-line {{ color: red }}</style>\
             {float}<i></i> <i></i> <i></i><br clear=all><i></i>"
        );
        assert_eq!([cleared(&html)], ["0 50, 30 0, 30 20, 90 0, 70"]);
    }

    /// Chrome 159: a box out of the flow that would be in a line is where the line would have it,
    /// among blocks and floats too
    #[test]
    fn a_box_out_of_the_flow_is_where_its_line_would_start() {
        let place = |css: &str, before: &str| {
            let of = |after: &str| {
                let html = format!(
                    "<div style='width:100px;{css}'>{before}\
                     <span class=r style='position:absolute;width:10px;height:10px'></span>\
                     {after}</div>"
                );
                let [x, y, ..] = boxes(&page(&html))[0];
                (x, y)
            };
            let alone = of("");
            assert_eq!(
                alone,
                of("<p style='margin:0;height:10px'></p>"),
                "{css}{before}"
            );
            alone
        };
        let block = "<div style='height:30px'></div>";
        let float = "<div style='float:left;width:30px;height:40px'></div>";
        let both = format!("{block}{float}");
        assert_eq!(place("", block), (0.0, 30.0));
        assert_eq!(place("", &both), (30.0, 30.0));
        assert_eq!(place("text-align:center", block), (50.0, 30.0));
        assert_eq!(place("text-align:right", block), (100.0, 30.0));
        assert_eq!(place("text-align:center", &both), (65.0, 30.0));
        assert_eq!(place("text-indent:20px", block), (20.0, 30.0));
        assert_eq!(place("text-indent:20px each-line", block), (20.0, 30.0));
        assert_eq!(place("text-indent:20px hanging", block), (0.0, 30.0));
        assert_eq!(place("text-indent:20px hanging", ""), (0.0, 0.0));
        assert_eq!(place("text-indent:20px", ""), (20.0, 0.0));
        assert_eq!(place("direction:rtl", block), (90.0, 30.0));
        assert_eq!(place("", &float.replace("30px", "100px")), (100.0, 0.0));
        let shrunk = |inside: &str| {
            let html = format!("<div class=r style='float:left;text-indent:20px'>{inside}</div>");
            boxes(&page(&html))[0][2]
        };
        assert_eq!(shrunk("<b style='position:absolute'><i></i></b>"), 0.0);
        assert_eq!(shrunk("<i></i>"), 80.0);
        let below = "<div style='height:30px;margin-bottom:10px'></div>";
        assert_eq!(place("text-align:center", below), (50.0, 40.0));

        let first = "<div style='width:100px'>\
                     <span class=r style='position:absolute'></span>\
                     <div style='float:left;width:30px;height:40px'></div></div>";
        assert_eq!(boxes(&page(first))[0][..2], [0.0, 0.0]);
        let block = "<div style='width:100px;text-align:center'><p style='margin:0;height:9px'></p>\
                     <div class=r style='position:absolute'></div></div>";
        assert_eq!(boxes(&page(block))[0][..2], [0.0, 9.0]);
    }
}
