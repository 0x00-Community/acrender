//! acrender: what is of vertical text only. Its boxes stand on each other's middles, not on the
//! baselines of their letters (css-writing-modes-4 §4.2), and ideographs stand upright in it. The lines are
//! laid out as horizontal ones and turned (`node::LineSpace`): a baseline in the middle is one that is
//! that far under the letters', and text that stands upright is turned back where it is painted.
use crate::layout::display::LaysOut as _;
use crate::maps::HashMap;
use std::borrow::Cow;
use std::ops::Range;

use acss::ComputedStyle;
use acss::properties::keywords::{TextOrientation, WritingMode};
use acss::values::misc::ComputedTextCombineUpright;
use icu_properties::CodePointMapData;
use icu_properties::props::VerticalOrientation;
use parley::{
    FontContext, FontFeature, FontFeatures, Layout, LayoutContext, Run, StyleProperty, TreeBuilder,
};

use super::build::{len_with_space, parent_box_style, push_part};
use super::justify::{Behind, Widened};
use crate::NodeTree;
use crate::acss_to_parley;
use crate::fonts::UprightFont;
use crate::layout::LayoutPassState;
use crate::layout::first_line::Styles;
use crate::layout::text_transform::is_mark;
use crate::node::{LineSpace, ListItemLayoutPosition, TextBrush};
use crate::text_fonts::Shown;
use crate::traits::node_id::NodeId;

/// How the letters of vertical text stand, whose line is in the middle of them
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stand {
    /// Ideographs upright, letters on their side
    Mixed,
    Upright,
}

impl Stand {
    /// `None` for horizontal text, and for text that is all on its side
    pub(crate) fn of(style: &ComputedStyle) -> Option<Self> {
        let is_vertical = cfg!(feature = "writing-mode")
            && matches!(
                style.groups.writing_mode(),
                WritingMode::VerticalRl | WritingMode::VerticalLr
            );
        match style.groups.text_orientation() {
            _ if !is_vertical => None,
            TextOrientation::Mixed => Some(Self::Mixed),
            TextOrientation::Upright => Some(Self::Upright),
            TextOrientation::Sideways => None,
        }
    }

    /// Whether `c` stands upright. The letters of scripts that are only written down the page are drawn on their
    /// side, for lines that go across
    fn has_upright(self, c: char) -> bool {
        let is_vertical_script = matches!(
            c,
            '\u{1800}'..='\u{18af}' | '\u{a840}'..='\u{a87f}' | '\u{11660}'..='\u{1167f}'
        );
        let orientation = CodePointMapData::<VerticalOrientation>::new();
        !is_vertical_script
            && (self == Self::Upright || orientation.get(c) != VerticalOrientation::Rotated)
    }
}

/// Whether `c` stands upright in text styled `style`
pub(super) fn stands_upright(style: &ComputedStyle, c: char) -> bool {
    Stand::of(style).is_some_and(|stand| stand.has_upright(c))
}

/// Whether the boxes in the lines of text styled `style` stand on each other's middles, not on the baseline of
/// their letters
pub fn stands_on_middles(style: &ComputedStyle) -> bool {
    Stand::of(style).is_some()
}

/// How far over the baseline of letters the middle of a font is that goes `ascent` over it and `descent`
/// under it (whole device pixels)
fn middle_of(ascent: f32, descent: f32) -> f32 {
    let height = ascent + descent;
    ascent - (height - (height / 2.0).floor())
}

/// The same for the first font of text styled `style`; nothing where that stands on its letters
pub(crate) fn middle(font_ctx: &mut FontContext, style: &ComputedStyle, scale: f32) -> f32 {
    if Stand::of(style).is_none() {
        return 0.0;
    }
    let font = crate::font_metrics::text_edges(font_ctx, style, scale);
    middle_of(font.ascent, font.descent)
}

/// Where the middles of the fonts are in the lines of vertical text
#[derive(Clone, Debug, Default)]
pub(crate) struct Middles {
    /// Whether what is in the lines stands on them
    stands: bool,
    /// How far each inline element is over its parent, for both to have them in one line, and how far
    /// that of its parent is over the baseline there (CSS px)
    raised: HashMap<NodeId, (f32, f32)>,
    /// How far that of what each atomic box is in is over the baseline there (device px)
    around: HashMap<NodeId, f32>,
}

