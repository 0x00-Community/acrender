use std::ops::Range;

use acss::values::text::OverflowSide;

use super::LineSpace; // acrender
use crate::layout::inline::InSquare;
use crate::layout::text_transform::CaseTransform; // acrender
use crate::traits::node_id::NodeId;
use parley::{ContentWidths, FontContext, LayoutContext};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
/// Parley Brush type for Blitz which contains the Blitz node id
pub struct TextBrush {
    /// The node id for the span
    pub id: NodeId,
    /// acrender: whether it is in the first line of a block that styles that, as the node's style there
    /// is (see [`BaseDocument::text_style`](crate::BaseDocument::text_style))
    pub first_line: bool,
}

impl TextBrush {
    pub(crate) fn from_id(id: NodeId) -> Self {
        Self {
            id,
            first_line: false,
        }
    }
}

#[derive(Clone, Default)]
pub struct TextLayout {
    pub text: String,
    pub content_widths: Option<ContentWidths>,
    pub layout: parley::layout::Layout<TextBrush>,
    /// Block-axis offset (in CSS px) of the line boxes from the top of the container's content
    /// box, as applied by `align-content`.
    pub block_offset: f32,
    /// acrender: how much of its first line is cut off, and of its last (in the layout's pixels), by
    /// `text-box-trim`
    pub(crate) cut: (f32, f32),
    /// acrender: the padding and border of the box (CSS px) in the last `RunMode::PerformLayout`
    /// run of inline layout, where the lines start; set before the box's own layout is, so that the
    /// containing block an inline span is for out-of-flow boxes can be taken from its lines then
    pub padding_border: taffy::Rect<f32>,
    /// acrender: the size of the box's content box in that run, which percentages of a span's
    /// padding and offsets resolve against
    pub content_size: taffy::Size<f32>,
    /// acrender: the writing mode the lines were laid out in, whose axes `padding_border` and
    /// `content_size` are in (see [`line_space`](Self::line_space))
    pub frame: acss_taffy::Frame,
    /// acrender: how high all the lines are (CSS px) where the last one is the first in their space
    /// (`vertical-lr`)
    pub(crate) lines_height: f32,
    /// acrender: how far (CSS px) relative positioning moves each node in this box's lines that a
    /// relatively positioned inline span moves: the offsets of the spans it is in added up, and
    /// its own if it is one; a node not here does not move (see [`shift_of`](Self::shift_of)).
    /// Set by each `RunMode::PerformLayout` run of inline layout, top-down in one walk
    pub span_shifts: crate::maps::HashMap<NodeId, taffy::Point<f32>>,
    /// acrender: how far (CSS px, in the space of the lines) the sticky inline spans in this box's lines are from
    /// there now, and what is in them (`layout::sticky`). What is worked out with the layout, as `span_layers`, is
    /// without it
    pub stuck: crate::maps::HashMap<NodeId, taffy::Point<f32>>,
    /// acrender: the positioned (relative / sticky) inline spans in this box's lines, which paint
    /// and are hit as layers of their stacking context (CSS 2.1 Appendix E step 8, as in Chrome),
    /// not with the lines (see [`SpanLayers`]). Set with [`span_shifts`](Self::span_shifts)
    pub span_layers: SpanLayers,
    /// acrender: the height of the line an editable root without text has room for (in the
    /// layout's pixels), which holds none of its own when all that is in it is out of flow (see
    /// `layout::editable`)
    pub(crate) empty_line: Option<f32>,
    /// acrender: the mark of `block-ellipsis`, shaped in the root's own style, when it has one
    pub(crate) block_ellipsis: Option<parley::layout::Layout<TextBrush>>,
    /// acrender: where that is in the lines, when text is cut off behind it
    pub mark: Option<EllipsisMark>,
    /// acrender: the line that is cut for the mark of `-webkit-line-clamp`
    pub(crate) clamp_cut: Option<usize>,
    /// acrender: the lines that are cut for the mark of `text-overflow`, in order (`layout::inline::ellipsis`)
    pub(crate) cuts: Vec<crate::layout::inline::CutLine>,
    /// acrender: the atomic boxes that are gone with what is behind the cuts
    pub(crate) behind_cuts: Vec<NodeId>,
    /// acrender: "…" shaped in the root's own style, when the root has `text-overflow: ellipsis` (the
    /// marker uses the box's first available font, not that of the text it replaces).
    pub ellipsis: Option<parley::layout::Layout<TextBrush>>,
    /// acrender: how many of its lines show, when some do not (`line-clamp`): the box ends after them
    pub clamp: Option<usize>,
    /// acrender: how wide and high all of its lines are, when some do not show, as they are broken
    /// when nothing is cut off (layout units): a box that is cut off itself still scrolls over them
    pub whole: Option<(f32, f32)>,
    /// acrender: how high (layout units) its lines are at least, where they have atomic boxes at their ends
    pub(crate) strut: f32,
    /// acrender: its inline elements that are moved by a part of a pixel, with what they make of its lines
    pub(crate) lifted: Option<Box<crate::layout::inline::Lifted>>,
    /// acrender: how far (layout units) under where parley has them the lines are (see
    /// [`line_part`](Self::line_part))
    pub(crate) line_parts: Vec<crate::layout::inline::LinePart>,
    /// acrender: where (layout units) the lines start that floats moved down, before parley rounds that
    pub(crate) moved_lines: Vec<(usize, f64)>,
    /// acrender: a new value (unique in the document) whenever the text is rebuilt or its lines
    /// re-broken / re-aligned, so cached paint fragments can tell (see blitz-paint `PaintCache`)
    pub generation: u64,
    /// acrender: whether an inline element in its lines draws an outline (which acrender draws in
    /// the outline phase), worked out with its ink (`layout::ink`)
    pub outlines: bool,
    /// acrender: how far (CSS px) what is drawn of a line reaches over it and under it, the farthest of any
    /// (its glyphs, decorations and shadows, the boxes of its inline elements, relative positioning), worked
    /// out with its ink, so that lines that do not show need not be drawn
    pub ink_past_line: (f64, f64),
    /// acrender: what the inline elements take of the lines, in their order (see [`LinePiece`]):
    /// recorded in the walk of the lines' items that inline layout makes each time it breaks them,
    /// so that the bounds of a span's layer and the ink of the lines (`layout::ink`), worked out
    /// later, do not go through the lines' glyph runs again; emptied when the text is rebuilt
    pub(crate) pieces: Vec<LinePiece>,
    /// acrender: where in `text` the inline elements that add nothing to it are (`<span></span>`,
    /// without edges): they are on no line, but have a place there (see
    /// [`Node::inline_fragment_boxes`](crate::Node::inline_fragment_boxes))
    pub(crate) empty_spans: crate::maps::HashMap<NodeId, SpanStart>,
    /// acrender: the ascent and descent (layout units) of the first available fonts of the inline
    /// elements that have no text of their own to tell them, where that is not the root's font
    pub(crate) fonts_without_text: crate::maps::HashMap<NodeId, (f32, f32)>,
    /// acrender: how the text is shown that is other than its styles say, by its fonts
    pub(crate) fonts: crate::text_fonts::FontsOfText,
    /// acrender: the atomic boxes with `vertical-align: middle`, with how far over the baseline of what
    /// they are in their middle is (CSS px): half the height of an `x`
    pub(crate) on_middle: crate::maps::HashMap<NodeId, f32>,
    /// acrender: the atomic boxes that `vertical-align` moves off the baseline
    pub(crate) raised: crate::layout::inline::RaisedBoxes,
    /// acrender: where the middles of the fonts are in vertical text
    pub(crate) middles: crate::layout::inline::Middles,
    /// acrender: the text of vertical lines that stands upright in them
    pub(crate) upright: crate::layout::inline::Upright,
    /// acrender: the floated and out-of-flow boxes with no text between them and an atomic box
    /// before them
    pub(crate) after_boxes: crate::maps::HashSet<NodeId>,
    /// acrender: the `<br>`s in it, each with how many line breaks are before it in `text`
    pub(crate) breaks: Vec<(usize, NodeId)>,
    /// acrender: the tabs in `text`, in order, with the widths they were given (`layout::inline::tabs`)
    pub(crate) tabs: Vec<crate::layout::inline::Tab>,
    /// acrender: the punctuation in `text` whose width may change (`text-spacing-trim`)
    pub(crate) spacing: crate::layout::inline::Spacing,
    /// acrender: where in `text` the control characters are that `unicode-bidi` stands for, which are
    /// not in the text of the document (`layout::inline::bidi`)
    pub bidi_controls: Vec<usize>,
    /// acrender: the soft hyphens in `text` that a line may end with, and what is drawn there
    pub hyphens: super::SoftHyphens,
    /// acrender: the marks of `text-emphasis`
    pub emphasis: super::Emphasis,
    /// acrender: the bases with ruby annotations
    pub rubies: super::Rubies,
    /// acrender: the edges of inline elements that are repeated on each of their lines
    pub clones: super::Clones,
    /// acrender: the edges of inline elements (their inline box ids, sorted) that stand in what is
    /// written from right to left, where the start edge is on the right of the element's content;
    /// `None` when nothing in the text is
    pub(crate) rtl_edges: Option<Vec<u64>>,
    /// acrender: the boxes out of the flow (their ids, sorted) that stand in what is written from right to
    /// left
    pub(crate) rtl_floats: Vec<u64>,
    /// acrender: what the lines were last laid out with, to break them again into the columns they
    /// are in (`layout::multicol`): the box, and the lines that end after so many characters
    pub(crate) laid_out_with: Option<taffy::LayoutInput>,
    /// acrender: what is in the first line, when that has styles of its own (`layout::first_line`)
    pub(crate) first_line: Option<crate::layout::first_line::FirstLineText>,
    pub(crate) forced_lines: Vec<(usize, u32)>,
    /// acrender: the same before it was built again for the lines it is in now (narrow punctuation at
    /// their edges, room between ideographs), to break other lines without shaping it once more
    pub(crate) unfitted: Option<Box<TextLayout>>,
    /// acrender: whether the lines are in more than one column, so not each under the one before
    pub(crate) in_columns: bool,
}

/// acrender: the mark at the end of a line behind which text is cut off (`block-ellipsis`), in layout
/// units from where the lines start
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct EllipsisMark {
    /// The line it is on
    pub line: usize,
    pub x: f32,
    pub baseline: f32,
    /// Where its line ends, when that has nothing else on it: all it had gave way to the mark
    pub alone: Option<f32>,
    /// It has the color of `::first-line`
    pub in_first_line: bool,
}

/// acrender: where in an inline root's text an inline element starts: after `text` bytes of it, and
/// after the space there if `space` (white space that collapses into it is not in the text until
/// more comes)
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct SpanStart {
    pub text: usize,
    pub space: bool,
}

/// acrender: [`TextLayout::is_right_side`], by [`TextLayout::rtl_edges`]
pub(crate) fn is_right_side(edge: super::InlineEdge, rtl_edges: Option<&[u64]>) -> bool {
    edge.end != rtl_edges.is_some_and(|edges| edges.binary_search(&edge.id()).is_ok())
}

/// acrender: what items of an inline root's lines that follow each other and are of one inline
/// element (its text, or the edges of its box) take: the bounds of their advances across and of
/// their line boxes down, as parley places them (layout units, at the layout's scale), and the
/// lines they are on. So do the atomic inline boxes right in it, which its background is under
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct LinePiece {
    /// The element: the brush of a glyph run, the element of an edge, the parent of a box
    pub node: NodeId,
    /// Whether the items are glyph runs, or edges of the element's box and boxes in it
    pub run: bool,
    /// The least start of their advances along the line, and the greatest end
    pub x0: f32,
    pub x1: f32,
    /// The least top of their line boxes (`block_min_coord`) and the greatest bottom
    pub top: f32,
    pub bottom: f32,
    /// The least top and the greatest bottom of the content areas of the text in them, or of the
    /// baselines the edges are on; nothing (`area.0 > area.1`) without either
    pub area: (f32, f32),
    /// The first and the last line they are on
    pub lines: (usize, usize),
    /// The positioned span the element is in and how far it is moved, once inline layout has
    /// worked those out for these lines (in a `RunMode::PerformLayout` run; see
    /// [`TextLayout::placement`])
    pub placed: Option<(Option<NodeId>, taffy::Point<f32>)>,
}