impl Middles {
    /// Those in the lines of the inline root `root`
    pub(super) fn find(
        nodes: &NodeTree,
        root: NodeId,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = Self {
            stands: (nodes[root].style()).is_some_and(|style| stands_on_middles(style)),
            ..Self::default()
        };
        if !found.stands {
            return found;
        }
        let first_line = false;
        let mut pending = nodes.inline_content(root, &nodes[root]);
        found.raise_marker(nodes, root, font_ctx, scale);
        while let Some(id) = pending.pop() {
            let node = &nodes[id];
            let contents = node
                .display_style()
                .is_some_and(|display| display.is_contents());
            let is_span = node.is_non_atomic_inline();
            if is_span || contents {
                pending.extend(nodes.inline_content(root, node));
            }
            let around = parent_box_style(Styles { nodes, first_line }, node, root);
            let (Some(style), Some(around)) = (node.style(), around) else {
                continue;
            };
            let around = middle(font_ctx, around, scale);
            if is_span {
                found.raise_marker(nodes, id, font_ctx, scale);
                let raised = (around - middle(font_ctx, style, scale)) / scale;
                found.raised.insert(id, (raised, around / scale));
            } else if !contents {
                found.around.insert(id, around);
            }
        }
        found
    }

    /// Finds how far the inside marker of `item` that has a style of its own is over what follows it
    fn raise_marker(
        &mut self,
        nodes: &NodeTree,
        item: NodeId,
        font_ctx: &mut FontContext,
        scale: f32,
    ) {
        let marker = (nodes[item].element_data())
            .and_then(|element| element.list_item_data.as_deref())
            .filter(|marker| matches!(marker.position, ListItemLayoutPosition::Inside))
            .filter(|marker| marker.node != item);
        let styles = marker.and_then(|marker| {
            let style = nodes[marker.node].style()?;
            Some((marker.node, style, nodes[item].style()?))
        });
        if let Some((marker, style, around)) = styles {
            let around = middle(font_ctx, around, scale);
            let raised = (around - middle(font_ctx, style, scale)) / scale;
            self.raised.insert(marker, (raised, around / scale));
        }
    }

    pub(super) fn stands(&self) -> bool {
        self.stands
    }

    /// `align` of the element `id`, from the middle of its parent when that is from its baseline
    pub(super) fn raise(&self, id: NodeId, align: parley::VerticalAlign) -> parley::VerticalAlign {
        use parley::{AlignmentBaseline, BaselineShift};
        let (Some(&(raised, around)), BaselineShift::Length(shift)) =
            (self.raised.get(&id), align.shift)
        else {
            return align;
        };
        let more = match align.alignment {
            AlignmentBaseline::Baseline => raised,
            AlignmentBaseline::Middle => around,
            _ => return align,
        };
        parley::VerticalAlign::new(align.alignment, BaselineShift::Length(shift + more))
    }

    /// How far under the middle there the baseline of the line is that the box `id` is in (device px);
    /// `None` when it stands on that
    pub(super) fn around(&self, id: NodeId) -> Option<f32> {
        self.around.get(&id).copied()
    }
}

/// Whether each text styled `style` stands in a square of a vertical line, its letters beside each other there
/// (`text-combine-upright: all`)
pub(crate) fn combines(style: &ComputedStyle) -> bool {
    cfg!(feature = "writing-mode")
        && matches!(
            style.groups.writing_mode(),
            WritingMode::VerticalRl | WritingMode::VerticalLr
        )
        && matches!(
            style.groups.text_combine_upright(),
            ComputedTextCombineUpright::All
        )
}

/// A text that stands in one square of a vertical line
#[derive(Clone, Debug)]
struct Combined {
    range: Range<usize>,
    /// The element it is in
    node: NodeId,
    /// Whether white space at its ends is kept, and has the room it takes
    keeps_space: bool,
    /// The spacing its letters would have (CSS px), which they have none of
    spacing: f32,
    /// How wide its letters are together (device px)
    width: f32,
    /// How large the square is
    em: f32,
    /// How wide they would be in each of the [`NARROW`] forms of the font
    narrow: [f32; NARROW.len()],
    /// The first that is no space, which has the square of the line
    first: Option<usize>,
    /// Where each cluster starts in the text, how far from its first letter it is, and how wide
    places: Vec<(usize, f32, f32)>,
}

/// The forms that letters which are too wide for their square are in where the font has them: of half, a third and a
/// quarter of an em
const NARROW: [[u8; 4]; 3] = [*b"hwid", *b"twid", *b"qwid"];

impl Combined {
    /// How much narrower its letters are drawn: a text that is too wide for its square is as wide as that and a
    /// tenth
    fn scale(&self) -> f32 {
        match self.width > self.room() {
            true => self.room() / self.width,
            false => 1.0,
        }
    }

    fn room(&self) -> f32 {
        self.em * 1.1
    }

    /// From where to where its letters in `part` are, from the middle of the line
    fn across(&self, part: &Range<usize>) -> Option<(f32, f32)> {
        let within = |(start, ..): &&(usize, f32, f32)| part.contains(start);
        let mut letters = self.places.iter().filter(within);
        let &(_, left, wide) = letters.next()?;
        let right = letters
            .next_back()
            .map_or(left + wide, |(_, left, wide)| left + wide);
        let across = |x: f32| (x - self.width / 2.0) * self.scale();
        Some((across(left), across(right)))
    }
}

/// Where letters beside each other in one square of a vertical line are (device px)
#[derive(Clone, Copy, Debug)]
pub struct InSquare {
    /// From the middle of the line to the first of them in the run, were they not made narrower
    pub left: f32,
    /// How much narrower they are
    pub scale: f32,
    /// How wide all in the square are, made narrower
    pub wide: f32,
    /// From the pen at the start of the run to the top of the square
    pub top: f32,
    /// How large the square is
    pub em: f32,
}

/// Along its line a part of the letters has as much of the square as it has of their width: the places of
/// highlights on a line are told that way, whatever way the letters go
impl InSquare {
    /// Where on the line what is `x` from its middle (before the letters are made narrower) is taken to be. The pen
    /// is at `pen` at the start of the run
    pub fn along(&self, pen: f32, x: f32) -> f32 {
        pen + self.top + (x * self.scale / self.wide + 0.5) * self.em
    }

    /// The sides (left, top, right, bottom in the space of the lines) of what is from `from` to `to` that way.
    /// `middle` is where that of the line is
    pub fn stretch(&self, pen: f32, middle: f32, (from, to): (f64, f64)) -> [f64; 4] {
        let (start, em) = (f64::from(pen + self.top), f64::from(self.em));
        let part = |x: f64| ((x - start) / em).clamp(0.0, 1.0) - 0.5;
        // (the page's right is up in the space of the lines)
        let up = |x: f64| f64::from(middle) - part(x) * f64::from(self.wide);
        [start, up(to), start + em, up(from)]
    }
}

/// How much more or less of the line than they are wide some texts take, and the spaces of elements (CSS px)
type Found<'a> = (
    &'a mut Vec<(Range<usize>, f32)>,
    &'a mut HashMap<NodeId, f32>,
);

/// The text that stands upright, as it is added to lines
#[derive(Clone, Debug, Default)]
pub struct Upright {
    /// The texts that stand in squares, in order
    combined: Vec<Combined>,
    /// In bytes, in order, and whether the style asks for the narrow forms of punctuation in it
    ranges: Vec<(Range<usize>, bool)>,
    /// How much more of the line its characters take than they are wide
    pub(super) heights: Widened,
    /// The same for the spaces of each element (CSS px)
    spaces: HashMap<NodeId, f32>,
    /// The form of the letters of the squares that are too wide in their own, by where the text of each starts
    widths: HashMap<usize, [u8; 4]>,
}

impl Upright {
    /// Whether `run` is to be turned back where it is painted
    pub fn has_run(&self, run: &Run<'_, TextBrush>) -> bool {
        self.range_at(run.text_range().start).is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.ranges.clear();
        self.combined.clear();
    }

    /// Has all letters in their own forms, for a text that is another one
    pub(crate) fn forget_widths(&mut self) {
        self.widths.clear();
    }

    pub(crate) fn has_squares(&self) -> bool {
        !self.combined.is_empty()
    }

    /// The text in one square that the one at `byte` is in
    fn combined_at(&self, byte: usize) -> Option<&Combined> {
        let after = (self.combined).partition_point(|text| text.range.end <= byte);
        (self.combined.get(after)).filter(|text| text.range.contains(&byte))
    }