/// The [`LinePiece::area`] of what has none
pub(crate) const NOWHERE: (f32, f32) = (f32::INFINITY, f32::NEG_INFINITY);

impl LinePiece {
    /// Adds to `pieces` the item `item` of the line `line` (the `index`th), to the last piece when
    /// that is of the same element and kind; `part` is the line's [`TextLayout::line_part`], `parent` the inline element an atomic inline box is
    /// right in, if it is in one and takes a place in the line
    pub(crate) fn add(
        (pieces, fonts): (&mut Vec<LinePiece>, &crate::text_fonts::FontsOfText),
        (index, line, part): (usize, &parley::Line<'_, TextBrush>, f32),
        item: &parley::PositionedLayoutItem<'_, TextBrush>,
        parent: impl FnOnce(NodeId) -> Option<NodeId>,
    ) {
        let mut area = NOWHERE;
        let (node, run, x0, x1) = match item {
            parley::PositionedLayoutItem::GlyphRun(run) => {
                if run.advance() > 0.0 {
                    let ((ascent, descent), baseline) = (fonts.font_height(run), run.baseline());
                    area = (baseline - ascent, baseline + descent);
                }
                let ends = (run.offset(), run.offset() + run.advance());
                (run.style().brush.id, true, ends.0, ends.1)
            }
            parley::PositionedLayoutItem::InlineBox(b) => match super::InlineEdge::of(b.id) {
                Some(edge) if super::InlineEdge::hyphen_of(b.id).is_some() => {
                    if b.width <= 0.0 {
                        return;
                    }
                    (edge.node, true, b.x, b.x + b.width)
                }
                Some(edge) => {
                    area = (b.y, b.y);
                    (edge.node, false, b.x, b.x + b.width)
                }
                None => match parent(NodeId::from_u64(b.id)).filter(|_| b.width > 0.0) {
                    Some(parent) => (parent, false, b.x, b.x + b.width),
                    None => return,
                },
            },
        };
        let area = (area.0 + part, area.1 + part);
        Self::add_part(pieces, (index, line, part), (node, run, x0, x1), area);
    }

    /// Adds what is of `node` from `x0` to `x1`, a glyph run or not, as [`Self::add`] does an item
    pub(crate) fn add_part(
        pieces: &mut Vec<LinePiece>,
        (index, line, down): (usize, &parley::Line<'_, TextBrush>, f32),
        (node, run, x0, x1): (NodeId, bool, f32, f32),
        area: (f32, f32),
    ) {
        let metrics = line.metrics();
        let (top, bottom) = (
            metrics.block_min_coord + down,
            metrics.block_max_coord + down,
        );
        match pieces.last_mut() {
            Some(last) if last.node == node && last.run == run => {
                last.x0 = last.x0.min(x0);
                last.x1 = last.x1.max(x1);
                last.top = last.top.min(top);
                last.bottom = last.bottom.max(bottom);
                last.area = (last.area.0.min(area.0), last.area.1.max(area.1));
                last.lines.1 = index;
            }
            _ => pieces.push(LinePiece {
                node,
                run,
                x0,
                x1,
                top,
                bottom,
                area,
                lines: (index, index),
                placed: None,
            }),
        }
    }
}

impl TextLayout {
    /// acrender: what of the `text-overflow` of its root the ends of the lines have: two values are those
    /// of the left and of the right side
    pub fn overflow_at_end<'s>(&self, style: &'s acss::ComputedStyle) -> Option<&'s OverflowSide> {
        let sides = &style.groups.text_overflow().0;
        match self.layout.is_rtl() {
            true => sides.first(),
            false => sides.last(),
        }
    }