    /// Where the letters of `run` are if they are beside each other in one square of the line
    pub fn in_square(&self, run: &Run<'_, TextBrush>) -> Option<InSquare> {
        let start = run.text_range().start;
        let text = self.combined_at(start)?;
        let at = text.places.iter().find(|(byte, ..)| *byte >= start)?.1;
        Some(InSquare {
            left: at - text.width / 2.0,
            scale: text.scale(),
            wide: text.width * text.scale(),
            top: if text.first.is_some_and(|first| first < start) {
                -text.em
            } else {
                0.0
            },
            em: text.em,
        })
    }

    /// Where `part` of the text is if its letters are beside each other in one square of the line: all of the
    /// text there, and from where to where they are across the line, from its middle (device px)
    pub fn across_square(&self, part: Range<usize>) -> Option<(Range<usize>, (f32, f32))> {
        let text = self.combined_at(part.start)?;
        Some((text.range.clone(), text.across(&part)?))
    }

    /// The texts in squares that `range` has some of, and which part of the width of the letters that is
    pub(crate) fn squares_in(
        &self,
        range: &Range<usize>,
    ) -> impl Iterator<Item = (Range<usize>, Option<(f64, f64)>)> {
        let (from, to) = (range.start, range.end);
        let first = (self.combined).partition_point(|text| text.range.end <= from);
        let texts = self.combined[first..].iter();
        let texts = texts.take_while(move |text| text.range.start < to);
        texts.map(move |text| {
            let of = |x: f32| f64::from(x / (text.width * text.scale()) + 0.5);
            let part = text.range.start.max(from)..text.range.end.min(to);
            let across = text.across(&part).filter(|_| text.width > 0.0);
            (text.range.clone(), across.map(|(a, b)| (of(a), of(b))))
        })
    }

    /// The letter in the square the text at `byte` is in that is nearest to what is `x` to the right of the middle
    /// of the line, and whether that is on its left half
    pub(crate) fn letter_across(&self, byte: usize, x: f32) -> Option<(Range<usize>, bool)> {
        let text = self.combined_at(byte)?;
        let x = x / text.scale() + text.width / 2.0;
        let is_before = |&(_, left, wide): &(usize, f32, f32)| left + wide <= x;
        let at = text.places.iter().take_while(|place| is_before(place));
        let at = at.count().min(text.places.len().checked_sub(1)?);
        let (start, left, wide) = text.places[at];
        let end = (text.places.get(at + 1)).map_or(text.range.end, |next| next.0);
        Some((start..end, x < left + wide / 2.0))
    }

    /// That of `text`, of a control styled `style`, which is laid out as one of letters on their side: what
    /// takes as much of the line either way
    pub fn of_control(style: &ComputedStyle, text: &str) -> Self {
        let mut upright = Self::default();
        if Stand::of(style).is_none() {
            return upright;
        }
        for (start, c) in text.char_indices() {
            let end = start + c.len_utf8();
            match upright.ranges.last_mut() {
                Some((last, _)) if last.end == start && (Stand::Mixed.has_upright(c)) => {
                    last.end = end;
                }
                _ if Stand::Mixed.has_upright(c) => upright.ranges.push((start..end, false)),
                _ => {}
            }
        }
        upright
    }

    /// The one the text at `byte` is in
    fn range_at(&self, byte: usize) -> Option<&(Range<usize>, bool)> {
        let after = (self.ranges).partition_point(|(range, _)| range.end <= byte);
        (self.ranges.get(after)).filter(|(range, _)| range.contains(&byte))
    }