    /// acrender: whether there is a line in it: one without anything on it is none
    pub(crate) fn has_lines(&self) -> bool {
        let has_boxes = self.layout.inline_boxes().len() > 0;
        has_boxes || !self.text.is_empty() || self.empty_line.is_some()
    }

    /// acrender: the lines that are cut for the mark of `text-overflow`, in order, and that
    pub fn cut_lines(
        &self,
    ) -> Option<(
        &[crate::layout::inline::CutLine],
        &parley::layout::Layout<TextBrush>,
    )> {
        let mark = self.ellipsis.as_ref().or(self.block_ellipsis.as_ref());
        mark.filter(|_| !self.cuts.is_empty())
            .map(|mark| (&self.cuts[..], mark))
    }

    /// acrender: what is kept of the line `index` when it is cut for the mark of `text-overflow`
    pub fn kept_of_line(&self, index: usize) -> Option<crate::layout::inline::Kept> {
        let at = self.cuts.binary_search_by_key(&index, |cut| cut.line);
        Some(self.cuts.get(at.ok()?)?.kept)
    }

    /// acrender: the mark of `block-ellipsis` where text is cut off
    pub fn shown_mark(&self) -> Option<(EllipsisMark, &parley::layout::Layout<TextBrush>)> {
        self.mark.zip(self.block_ellipsis.as_ref())
    }

    pub fn new() -> Self {
        Default::default()
    }

    /// acrender: whether text with edges of inline elements in it goes from right to left somewhere,
    /// so that the items of a line are not in the order of the text
    pub fn is_reordered(&self) -> bool {
        self.rtl_edges.is_some()
    }

    /// acrender: whether `edge` is the right side of its element, as the end edge is, or the start
    /// edge in what is written from right to left
    pub fn is_right_side(&self, edge: super::InlineEdge) -> bool {
        is_right_side(edge, self.rtl_edges.as_deref())
    }

    /// acrender: the cluster at `(x, y)` of the layout, or the nearest on the nearest line, and the
    /// side of it that is at
    pub fn cluster_near(
        &self,
        x: f32,
        y: f32,
    ) -> Option<(parley::Cluster<'_, TextBrush>, parley::layout::ClusterSide)> {
        use parley::layout::ClusterSide;
        let is_upside_down = LineSpace::is_upside_down(self.frame);
        if !self.in_columns && !is_upside_down {
            return parley::Cluster::from_point(&self.layout, x, y);
        }
        let past = |v: f32, start: f32, end: f32| (start - v).max(v - end).max(0.0);
        let line = self.layout.lines().min_by(|a, b| {
            let away = |line: &parley::Line<'_, TextBrush>| {
                let line = line.metrics();
                (
                    past(x, line.inline_min_coord, line.inline_max_coord),
                    past(y, line.block_min_coord, line.block_max_coord),
                )
            };
            let (a, b) = (away(a), away(b));
            match self.in_columns {
                true => a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)),
                false => a.1.total_cmp(&b.1),
            }
        })?;
        let mut edge = line.metrics().offset + line.metrics().inline_min_coord;
        let mut last = None;
        for run in line.runs() {
            for cluster in run.visual_clusters() {
                let half = edge + cluster.advance() / 2.0;
                edge += cluster.advance();
                if x <= half {
                    return Some((cluster, ClusterSide::Left));
                }
                if x <= edge {
                    return Some((cluster, ClusterSide::Right));
                }
                last = Some((cluster, ClusterSide::Right));
            }
        }
        last
    }

    /// acrender: whether a line break ends the content: parley has an empty line after it for a
    /// caret, which is no line box
    pub(crate) fn ends_with_no_line(&self) -> bool {
        let mut lines = self.layout.lines().rev();
        let (Some(last), Some(previous)) = (lines.next(), lines.next()) else {
            return false;
        };
        previous.break_reason() == parley::BreakReason::Explicit
            && last.text_range().is_empty()
            && last.items().next().is_none()
    }

    /// acrender: how far relative positioning moves what the inline element, text or box `id` (in
    /// this box's lines) draws, see [`span_shifts`](Self::span_shifts)
    pub fn shift_of(&self, id: NodeId) -> taffy::Point<f32> {
        #[cfg(test)]
        shift_work::step();
        let laid = self.laid_shift_of(id);
        match self.stuck.get(&id) {
            Some(stuck) => taffy::Point {
                x: laid.x + stuck.x,
                y: laid.y + stuck.y,
            },
            None => laid,
        }
    }

    /// acrender: the same as laid out, without what sticky positioning adds
    pub(crate) fn laid_shift_of(&self, id: NodeId) -> taffy::Point<f32> {
        self.span_shifts
            .get(&id)
            .copied()
            .unwrap_or(taffy::Point::ZERO)
    }

    /// acrender: how far sticky positioning moves what `id` draws ([`stuck`](Self::stuck))
    pub fn stuck_by(&self, id: NodeId) -> kurbo::Vec2 {
        let stuck = self.stuck.get(&id);
        stuck.map_or(kurbo::Vec2::ZERO, |by| {
            kurbo::Vec2::new(by.x.into(), by.y.into())
        })
    }

    /// acrender: the innermost positioned inline span the inline element, text or box `id` (in
    /// this box's lines) is in, a positioned span being in itself (see
    /// [`span_layers`](Self::span_layers)); `None` when it paints with the lines
    pub fn layer_of(&self, id: NodeId) -> Option<NodeId> {
        self.span_layers.of.get(&id).copied()
    }

    /// acrender: the positioned span the element of `piece`, in the lines of the root `root_id`
    /// (this box), is in and how far it is moved ([`layer_of`](Self::layer_of) and
    /// [`shift_of`](Self::shift_of)): as placed, or looked up for a piece not placed. The root's own
    /// text is in no span and is not moved, as the spans' walk starts below it
    pub(crate) fn placement(
        &self,
        root_id: NodeId,
        piece: &LinePiece,
    ) -> (Option<NodeId>, taffy::Point<f32>) {
        match (piece.placed, piece.node == root_id) {
            (Some(placed), _) => placed,
            (None, true) => (None, taffy::Point::ZERO),
            (None, false) => (self.layer_of(piece.node), self.shift_of(piece.node)),
        }
    }

    /// acrender: where the lines are in the content box, as they were last laid out. What is told in the
    /// lines' own space (glyph runs, [`span_shifts`](Self::span_shifts), `pieces`) goes through it
    pub fn line_space(&self) -> LineSpace {
        let place = (self.block_offset, self.lines_height);
        LineSpace::new(self.frame, self.content_size, place)
    }

    /// acrender: whether `run` stands upright in lines that go down the page, so is to be turned back
    /// where it is painted
    pub fn is_upright(&self, run: &parley::Run<'_, TextBrush>) -> bool {
        self.upright.has_run(run)
    }

    /// acrender: where the letters of `run` are if they are beside each other in one square of a line that
    /// goes down the page (`text-combine-upright`)
    pub fn in_square(&self, run: &parley::Run<'_, TextBrush>) -> Option<InSquare> {
        self.upright.in_square(run)
    }

    /// acrender: where `part` of the text is if it is of those: all of the text in that square, and from where
    /// to where the letters are across the line, from its middle (device px)
    pub fn across_square(&self, part: Range<usize>) -> Option<(Range<usize>, (f32, f32))> {
        self.upright.across_square(part)
    }

    /// acrender: whether some of its text is in such squares
    pub fn has_squares(&self) -> bool {
        self.upright.has_squares()
    }

    /// acrender: the letter of those that a point at `y` in the space of the lines is on where `cluster` is found, and
    /// whether that is on its left half
    pub fn letter_across(
        &self,
        cluster: &parley::Cluster<'_, TextBrush>,
        y: f32,
    ) -> Option<(Range<usize>, bool)> {
        let start = cluster.text_range().start;
        let middle = || {
            let font = crate::fonts::UprightFont::of(&cluster.run())?;
            let line = cluster.line();
            let baseline = line.items().find_map(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) => {
                    (run.run().text_range().contains(&start)).then(|| run.baseline())
                }
                parley::PositionedLayoutItem::InlineBox(_) => None,
            });
            Some(baseline? - font.middle())
        };
        // (the page's right is up in the space of the lines)
        self.upright
            .letter_across(start, 0.0)
            .and_then(|_| self.upright.letter_across(start, middle()? - y))
    }

    /// acrender: the place in the text for a caret there
    pub fn caret_across(&self, cluster: &parley::Cluster<'_, TextBrush>, y: f32) -> Option<usize> {
        let (letter, is_before) = self.letter_across(cluster, y)?;
        Some(if is_before { letter.start } else { letter.end })
    }

    /// acrender: [`text_range_geometry`](super::text_range_geometry) for highlights: along the line a part of the
    /// letters in one square is told as [`InSquare`] has it
    pub fn highlight_geometry(
        &self,
        range: Range<usize>,
        mut told: impl FnMut(parley::BoundingBox, usize),
    ) {
        let mut f = |at: parley::BoundingBox, line: usize| {
            let part = f64::from(self.line_part(line));
            told(
                parley::BoundingBox::new(at.x0, at.y0 + part, at.x1, at.y1 + part),
                line,
            );
        };
        let mut from = range.start;
        for (square, part) in self.upright.squares_in(&range) {
            super::text_range_geometry(&self.layout, from..square.start.max(from), &mut f);
            from = square.end;
            let Some((left, right)) = part else { continue };
            super::text_range_geometry(&self.layout, square, |all, line| {
                let wide = all.x1 - all.x0;
                let (x0, x1) = (all.x0 + left * wide, all.x0 + right * wide);
                if wide > 0.0 {
                    f(parley::BoundingBox::new(x0, all.y0, x1, all.y1), line);
                }
            });
        }
        super::text_range_geometry(&self.layout, from..range.end, &mut f);
    }

    /// acrender: the corner of the content box, from that of the border box, as `content_size` was
    /// (CSS px)
    pub(crate) fn content_corner(&self) -> taffy::Point<f32> {
        let edges = self.frame.physical_rect(self.padding_border);
        taffy::Point {
            x: edges.left,
            y: edges.top,
        }
    }

    pub fn content_widths(&mut self) -> ContentWidths {
        *self
            .content_widths
            .get_or_insert_with(|| self.layout.calculate_content_widths())
    }
}