    /// Finds how high its characters are in `layout`, built of `text`, and says whether they were otherwise
    /// there. Those at some bytes are less high, by what `taken` says (device px).
    pub(crate) fn measure(
        &mut self,
        layout: &mut Layout<TextBrush>,
        text: &str,
        taken: impl Fn(usize) -> f32,
    ) -> bool {
        if self.ranges.is_empty() && self.combined.is_empty() {
            self.spaces.clear();
            return !std::mem::take(&mut self.heights).is_empty();
        }
        // (runs are only told of lines)
        layout.break_all_lines(None);
        let mut found: Vec<(Range<usize>, f32)> = Vec::new();
        let mut spaces = HashMap::default();
        let forms = self.widths.len();
        self.measure_combined(layout, text, (&mut found, &mut spaces));
        for run in layout.lines().flat_map(|line| line.runs()) {
            let Some(&(_, is_narrow)) = self.range_at(run.text_range().start) else {
                continue;
            };
            let Some(font) = UprightFont::of(&run) else {
                continue;
            };
            for cluster in run.clusters() {
                let range = cluster.text_range();
                let glyph = cluster.glyphs().find(|glyph| font.width(glyph.id) > 0.0);
                let Some(glyph) = glyph else {
                    continue;
                };
                let narrow = if is_narrow {
                    font.narrowed(glyph.id)
                } else {
                    0.0
                };
                let height = font.height(glyph.id) - narrow - taken(range.start);
                let more = (height - font.width(glyph.id)) / layout.scale();
                if text[range.clone()].starts_with([' ', '\u{a0}']) {
                    spaces.insert(cluster.style().brush.id, more);
                } else if more.abs() > 0.01 {
                    found.push((range, more));
                }
            }
        }
        found.sort_by_key(|(range, _)| range.start);
        let mut heights = Widened::default();
        for (range, more) in found {
            heights.add(range, more);
        }
        let differs =
            self.widths.len() != forms || heights != self.heights || spaces != self.spaces;
        self.heights = heights;
        self.spaces = spaces;
        differs
    }

    /// Finds how wide the letters are that are beside each other in squares, and adds how much more or less of
    /// the line than that each takes to `found`, or to `spaces`: the first of a text all of the square
    fn measure_combined(
        &mut self,
        layout: &Layout<TextBrush>,
        text: &str,
        (found, spaces): Found<'_>,
    ) {
        if self.combined.is_empty() {
            return;
        }
        // (white space the text ends with may be out of it)
        self.combined.retain_mut(|own| {
            own.range.end = own.range.end.min(text.len());
            !own.range.is_empty()
        });
        // the clusters: in which text, where, how wide in each form, and how much more of the line they have
        let mut all: Vec<(usize, Range<usize>, [f32; NARROW.len() + 1], f32)> = Vec::new();
        for run in layout.lines().flat_map(|line| line.runs()) {
            let start = run.text_range().start;
            let Some((of, combined)) = (self.combined.iter_mut())
                .enumerate()
                .find(|(_, text)| text.range.contains(&start))
            else {
                continue;
            };
            let Some(font) = UprightFont::of(&run) else {
                continue;
            };
            let own = &text[combined.range.clone()];
            // (white space at its ends that is not kept has no room, but alone it has the square)
            let is_blank = |c: char| matches!(c, ' ' | '\t' | '\n');
            let is_all_blank = own.chars().all(is_blank);
            let from = own.len() - own.trim_start_matches(is_blank).len();
            let to = own.trim_end_matches(is_blank).len();
            let within = match is_all_blank || combined.keeps_space {
                true => combined.range.clone(),
                false => combined.range.start + from..combined.range.start + to,
            };
            let is_space = |c: char| matches!(c, ' ' | '\u{a0}');
            let first = own.find(|c| !is_space(c));
            combined.first = first.map(|at| combined.range.start + at);
            combined.em = run.font_size();
            let em = combined.em / layout.scale();
            for cluster in run.clusters() {
                let range = cluster.text_range();
                let wide: f32 = cluster.glyphs().map(|glyph| font.width(glyph.id)).sum();
                let mut widths = [wide; NARROW.len() + 1];
                for (wide, form) in widths[1..].iter_mut().zip(NARROW) {
                    let other = |glyph: u32| font.replaced(glyph, form).unwrap_or(glyph);
                    let glyphs = cluster.glyphs().map(|glyph| font.width(other(glyph.id)));
                    *wide = glyphs.sum();
                }
                let more = match combined.first {
                    Some(first) if first == range.start => em,
                    Some(_) => 0.0,
                    None => em / own.chars().count() as f32,
                };
                if within.contains(&range.start) {
                    (combined.places).push((range.start, combined.width, wide));
                    combined.width += wide;
                    for (sum, wide) in combined.narrow.iter_mut().zip(&widths[1..]) {
                        *sum += wide;
                    }
                }
                all.push((of, range, widths, more - combined.spacing));
            }
        }
        let forms = self.narrower_forms();
        for (of, range, widths, more) in all {
            let takes = more - widths[forms[of]] / layout.scale();
            match text[range.clone()].starts_with([' ', '\u{a0}']) {
                true => drop(spaces.insert(self.combined[of].node, takes)),
                false => found.push((range, takes)),
            }
        }
    }