/// acrender: the positioned inline spans of an inline root's lines (see
/// [`TextLayout::span_layers`]), found in the walk of its inline content that works out
/// [`TextLayout::span_shifts`]; empty when it has none
#[derive(Clone, Default, Debug)]
pub struct SpanLayers {
    /// The innermost positioned span each node of the lines is in (a positioned span: itself)
    pub of: crate::maps::HashMap<NodeId, NodeId>,
    /// The positioned spans in tree order, each with its place in that walk (in tree order)
    pub spans: Vec<(NodeId, u32)>,
    /// The positioned span each positioned span in one is in
    pub outer: crate::maps::HashMap<NodeId, NodeId>,
    /// The place in that walk of each box in the lines (an atomic inline, an out-of-flow box, a
    /// block in an inline), so that the spans can be put among them in tree order
    pub boxes: crate::maps::HashMap<NodeId, u32>,
    /// What each span draws of the lines (not its boxes): the bounds of its runs and edges there,
    /// and of where the positioned spans in it would be without their own offsets (its background
    /// is under them), moved by its offsets, from the top left of the box's content box above its
    /// first line (CSS px, as hit testing measures)
    pub bounds: crate::maps::HashMap<NodeId, taffy::Rect<f32>>,
    /// The first and last line each span draws on, the lines of the positioned spans in it
    /// included, so that its layer goes through those lines only
    pub lines: crate::maps::HashMap<NodeId, (usize, usize)>,
    /// acrender: the ink of what each span draws in its layer (its bounds grown by its glyphs,
    /// decorations, text shadows and the boxes of the elements its text is in; see
    /// `layout::ink`), as `bounds`; worked out with the box's ink overflow, so that a change to
    /// a shadow or an outline, which needs no layout, updates it
    pub ink: crate::maps::HashMap<NodeId, kurbo::Rect>,
    /// How far above and below their lines text and the boxes of inline elements reach at most
    /// (CSS px), by their fonts (no font is taller than two ems on either side) and their vertical
    /// padding and border: the lines hit testing looks at
    pub reach: f32,
}

impl std::fmt::Debug for TextLayout {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "TextLayout")
    }
}

pub struct TextInputData {
    /// A parley TextEditor instance, with the text as it is shown ([`Self::value`] is what it is)
    pub editor: Box<parley::PlainEditor<TextBrush>>,
    /// Whether the input is a singleline or multiline input
    pub is_multiline: bool,
    /// The scroll offset of the text content within the input, in CSS (unscaled) pixels.
    ///
    /// It is kept up to date so that the caret remains visible within the input's content box
    /// (see [`Node::text_field_range`](super::Node::text_field_range)).
    pub scroll_offset: crate::Point<f64>,
    /// acrender: the `placeholder` attribute laid out like the value (shown while the value is empty)
    pub placeholder: Option<Box<parley::PlainEditor<TextBrush>>>,
    /// acrender: the average character width of the field's font (CSS px), the unit of the `size`
    /// and `cols` attributes' intrinsic width (0 until the field is built)
    pub char_width: f32,
    /// acrender: what the widest character of the font adds to a one-line field's intrinsic width
    /// (CSS px)
    pub extra_width: f32,
    /// acrender: one line of the field's text (CSS px), from its font's metrics when
    /// `line-height` is `normal`
    pub line_height: f32,
    /// acrender: the `line-height` of a one-line field, and whether its font makes its line instead
    /// ([`Self::line_by_font`])
    pub(crate) own_line: (parley::LineHeight, bool),
    /// acrender: the style of `::placeholder`, which the placeholder is laid out and painted with
    pub placeholder_style: Option<std::sync::Arc<acss::ComputedStyle>>,
    /// acrender: the marks that the field's lines and its placeholder's end in where they are cut
    /// (`text-overflow`), in the style of each
    pub(crate) marks: [Option<Box<parley::PlainEditor<TextBrush>>>; 2],
    /// acrender: how `-webkit-text-security` and `text-transform` show the text, and the text
    changed: Option<(CaseTransform, String)>,
}

// FIXME: Implement Clone for PlainEditor
impl Clone for TextInputData {
    fn clone(&self) -> Self {
        TextInputData::new(self.is_multiline)
    }
}

impl TextInputData {
    /// acrender: the caret of the field in its text (device px), as long as it shows one
    pub fn caret_bar(&self) -> Option<parley::BoundingBox> {
        let bar = self.editor.cursor_geometry(1.5)?;
        let layout = self.editor.try_layout()?;
        let focus = self.editor.raw_selection().focus();
        let upstream = focus.affinity() == parley::Affinity::Upstream;
        Some(super::caret_by_paragraph(
            layout,
            focus.index(),
            upstream,
            bar,
        ))
    }

    pub fn new(is_multiline: bool) -> Self {
        let editor = Box::new(parley::PlainEditor::new(16.0));
        Self {
            editor,
            is_multiline,
            scroll_offset: crate::Point::ZERO,
            placeholder: None,
            char_width: 0.0,
            extra_width: 0.0,
            line_height: 0.0,
            own_line: (parley::LineHeight::NORMAL, false),
            placeholder_style: None,
            marks: [None, None],
            changed: None,
        }
    }

    /// acrender: lays out the line of the field as high as its font has it, or else as high as its
    /// `line-height` says
    pub(crate) fn line_by_font(
        &mut self,
        by_font: bool,
        font_ctx: &mut parley::FontContext,
        layout_ctx: &mut parley::LayoutContext<TextBrush>,
    ) {
        if self.own_line.1 != by_font {
            self.own_line.1 = by_font;
            let line = parley::StyleProperty::LineHeight(self.shown_line());
            self.editor.edit_styles().insert(line);
            self.editor.refresh_layout(font_ctx, layout_ctx);
        }
    }

    /// acrender: the `line-height` that the line of the field is laid out with
    pub(crate) fn shown_line(&self) -> parley::LineHeight {
        match self.own_line {
            (_, true) => parley::LineHeight::NORMAL,
            (own, false) => own,
        }
    }

    /// acrender: the text of the field, whatever is shown for it
    pub fn value(&self) -> &str {
        match &self.changed {
            Some((_, value)) => value,
            None => self.editor.raw_text(),
        }
    }

    /// acrender: makes `value` the text of the field, which is to be laid out again if it was
    /// another
    pub fn set_value(&mut self, value: &str) -> bool {
        if self.value() == value {
            return false;
        }
        match &mut self.changed {
            Some((transform, text)) => {
                value.clone_into(text);
                self.editor.set_text(&transform.in_place(value));
            }
            None => self.editor.set_text(value),
        }
        true
    }

    /// acrender: shows the text as `transform` makes it. What it returns is to be selected once that
    /// is laid out: the characters that are selected now
    pub(crate) fn set_transform(&mut self, transform: CaseTransform) -> Option<Range<usize>> {
        let transform = Some(transform).filter(|transform| !transform.is_none());
        if transform.as_ref() == self.changed.as_ref().map(|(transform, _)| transform) {
            return None;
        }
        let selected = self.editor.raw_selection();
        let units = [selected.anchor(), selected.focus()].map(|cursor| {
            let before = self.editor.raw_text().get(..cursor.index());
            before.map_or(0, |text| text.encode_utf16().count())
        });
        let value = self.value().to_owned();
        match transform {
            Some(transform) => {
                self.editor.set_text(&transform.in_place(&value));
                self.changed = Some((transform, value));
            }
            None => {
                self.editor.set_text(&value);
                self.changed = None;
            }
        }
        let shown = self.editor.raw_text();
        let [anchor, focus] = units.map(|units| {
            let mut left = units;
            let rest = shown.char_indices().find(|(_, c)| {
                let before = left == 0;
                left = left.saturating_sub(c.len_utf16());
                before
            });
            rest.map_or(shown.len(), |(byte, _)| byte)
        });
        Some(anchor..focus)
    }