    /// Finds in which other form of the font the letters of each text are to be: 0 for that they are in, or the place
    /// of the first in [`NARROW`], from 1, that they are not too wide for their square in where they are
    fn narrower_forms(&mut self) -> Vec<usize> {
        let mut forms = Vec::new();
        for text in &self.combined {
            let fits = |sum: &f32| *sum <= text.room();
            let form = (text.width > text.room())
                .then(|| text.narrow.iter().position(fits))
                .flatten();
            forms.push(form.map_or(0, |form| form + 1));
            if let Some(form) = form {
                self.widths.insert(text.range.start, NARROW[form]);
            }
        }
        forms
    }

    /// Lays out `text` that is by itself, as that of a marker beside the lines, in the style `of` and in that
    /// for the builder, which `push` adds it to
    pub(crate) fn lay_out_apart(
        (layout_ctx, font_ctx, scale): (&mut LayoutContext<TextBrush>, &mut FontContext, f32),
        look: &parley::TextStyle<'_, '_, TextBrush>,
        text: &str,
        of: (NodeId, &ComputedStyle, Shown<'_>),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) -> (Layout<TextBrush>, Self) {
        let mut upright = Self::default();
        let mut build = || {
            let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, look);
            builder.set_base_direction(acss_to_parley::base_direction(of.1));
            upright.clear();
            upright.push_apart(&mut builder, text, of, &mut push);
            let mut layout = builder.build().0;
            let differs = upright.measure(&mut layout, text, |_| 0.0);
            (layout, differs)
        };
        // (how high it is, where it stands upright, is known once it is there)
        let mut layout = match build() {
            (_, true) => build().0,
            (layout, false) => layout,
        };
        layout.break_all_lines(None);
        (layout, upright)
    }

    /// Adds `text` that is by itself, as high as it was found to be
    fn push_apart(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        of: (NodeId, &ComputedStyle, Shown<'_>),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        let heights = self.heights.clone();
        let spacing = acss_to_parley::letter_spacing(of.1);
        let behind = &mut Behind {
            gaps: &[],
            features: &[],
            mark: |_: &mut TreeBuilder<TextBrush>| {},
        };
        self.push(builder, text, of, |builder, text| {
            heights.push(builder, text, spacing, behind, &mut push);
        });
    }

    /// Adds `text` of the element `node`, styled `style`, with `push`, what stands upright of it apart
    pub(super) fn push(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (node, style, shown): (NodeId, &ComputedStyle, Shown<'_>),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        if combines(style) {
            return self.push_combined(builder, text, (node, style, shown), push);
        }
        let Some(stand) = Stand::of(style) else {
            return push(builder, text);
        };
        let is_upright = |c| stand.has_upright(c);
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let upright = is_upright(first);
            let end = rest
                .char_indices()
                .find(|&(_, c)| !is_mark(c) && is_upright(c) != upright)
                .map_or(rest.len(), |(at, _)| at);
            let (piece, after) = rest.split_at(end);
            rest = after;
            if !upright {
                push(builder, piece);
                continue;
            }
            let start = len_with_space(builder);
            let features = vertical_features(style, shown);
            let vhal = acss_to_parley::feature(b"vhal", 1).tag;
            let is_narrow = features.iter().any(|f| f.tag == vhal && f.value != 0);
            let features = Cow::Owned(features);
            let space = self.spaces.get(&node).copied().unwrap_or_default();
            let space = acss_to_parley::word_spacing(style) + space;
            builder.push_shaping_split();
            push_part(
                builder,
                &[
                    StyleProperty::FontFeatures(FontFeatures::List(features)),
                    StyleProperty::WordSpacing(space),
                ],
            );
            push(builder, piece);
            builder.pop_style_span();
            builder.push_shaping_split();
            let end = builder.text().len();
            if end > start {
                self.ranges.push((start..end, is_narrow));
            }
        }
    }
}

impl Upright {
    /// Adds `text`, which stands in one square with the text before it that is of the same element
    fn push_combined(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (node, style, shown): (NodeId, &ComputedStyle, Shown<'_>),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        let start = len_with_space(builder);
        let goes_on = |last: &&Combined| last.node == node && last.range.end == start;
        let of = (self.combined.last().filter(goes_on)).map_or(start, |last| last.range.start);
        let mut features = acss_to_parley::font_features(style, shown);
        let narrow = self.widths.get(&of);
        features.extend(narrow.map(|form| acss_to_parley::feature(form, 1)));
        let features = Cow::Owned(features);
        let space = self.spaces.get(&node).copied().unwrap_or_default();
        builder.push_shaping_split();
        push_part(
            builder,
            &[
                StyleProperty::FontFeatures(FontFeatures::List(features)),
                StyleProperty::WordSpacing(space),
            ],
        );
        // (a line does not end in the square)
        match text.contains('\n') {
            true => push(builder, &text.replace('\n', " ")),
            false => push(builder, text),
        }
        builder.pop_style_span();
        builder.push_shaping_split();
        let end = len_with_space(builder);
        match self.combined.last_mut() {
            _ if end <= start => {}
            Some(last) if last.node == node && last.range.end == start => last.range.end = end,
            _ => self.combined.push(Combined {
                range: start..end,
                node,
                keeps_space: acss_to_parley::white_space_collapse(style)
                    == parley::WhiteSpaceCollapse::Preserve,
                spacing: acss_to_parley::letter_spacing(style),
                width: 0.0,
                em: 0.0,
                narrow: [0.0; NARROW.len()],
                first: None,
                places: Vec::new(),
            }),
        }
    }
}

/// The features of the glyphs of text that stands upright: those for vertical lines, and none of those
/// that glyphs beside each other have, but where the style asks for them
pub(super) fn vertical_features(style: &ComputedStyle, shown: Shown<'_>) -> Vec<FontFeature> {
    let mut features = acss_to_parley::font_features(style, shown);
    let own = [
        (b"vert", 1),
        (b"calt", 0),
        (b"clig", 0),
        (b"kern", 0),
        (b"liga", 0),
    ];
    for (tag, value) in own {
        let feature = acss_to_parley::feature(tag, value);
        if !features.iter().any(|known| known.tag == feature.tag) {
            features.push(feature);
        }
    }
    features.sort_by_key(|feature| feature.tag);
    features
}

/// `features` of the text of a control styled `style`, and the forms its characters have where they stand
/// upright (see [`Upright::of_control`])
pub(crate) fn with_vertical_forms(style: &ComputedStyle, features: &mut FontFeatures<'_>) {
    let vert = acss_to_parley::feature(b"vert", 1);
    let FontFeatures::List(list) = features else {
        return;
    };
    if Stand::of(style).is_some() && !list.iter().any(|own| own.tag == vert.tag) {
        list.to_mut().push(vert);
    }
}

impl LayoutPassState<'_> {
    /// How far the baseline that the inline root `node` has for the boxes around it is over that of
    /// its letters (device px)
    pub(in crate::layout) fn central_baseline_of(&self, node: NodeId) -> f32 {
        let Some(style) = self.nodes[node].style().filter(|s| Stand::of(s).is_some()) else {
            return 0.0;
        };
        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
        middle(&mut fonts, style, self.viewport.scale())
    }

    /// Gives the item `node` of a flex or grid container the baseline it has in the lines of that where
    /// nothing in it has one: its middle, where the letters around it stand on theirs
    pub(in crate::layout) fn stand_on_middle(
        &self,
        node: NodeId,
        output: &mut taffy::LayoutOutput,
    ) {
        if output.baselines.first.is_some() || !self.frame().is_vertical() {
            return;
        }
        let container = self.nodes[node].layout_parent.get();
        let container = container.map(|id| &self.nodes[id]).filter(|container| {
            container.table_context().is_none() && container.taffy_display().holds_items()
        });
        let is_central =
            |container: &crate::Node| container.style().is_some_and(|s| Stand::of(s).is_some());
        if container.is_some_and(is_central) {
            let middle = Some(output.size.height / 2.0);
            output.baselines = taffy::Baselines {
                first: middle,
                last: output.baselines.last.or(middle),
            };
        }
    }

    /// What the control `node` has for a baseline, from where its block axis starts, when that of its letters
    /// is `under` its side that their tops are at, and it is `height` high (CSS px)
    pub(in crate::layout) fn baseline_of_control(
        &self,
        node: NodeId,
        height: f32,
        under: f32,
    ) -> f32 {
        let under = under - self.central_baseline_of(node) / self.viewport.scale();
        match LineSpace::is_upside_down(self.nodes[node].writing_mode()) {
            true => height - under,
            false => under,
        }
    }
}

#[cfg(all(test, feature = "writing-mode"))]
mod tests;