    pub fn set_text(
        &mut self,
        font_ctx: &mut FontContext,
        layout_ctx: &mut LayoutContext<TextBrush>,
        text: &str,
    ) {
        // acrender: the text may be shown as other characters
        if self.set_value(text) {
            crate::fonts::seed_fallbacks(&mut font_ctx.collection, self.editor.raw_text());
            self.editor.driver(font_ctx, layout_ctx).refresh_layout();
        }
    }

    /// acrender: the size of a field with `field-sizing: content` (CSS px), that of its text, or of
    /// its placeholder while it is empty, laid out in `width` or in as much of `available` as it
    /// takes. A field with neither keeps room for the caret
    pub fn content_size(
        &self,
        width: Option<f32>,
        available: taffy::AvailableSpace,
    ) -> taffy::Size<f32> {
        let empty = self.editor.raw_text().is_empty();
        let placeholder = self.placeholder.as_ref().filter(|_| empty);
        let text = placeholder.unwrap_or(&self.editor).try_layout();
        let Some(text) = text else {
            return taffy::Size {
                width: 1.0,
                height: self.line_height,
            };
        };
        let scale = text.scale();
        let mut text = text.clone();
        text.break_all_lines(None);
        let whole = (text.full_width() / scale).max(1.0);
        if !self.is_multiline {
            return taffy::Size {
                width: whole,
                height: text.height() / scale,
            };
        }
        let least = || (text.calculate_content_widths().min / scale).clamp(1.0, whole);
        let width = width.unwrap_or_else(|| match available {
            taffy::AvailableSpace::MaxContent => whole,
            taffy::AvailableSpace::MinContent => least(),
            taffy::AvailableSpace::Definite(room) if room >= whole => whole,
            taffy::AvailableSpace::Definite(room) => room.max(least()),
        });
        if width < whole {
            text.break_all_lines(Some(width * scale));
        }
        taffy::Size {
            width,
            height: text.height() / scale,
        }
    }
}

/// acrender: a count of the steps that moving text by relatively positioned spans takes (a node
/// of the walk that works the shifts out, a shift looked up, a cluster gone through in a hit
/// test), so that a test can check they grow linearly with the number of spans by counting rather
/// than by timing
#[cfg(test)]
pub(crate) mod shift_work {
    use std::cell::Cell;

    thread_local! {
        static STEPS: Cell<u64> = const { Cell::new(0) };
    }

    pub(crate) fn step() {
        STEPS.with(|steps| steps.set(steps.get() + 1));
    }

    /// The steps counted on this thread since the last call
    pub(crate) fn take() -> u64 {
        STEPS.with(|steps| steps.replace(0))
    }
}

#[cfg(test)]
mod changed_text_tests {
    use super::{CaseTransform, TextInputData};

    fn mask(mask: char) -> CaseTransform {
        CaseTransform::of_mask(Some(mask))
    }

    /// Chrome 159: a field whose text becomes secret, or is no more, has the same characters
    /// selected
    #[test]
    fn a_mask_keeps_the_value_and_the_selected_characters() {
        let mut field = TextInputData::new(false);
        assert!(field.set_value("a\u{1f600}bc"));
        assert_eq!(field.set_transform(mask('*')), Some(0..0));
        assert_eq!(
            (field.editor.raw_text(), field.value()),
            ("*****", "a\u{1f600}bc")
        );
        assert_eq!(field.set_transform(mask('*')), None);
        assert!(!field.set_value("a\u{1f600}bc"));

        let mut fonts = parley::FontContext::new();
        let mut layouts = parley::LayoutContext::new();
        let mut driver = field.editor.driver(&mut fonts, &mut layouts);
        driver.select_byte_range(4, 3);
        assert_eq!(
            field.set_transform(mask('\u{2022}')),
            Some(std::ops::Range { start: 12, end: 9 })
        );
        let mut driver = field.editor.driver(&mut fonts, &mut layouts);
        driver.select_byte_range(12, 9);
        assert_eq!(
            field.set_transform(CaseTransform::NONE),
            Some(std::ops::Range { start: 6, end: 5 })
        );
        assert_eq!(field.editor.raw_text(), "a\u{1f600}bc");
        assert!(field.set_value("x"));
        assert_eq!(field.value(), "x");
    }
}
