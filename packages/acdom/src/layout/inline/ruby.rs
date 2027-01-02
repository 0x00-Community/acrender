//! acrender: ruby (css-ruby-1): short annotations over or under the text they belong to.
//!
//! A `ruby` element is laid out in the lines like any inline element. Each `ruby-text` box in it goes
//! with what is before it, its base. The annotation is an inline box without a size in the lines, right
//! behind its base, and is put over the base once the lines are placed ([`place`]). Where it is wider
//! than the base, there is room on both sides of that, two more inline boxes ([`InlineEdge::ruby_id`]).
//! As in Chrome 159:
//! - An annotation may reach over the text next to the ruby by up to half its font size, unless that
//!   text is larger, or with `ruby-overhang: spaces` over the white space there and what is blank of
//!   a bracket ([`blank`]). It does not at the ends of a line, which is only known once the lines are broken ([`bar`]).
//! - `ruby-align` spreads the narrower of the two between its CJK characters and at its spaces. They are
//!   given `letter-spacing`, and the text is shaped again for it, like that with tabs (`tabs`).
//! - No line ends in a base of up to four characters, or in one that is no wider than its annotation.
//! - Annotations need room as the marks of `text-emphasis` do (`emphasis::moved`).
//!
//! An annotation does not follow its base onto a second line: it is over what is on the first one.
use crate::maps::{HashMap, HashSet};
use std::collections::BTreeMap;
use std::ops::Range;

use acss::ComputedStyle;
use acss::properties::keywords::{RubyAlign, RubyOverhang};
use acss::values::RubyPosition;
use acss::values::display::{Display, Inside, Internal};
use icu_segmenter::GraphemeClusterSegmenter;
use parley::{Alignment, AlignmentOptions, PositionedLayoutItem, StyleProperty, TreeBuilder};
use taffy::{
    AvailableSpace, CoreStyle as _, LayoutInput, LayoutPartialTree as _, ResolveOrZero as _,
    RunMode, Size, SizingMode,
};

use super::emphasis::em_over;
use crate::acss_to_parley;
use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::{InlineEdge, TextBrush, TextLayout};
use crate::traits::node_id::NodeId;
use crate::{Node, NodeTree};

const OBJECT: char = '\u{FFFC}';

/// The most characters of a base that is always kept on one line
const SHORT: usize = 4;

/// Text that is shaped again may be a little wider or narrower than it was: this often at most
const ROUNDS: usize = 3;

/// How often lines are broken again for annotations at their ends, at most
const MOST_TRIES: usize = 4;

/// The ruby annotations of an inline root
#[derive(Clone, Default)]
pub struct Rubies {
    /// In the order they are in the text, so those in a base before the one of the base
    pairs: Vec<Pair>,
    /// Which pair each annotation is of
    known: HashMap<NodeId, usize>,
    /// How often the lines were broken again because an annotation reached over an end of one
    tries: usize,
    /// Those over and under the lines that are there, for what is beyond them
    placed: Vec<Annotation>,
    /// Which of those each annotation is
    places: HashMap<NodeId, usize>,
    /// The characters with more space after them, by their bytes in the text, and how much (px)
    spread: Vec<(usize, f32)>,
}

/// A base and its annotation
#[derive(Clone, Debug)]
struct Pair {
    annotation: NodeId,
    /// The bytes of the base in the text
    base: Range<usize>,
    /// Which inline boxes the rooms before and after the base are, and the annotation
    boxes: [usize; 3],
    /// Whether no line ends in the base, whatever is in it
    whole: bool,
    /// How wide the annotation is (layout units, as all that follows)
    width: f32,
    /// How wide the rooms are, and how much of that the text next to them gives
    rooms: [f32; 2],
    over: [f32; 2],
    /// Whether it does not after all, at the start or the end of a line
    barred: [bool; 2],
    /// The em box of the ruby element, over and under its baseline
    em: Extent,
    /// The one of the annotation, with what is around its content
    own: Extent,
    around: [f32; 2],
    under: bool,
}

/// How far something reaches over and under a baseline
#[derive(Clone, Copy, Debug, Default)]
struct Extent([f32; 2]);

/// How much of `own`, a side of a font, is of its em box, which goes `em` that way: as many whole pixels
/// less as that is less
pub(super) fn em_in(own: f32, em: f32) -> f32 {
    own - (own - em).floor().max(0.0)
}

impl Extent {
    /// What text takes in an element whose font is `own` (its ascent and descent) high, as Chrome 159
    /// has it: as many whole pixels less than that as the em box is lower. That is of the font the text
    /// is in, in the size `size`, `part` of it over the baseline
    fn em((ascent, descent): (f32, f32), size: f32, part: f32) -> Self {
        Self([
            em_in(ascent, part * size),
            em_in(descent, (1.0 - part) * size),
        ])
    }

    /// That of text on its side or upright, whose em box is in the middle of its font: half as many whole
    /// pixels as hold the em on each side of that
    fn on_middle((ascent, descent): (f32, f32), size: f32) -> Self {
        let half = (ascent + descent) / 2.0;
        let middle = ascent - half;
        let em = half.min((size / 2.0).ceil());
        Self([middle + em, em - middle])
    }

    fn up(self, by: f32) -> Self {
        let Self([over, under]) = self;
        Self([over + by, under - by])
    }

    fn union(self, Self(b): Self) -> Self {
        let Self(a) = self;
        Self([a[0].max(b[0]), a[1].max(b[1])])
    }
}

/// Whether the children of `node` are bases and annotations
pub(crate) fn is_ruby(node: &Node) -> bool {
    let display = node.style().map(|style| *style.groups.display());
    matches!(
        display,
        Some(Display::Pair {
            inside: Inside::Ruby,
            ..
        })
    )
}

/// Whether `node` is the annotation of what is before it
pub(crate) fn is_annotation(nodes: &NodeTree, node: &Node) -> bool {
    let display = node.style().map(|style| *style.groups.display());
    display == Some(Display::Internal(Internal::RubyText))
        && (node.parent.and_then(|parent| nodes.get(parent))).is_some_and(is_ruby)
}

/// Whether text is spread at `c`, not only at spaces
fn is_wide(c: char) -> bool {
    matches!(u32::from(c),
        0x1100..=0x11FF
        | 0x2E80..=0xD7FF
        | 0xF900..=0xFAFF
        | 0xFE30..=0xFE4F
        | 0xFF00..=0xFFEF
        | 0x1F000..=0x1FAFF
        | 0x20000..=0x3FFFF)
}

fn is_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{a0}'
}

/// How much of the character `c`, `width` wide in text of the size `size`, is blank on the side of a ruby
/// after it (0) or before it (1), as in Chrome 159: half of a bracket, a quarter of a dot in the middle
fn blank(c: Option<char>, side: usize, width: f32, size: f32) -> f32 {
    let is_full = (width - size).abs() < size * 0.05;
    let part = match c {
        Some('\u{b7}' | '\u{2027}' | '\u{30fb}') => 0.25,
        Some(
            '\u{3009}' | '\u{300b}' | '\u{300d}' | '\u{300f}' | '\u{3011}' | '\u{3015}'
            | '\u{3017}' | '\u{3019}' | '\u{301b}' | '\u{301e}' | '\u{301f}' | '\u{ff09}'
            | '\u{ff3d}' | '\u{ff5d}' | '\u{ff60}',
        ) if side == 0 => 0.5,
        Some(
            '\u{3008}' | '\u{300a}' | '\u{300c}' | '\u{300e}' | '\u{3010}' | '\u{3014}'
            | '\u{3016}' | '\u{3018}' | '\u{301a}' | '\u{301d}' | '\u{ff08}' | '\u{ff3b}'
            | '\u{ff5b}' | '\u{ff5f}',
        ) if side == 1 => 0.5,
        _ => 0.0,
    };
    if is_full { part * width } else { 0.0 }
}

/// The bytes in `text` of the characters after which it can be spread, which starts at `from`
fn places(text: &str, from: usize) -> Vec<usize> {
    let mut places = Vec::new();
    let mut before: Option<(usize, char)> = None;
    for (at, grapheme) in GraphemeClusterSegmenter::new()
        .segment_str(text)
        .zip(GraphemeClusterSegmenter::new().segment_str(text).skip(1))
        .map(|(start, end)| (start, &text[start..end]))
    {
        let Some(c) = grapheme.chars().next().filter(|&c| c != OBJECT) else {
            continue;
        };
        if let Some((last, before)) = before
            && (before == ' ' || c != ' ' && (is_wide(before) || is_wide(c)))
        {
            places.push(from + last);
        }
        before = Some((at, c));
    }
    places
}

/// How much space goes to each of `places` places in something that is `free` narrower than what it is next
/// to, and to each side of it
fn shares(align: RubyAlign, places: usize, free: f32) -> (f32, [f32; 2]) {
    let gaps = places as f32;
    let gap = match align {
        RubyAlign::SpaceBetween if places > 0 => free / gaps,
        RubyAlign::SpaceAround if places > 0 => free / (gaps + 1.0),
        _ => 0.0,
    };
    let rest = (free - gap * gaps).max(0.0);
    match align {
        RubyAlign::Start => (gap, [0.0, rest]),
        _ => (gap, [rest / 2.0; 2]),
    }
}

/// The alignment of the text of an annotation in the room it has
pub(super) fn alignment(style: &ComputedStyle) -> Alignment {
    match style.groups.ruby_align() {
        RubyAlign::Start => Alignment::Start,
        _ => Alignment::Center,
    }
}

/// What of the ruby is known while the text of an inline root is built
pub(super) struct Building {
    before: Rubies,
    /// Which bases are kept on one line, though they are long
    whole: HashSet<NodeId>,
    /// Where the bases start that are open
    open: Vec<usize>,
    /// Whether all of the text is an annotation
    annotation: bool,
    next: usize,
}

impl Building {
    pub(super) fn new(before: Rubies, annotation: bool) -> Self {
        let whole = before.pairs.iter().filter(|pair| pair.whole);
        Self {
            whole: whole.map(|pair| pair.annotation).collect(),
            before,
            open: Vec::new(),
            annotation,
            next: 0,
        }
    }

    /// Whether what is added now is a base or an annotation, where a `<br>` is as a space
    pub(super) fn is_inside(&self) -> bool {
        self.annotation || !self.open.is_empty()
    }

    /// A base starts at the end of `text`
    pub(super) fn starts(&mut self, text: &str) {
        self.open.push(text.len());
    }

    /// The base of `annotation` is all in `text`, but for the box of the annotation behind it. Whether no line
    /// ends in it, and where it is
    pub(super) fn ends(&mut self, annotation: NodeId, text: &str) -> Option<Range<usize>> {
        let base = self.open.pop()?..text.len().checked_sub(OBJECT.len_utf8())?;
        let written = text.get(base.clone())?.chars().filter(|&c| c != OBJECT);
        let short = written.take(SHORT + 1).count() <= SHORT;
        (short || self.whole.contains(&annotation)).then_some(base)
    }

    /// Adds `text`, whose own letter spacing is `spacing`
    pub(super) fn push(&mut self, builder: &mut TreeBuilder<TextBrush>, text: &str, spacing: f32) {
        let spread = &self.before.spread;
        if !(self.annotation || !self.open.is_empty()) || spread.is_empty() {
            builder.push_text(text);
            return;
        }
        let ends = GraphemeClusterSegmenter::new().segment_str(text);
        let mut start = 0;
        for end in ends.skip(1) {
            let at = super::build::len_with_space(builder);
            self.next += spread[self.next..].partition_point(|(place, _)| *place < at);
            let more = spread.get(self.next).filter(|(place, _)| *place == at);
            if let Some((_, more)) = more {
                let more = [StyleProperty::LetterSpacing(spacing + more)];
                super::build::push_part(builder, &more);
            }
            builder.push_text(&text[start..end]);
            if more.is_some() {
                builder.pop_style_span();
            }
            start = end;
        }
    }

    /// The pairs in `layout`, just built
    pub(super) fn done(self, layout: &parley::Layout<TextBrush>) -> Rubies {
        let mut before: HashMap<NodeId, Pair> = (self.before.pairs.into_iter())
            .map(|pair| (pair.annotation, pair))
            .collect();
        let mut starts: Vec<(usize, usize)> = Vec::new();
        let mut pairs: Vec<Pair> = Vec::new();
        let mut last = (0, 0, 0);
        for (nth, ibox) in layout.inline_boxes().enumerate() {
            if let Some(edge) = InlineEdge::ruby_of(ibox.id) {
                if !edge.end {
                    starts.push((nth, ibox.index + OBJECT.len_utf8()));
                } else if let Some((start, from)) = starts.pop()
                    // (some have no box in the lines: hidden inputs, what is in the top layer)
                    && last.2 == edge.node.as_u64()
                {
                    let known = before.remove(&edge.node);
                    let known = known.unwrap_or_else(|| Pair::new(edge.node));
                    pairs.push(Pair {
                        base: from..last.1,
                        boxes: [start, nth, last.0],
                        ..known
                    });
                }
            }
            last = (nth, ibox.index, ibox.id);
        }
        Rubies {
            known: places_of(pairs.iter().map(|pair| pair.annotation)),
            pairs,
            spread: self.before.spread,
            ..Default::default()
        }
    }
}

impl Pair {
    fn new(annotation: NodeId) -> Self {
        Self {
            annotation,
            base: 0..0,
            boxes: [0; 3],
            whole: false,
            width: 0.0,
            rooms: [0.0; 2],
            over: [0.0; 2],
            barred: [false; 2],
            em: Extent::default(),
            own: Extent::default(),
            around: [0.0; 2],
            under: false,
        }
    }

    fn room(&self, side: usize) -> f32 {
        match self.barred[side] {
            true => self.rooms[side],
            false => self.rooms[side] - self.over[side],
        }
    }
}

impl Rubies {
    /// The indices of the boxes the annotations are, in order
    pub(super) fn annotations(&self) -> Vec<usize> {
        let mut boxes: Vec<usize> = self.pairs.iter().map(|pair| pair.boxes[2]).collect();
        boxes.sort_unstable();
        boxes
    }

    pub(super) fn placed(&self) -> &[Annotation] {
        &self.placed
    }

    pub fn is_empty(&self) -> bool {
        self.pairs.is_empty()
    }

    /// How wide the room beside a base is that the inline box `id` stands for
    pub(super) fn width_of(&self, id: u64) -> Option<f32> {
        let edge = InlineEdge::ruby_of(id)?;
        let pair = self.known.get(&edge.node).map(|&at| &self.pairs[at]);
        Some(pair.map_or(0.0, |pair| pair.room(usize::from(edge.end))))
    }

    /// From where to where the annotation `annotation` goes on the line `line`, over its base and the text next to it
    pub fn across(&self, annotation: NodeId, line: usize) -> Option<(f32, f32)> {
        let placed = &self.placed[*self.places.get(&annotation)?];
        (placed.line == line).then_some((placed.x, placed.x + placed.width))
    }

    /// How far beyond the text at `x` of the line with this `baseline` its annotations reach, over it or under it: where
    /// other marks are then
    pub fn beyond(&self, baseline: f32, x: f32, under: bool) -> f32 {
        let there = self.placed.iter().filter(|placed| {
            placed.under == under
                && (placed.of_line - baseline).abs() < 0.5
                && (placed.x..placed.x + placed.width).contains(&x)
        });
        there.map(|placed| placed.height).fold(0.0, f32::max)
    }

    /// Whether the inline box `id` is an annotation
    pub(super) fn has(&self, id: u64) -> bool {
        InlineEdge::of(id).is_none() && self.known.contains_key(&NodeId::from_u64(id))
    }

    /// How much wider the text is than it would be without what it is spread by (px)
    pub(super) fn spread_by(&self) -> f32 {
        self.spread.iter().map(|(_, more)| more).sum()
    }
}

fn places_of(nodes: impl Iterator<Item = NodeId>) -> HashMap<NodeId, usize> {
    nodes.enumerate().map(|(at, node)| (node, at)).collect()
}

/// Gives the rooms beside the bases their widths, `all` of them or without what is over the text there
fn set_rooms(text: &mut TextLayout, all: bool) {
    let TextLayout { layout, rubies, .. } = text;
    for pair in &rubies.pairs {
        for side in [0, 1] {
            let width = if all {
                pair.rooms[side]
            } else {
                pair.room(side)
            };
            layout.edit_inline_box(pair.boxes[side], |ibox| ibox.width = width);
        }
    }
}

/// The narrowest that `text` can be, whose widths are `widths`: annotations are not over other text then
pub(super) fn content_widths(
    text: &mut TextLayout,
    widths: parley::ContentWidths,
) -> parley::ContentWidths {
    if text.rubies.is_empty() {
        return widths;
    }
    set_rooms(text, true);
    let min = text.layout.calculate_content_widths().min;
    set_rooms(text, false);
    parley::ContentWidths {
        min: min.max(widths.min).min(widths.max),
        max: widths.max,
    }
}

/// Whether some annotation of `text` would reach over the start or the end of its line, just
/// broken: it has room there now, and the lines are to be broken again
pub(super) fn bar(text: &mut TextLayout) -> bool {
    let TextLayout {
        layout,
        rubies,
        text: written,
        ..
    } = &mut *text;
    let is_over = |pair: &Pair| pair.over.iter().any(|&over| over > 0.0);
    if !rubies.pairs.iter().any(is_over) || rubies.tries == MOST_TRIES {
        return false;
    }
    rubies.tries += 1;
    // (one that is no longer at the end of a line may reach over what is there, but not back and forth)
    let last = rubies.tries == MOST_TRIES;
    let mut changed = false;
    let mut lines = layout.lines().map(|line| line.text_range()).peekable();
    let mut pairs: Vec<&mut Pair> = rubies.pairs.iter_mut().collect();
    pairs.sort_by_key(|pair| pair.base.start);
    let nothing = |range: Range<usize>| {
        let between = written.get(range).unwrap_or_default();
        between
            .chars()
            .all(|c| c == OBJECT || c.is_ascii_whitespace())
    };
    for pair in pairs {
        while lines.next_if(|line| line.end <= pair.base.start).is_some() {}
        let Some(line) = lines.peek() else {
            break;
        };
        let ends = [
            nothing(line.start..pair.base.start),
            pair.base.end < line.end && nothing(pair.base.end..line.end),
        ];
        for side in [0, 1] {
            let barred = pair.over[side] > 0.0 && (ends[side] || last && pair.barred[side]);
            changed |= barred != pair.barred[side];
            pair.barred[side] = barred;
        }
    }
    drop(lines);
    if changed {
        set_rooms(text, false);
    }
    changed
}

/// A character, or a box, of a text whose lines are not broken
struct Part {
    at: usize,
    width: f32,
    /// The element whose text it is
    of: Option<NodeId>,
    /// The size of its text, `None` for a box
    size: Option<f32>,
}

/// What is in `text`, in its order
fn parts(text: &TextLayout) -> Vec<Part> {
    let boxes = text.layout.inline_boxes();
    let mut parts: Vec<Part> = boxes
        .map(|ibox| Part {
            at: ibox.index,
            width: ibox.width,
            of: None,
            size: None,
        })
        .collect();
    let boxed = parts.len();
    for line in text.layout.lines() {
        for run in line.runs() {
            for cluster in run.clusters() {
                let at = cluster.text_range().start;
                if (parts[..boxed].binary_search_by_key(&at, |part| part.at)).is_err() {
                    let brush = cluster.style().brush;
                    parts.push(Part {
                        at,
                        width: cluster.advance(),
                        of: Some(brush.id),
                        size: Some(text.fonts.font_size(brush, run.font_size())),
                    });
                }
            }
        }
    }
    parts.sort_by_key(|part| part.at);
    parts
}

fn width_in(parts: &[Part], range: &Range<usize>) -> f32 {
    let from = parts.partition_point(|part| part.at < range.start);
    let to = parts.partition_point(|part| part.at < range.end);
    let parts = parts.get(from..to).unwrap_or_default();
    parts.iter().map(|part| part.width).sum()
}

fn spread_in(spread: &[(usize, f32)], range: &Range<usize>) -> f32 {
    let from = spread.partition_point(|(at, _)| *at < range.start);
    let to = spread.partition_point(|(at, _)| *at < range.end);
    let spread = spread.get(from..to).unwrap_or_default();
    spread.iter().map(|(_, more)| more).sum()
}

fn is_same(a: &[(usize, f32)], b: &[(usize, f32)]) -> bool {
    let same = |(a, b): (&(usize, f32), &(usize, f32))| a.0 == b.0 && (a.1 - b.1).abs() < 0.01;
    a.len() == b.len() && a.iter().zip(b).all(same)
}

impl LayoutPassState<'_> {
    /// Works out how wide the bases and annotations of `text`, the inline root `root`, are, and gives them
    /// the room they need
    pub(super) fn settle_rubies(
        &mut self,
        root: NodeId,
        text: &mut TextLayout,
        inputs: LayoutInput,
    ) {
        if text.rubies.is_empty() {
            return;
        }
        self.disturbances += 1;
        text.rubies.tries = 0;
        self.measure_annotations(text, inputs);
        let scale = self.viewport.scale();
        for round in 0..ROUNDS {
            let mut parts = self.parts_of(text);
            let mut spread = Vec::new();
            let mut changed = false;
            let TextLayout {
                rubies,
                text: written,
                ..
            } = &mut *text;
            for pair in &mut rubies.pairs {
                let own = pair.width;
                let base =
                    width_in(&parts, &pair.base) - spread_in(&rubies.spread, &pair.base) * scale;
                let align = (self.nodes[pair.annotation].parent)
                    .and_then(|ruby| self.nodes.get(ruby)?.style())
                    .map_or(RubyAlign::SpaceAround, |style| *style.groups.ruby_align());
                let whole = own > base - 0.01;
                changed |= whole != pair.whole;
                pair.whole = whole;
                pair.rooms = [0.0; 2];
                pair.barred = [false; 2];
                if own > base {
                    let written = written.get(pair.base.clone()).unwrap_or_default();
                    let places = places(written, pair.base.start);
                    let (gap, rooms) = shares(align, places.len(), own - base);
                    if gap > 0.0 {
                        spread.extend(places.into_iter().map(|at| (at, gap / scale)));
                    }
                    pair.rooms = rooms;
                }
                // (those of a base in the base of another are in that)
                for side in [0, 1] {
                    let at = match side {
                        0 => pair.base.start - OBJECT.len_utf8(),
                        _ => pair.base.end + OBJECT.len_utf8(),
                    };
                    let part = parts.partition_point(|part| part.at < at);
                    if let Some(part) = parts.get_mut(part) {
                        part.width = pair.rooms[side];
                    }
                }
            }
            spread.sort_by_key(|(at, _)| *at);
            changed |= !is_same(&spread, &rubies.spread);
            rubies.spread = spread;
            if !changed || round + 1 == ROUNDS {
                self.find_overhangs(text, &parts);
                break;
            }
            self.shape_again(root, text);
        }
        set_rooms(text, false);
    }

    /// Spreads the text of the annotation `root` in the `width` it has
    pub(super) fn spread_annotation(&mut self, root: NodeId, text: &mut TextLayout, width: f32) {
        let Some(align) = self.nodes[root].style().map(|s| *s.groups.ruby_align()) else {
            return;
        };
        let scale = self.viewport.scale();
        self.disturbances += 1;
        for _ in 0..ROUNDS {
            let parts = self.parts_of(text);
            let all = 0..text.text.len();
            let own = width_in(&parts, &all) - text.rubies.spread_by() * scale;
            let mut spread = Vec::new();
            if width - own > 0.01 {
                let places = places(&text.text, 0);
                let (gap, _) = shares(align, places.len(), width - own);
                if gap > 0.0 {
                    spread.extend(places.into_iter().map(|at| (at, gap / scale)));
                }
            }
            if is_same(&spread, &text.rubies.spread) {
                return;
            }
            text.rubies.spread = spread;
            self.shape_again(root, text);
        }
    }

    fn parts_of(&self, text: &mut TextLayout) -> Vec<Part> {
        text.layout.set_text_indent(0.0, Default::default());
        text.layout
            .set_alignment(Alignment::Start, AlignmentOptions::default());
        text.layout.break_all_lines(None);
        parts(text)
    }

    fn shape_again(&mut self, root: NodeId, text: &mut TextLayout) {
        let boxes: Vec<_> = text.layout.inline_boxes().cloned().collect();
        self.build_again(root, text);
        for (index, sized) in boxes.into_iter().enumerate() {
            text.layout.edit_inline_box(index, |item| {
                item.width = sized.width;
                item.height = sized.height;
                item.baseline = sized.baseline;
            });
        }
    }

    /// How wide the annotations are by themselves, and where their em boxes are
    fn measure_annotations(&mut self, text: &mut TextLayout, inputs: LayoutInput) {
        let scale = self.viewport.scale();
        let basis = inputs.parent_size.width;
        let turned_over = crate::node::LineSpace::is_upside_down(self.frame());
        for pair in &mut text.rubies.pairs {
            let id = pair.annotation;
            let style = self.child_layout_style(&self.nodes[id]);
            let side = |rect: taffy::Rect<f32>| [rect.top * scale, rect.bottom * scale];
            let margin = style.margin().resolve_or_zero(basis, resolve_calc_value);
            let border = style.border().resolve_or_zero(basis, resolve_calc_value);
            let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
            drop(style);
            pair.around = side(margin + border + padding);
            if turned_over {
                pair.around.swap(0, 1);
            }
            let is_box = [margin, border, padding]
                .map(side)
                .iter()
                .flatten()
                .any(|room| *room != 0.0);
            let output = self.compute_child_layout(
                taffy::NodeId::from(id.as_u64()),
                LayoutInput {
                    known_dimensions: Size::NONE,
                    available_space: Size {
                        width: AvailableSpace::MaxContent,
                        height: AvailableSpace::MaxContent,
                    },
                    sizing_mode: SizingMode::ContentSize,
                    run_mode: RunMode::ComputeSize,
                    ..inputs
                },
            );
            pair.width = (output.size.width + margin.left + margin.right) * scale;
            let node = &self.nodes[id];
            let fonts = self.font_ctx.clone();
            let mut fonts = (fonts.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
            let line = |fonts: &mut parley::FontContext, style: &ComputedStyle| {
                let line = crate::font_metrics::text_line(fonts, style, scale);
                (line.ascent * scale, line.descent * scale)
            };
            let whole = node.style().map(|style| {
                let (over, under) = line(&mut fonts, style);
                Extent([over, under])
            });
            let mut em = |style: &ComputedStyle| {
                let own = line(&mut fonts, style);
                let size = acss_to_parley::font_size(style) * scale;
                if super::stands_on_middles(style) {
                    return Extent::on_middle(own, size);
                }
                Extent::em(
                    own,
                    size,
                    crate::font_metrics::primary_em_over(&mut fonts, style),
                )
            };
            if let Some(style) = node.style() {
                pair.own = em(style);
            }
            let ruby = node.parent.and_then(|ruby| self.nodes.get(ruby));
            if let Some(style) = ruby.and_then(|ruby| ruby.style()) {
                pair.em = em(style);
                pair.under = is_under(style);
            }
            drop(fonts);
            // (its text may have another font, or another size)
            let lines = (node.element_data())
                .and_then(|element| element.inline_layout_data.as_deref())
                .and_then(em_of);
            pair.own = lines.unwrap_or(pair.own);
            // (one without a line takes no room)
            if output.size.height == 0.0 {
                pair.own = Extent::default();
            }
            // (what has something around it is around all of the font, in Chrome)
            if let Some(whole) = whole.filter(|_| is_box) {
                pair.own = whole;
            }
            // (its box tells where its middle is, not the baseline of its letters)
            if text.middles.stands() {
                let Extent([over, under]) = pair.own;
                pair.own = pair.own.up((under - over) / 2.0);
            }
        }
    }

    /// How much the annotations of `text` reach over what is next to them, in `parts`
    fn find_overhangs(&self, text: &mut TextLayout, parts: &[Part]) {
        let scale = self.viewport.scale();
        let TextLayout {
            layout,
            rubies,
            text: written,
            ..
        } = text;
        let edges: Vec<usize> = (layout.inline_boxes())
            .filter(|ibox| {
                InlineEdge::of(ibox.id).is_some() && InlineEdge::marker_of(ibox.id).is_none()
            })
            .map(|ibox| ibox.index)
            .collect();
        for pair in &mut rubies.pairs {
            pair.over = [0.0; 2];
            let node = &self.nodes[pair.annotation];
            let ruby = node.parent.and_then(|ruby| self.nodes.get(ruby)?.style());
            let Some((style, ruby)) = node.style().zip(ruby) else {
                continue;
            };
            let spaces = *ruby.groups.ruby_overhang() == RubyOverhang::Spaces;
            let most = match spaces {
                true => f32::INFINITY,
                false => acss_to_parley::font_size(style) * scale / 2.0,
            };
            let size = acss_to_parley::font_size(ruby) * scale + 0.01;
            let beside = |side: usize, parts: &mut dyn Iterator<Item = &Part>| {
                let mut width = 0.0;
                let mut text = None;
                for part in parts {
                    let next = written[part.at..].chars().next();
                    match part.size {
                        None if edges.binary_search(&part.at).is_ok() => {}
                        // (the text of one element)
                        Some(of) if of <= size && next != Some('\n') => {
                            if *text.get_or_insert(part.of) != part.of {
                                break;
                            }
                            if spaces && !next.is_some_and(is_space) {
                                width += blank(next, side, part.width, of);
                                break;
                            }
                            width += part.width;
                        }
                        _ => break,
                    }
                    if width >= most * 2.0 {
                        break;
                    }
                }
                match spaces {
                    true => width,
                    false => (width / 2.0).min(most),
                }
            };
            let start = parts.partition_point(|part| part.at + OBJECT.len_utf8() < pair.base.start);
            let end = parts.partition_point(|part| part.at <= pair.base.end + OBJECT.len_utf8());
            let sides = [
                beside(0, &mut parts[..start].iter().rev()),
                beside(1, &mut parts[end.min(parts.len())..].iter()),
            ];
            pair.over = [0, 1].map(|side| sides[side].min(pair.rooms[side]));
        }
    }
}

/// How far `text` reaches over and under the baseline of its line
fn em_of(text: &TextLayout) -> Option<Extent> {
    let line = text.layout.lines().next()?;
    let baseline = line.metrics().baseline;
    (line.items())
        .filter_map(|item| match item {
            PositionedLayoutItem::GlyphRun(run) => {
                let size = run.run().font_size();
                let em = match text.middles.stands() {
                    true => Extent::on_middle(text.font_height(&run), size),
                    false => Extent::em(text.font_height(&run), size, em_over(run.run())),
                };
                Some(em.up(baseline - run.baseline()))
            }
            PositionedLayoutItem::InlineBox(_) => None,
        })
        .reduce(Extent::union)
}

/// Whether annotations in a ruby with this style are under their bases
fn is_under(style: &ComputedStyle) -> bool {
    matches!(
        style.groups.ruby_position(),
        RubyPosition::Under | RubyPosition::Alternate(true)
    )
}

/// Where an annotation is, in layout units
#[derive(Clone, Copy, Debug)]
pub struct Annotation {
    pub(super) node: NodeId,
    /// The baseline of its line, and how high it is with what is around it
    of_line: f32,
    height: f32,
    pub(super) line: usize,
    /// The left end of its margin box, and how wide that is
    pub(super) x: f32,
    pub(super) width: f32,
    /// Its baseline, and the lower end of its margin box if it has none
    pub(super) baseline: f32,
    pub(super) bottom: f32,
    pub(super) under: bool,
    /// How far it reaches over the top of its line, or under the bottom of it
    pub(super) beyond: f32,
}

impl Annotation {
    /// What its box is laid out with
    pub(super) fn inputs(
        &self,
        inputs: LayoutInput,
        margin: taffy::Rect<f32>,
        scale: f32,
    ) -> LayoutInput {
        let width = (self.width / scale - margin.left - margin.right).max(0.0);
        LayoutInput {
            known_dimensions: Size {
                width: Some(width),
                height: None,
            },
            available_space: Size {
                width: AvailableSpace::Definite(width),
                height: AvailableSpace::MaxContent,
            },
            sizing_mode: SizingMode::ContentSize,
            ..inputs
        }
    }

    /// Where the top of its margin box is in the lines, `output` being what its box came out as, whose top is
    /// at the bottom in lines that are `turned_over`
    pub(super) fn top(
        &self,
        output: &taffy::LayoutOutput,
        margin: taffy::Rect<f32>,
        (scale, turned_over): (f32, bool),
    ) -> f32 {
        let first = output.baselines.first.or(output.baselines.last);
        match first {
            Some(baseline) if turned_over => {
                self.baseline - (margin.bottom + output.size.height - baseline) * scale
            }
            Some(baseline) => self.baseline - (margin.top + baseline) * scale,
            None if self.under => self.bottom,
            None => self.bottom - (margin.top + output.size.height + margin.bottom) * scale,
        }
    }
}

/// Where the annotations of `text` are over its lines
pub(super) fn place(text: &mut TextLayout) {
    text.rubies.placed = match text.rubies.is_empty() {
        true => Vec::new(),
        false => annotations(text),
    };
    text.rubies.places = places_of(text.rubies.placed.iter().map(|placed| placed.node));
}

/// The bytes of a line, and what is on it: from where to where, and how high
type LineItems = (Range<usize>, Vec<(Range<f32>, Extent)>);

/// The annotations on one side of a line that are equally far from it: they have one baseline, as in
/// Chrome. How far that is follows from the highest of their bases, and of the annotations that are
/// nearer
#[derive(Clone, Copy, Default)]
struct Row {
    /// Where the row starts, from the baseline of the line
    near: f32,
    /// How far its annotations reach from their baseline to the line, and away from it
    inner: f32,
    outer: f32,
}

impl Row {
    fn add(&mut self, pair: &Pair, base: Extent) {
        let (side, other) = if pair.under { (1, 0) } else { (0, 1) };
        let Extent(own) = pair.own;
        self.near = self.near.max(base.0[side]);
        self.inner = self.inner.max(own[other] + pair.around[other]);
        self.outer = self.outer.max(own[side] + pair.around[side]);
    }

    fn far(&self) -> f32 {
        self.near + self.inner + self.outer
    }
}

fn annotations(text: &TextLayout) -> Vec<Annotation> {
    let pairs = &text.rubies.pairs;
    let mut found: Vec<Annotation> = Vec::with_capacity(pairs.len());
    let mut fonts: HashMap<(u64, u32), f32> = HashMap::default();
    let mut lines: Vec<LineItems> = Vec::new();
    let mut rooms: HashMap<u64, (usize, Range<f32>)> = HashMap::default();
    for (index, line) in text.layout.lines().enumerate() {
        let baseline = line.metrics().baseline;
        let mut items = Vec::new();
        for item in line.items() {
            match &item {
                PositionedLayoutItem::GlyphRun(run) => {
                    let (font, size) = (run.run().font(), run.run().font_size());
                    let x = run.offset()..run.offset() + run.advance();
                    let em = match text.middles.stands() {
                        true => Extent::on_middle(text.font_height(run), size),
                        false => {
                            let part = *(fonts.entry((font.data.id(), font.index)))
                                .or_insert_with(|| em_over(run.run()));
                            Extent::em(text.font_height(run), size, part)
                        }
                    };
                    items.push((x, em.up(baseline - run.baseline())));
                }
                PositionedLayoutItem::InlineBox(ibox) => {
                    let x = ibox.x..ibox.x + ibox.width;
                    if InlineEdge::ruby_of(ibox.id).is_some() {
                        rooms.insert(ibox.id, (index, x));
                    } else if InlineEdge::of(ibox.id).is_none() && !text.rubies.has(ibox.id) {
                        let (over, under) = (baseline - ibox.y, ibox.y + ibox.height - baseline);
                        items.push((x, Extent([over, under])));
                    }
                }
            }
        }
        lines.push((line.text_range(), items));
    }
    let all: Vec<_> = text.layout.lines().collect();
    let mut rows: BTreeMap<(usize, bool, usize), Row> = BTreeMap::new();
    let mut of_rows: Vec<((usize, bool, usize), Extent)> = Vec::with_capacity(pairs.len());
    // those whose base the next one may be in: where that starts, and which row they are in
    let mut inner: Vec<(usize, (usize, bool, usize))> = Vec::new();
    for pair in pairs {
        let id = |end| InlineEdge::ruby_id(pair.annotation, end);
        let Some((line, start)) = rooms.get(&id(false)).cloned() else {
            continue;
        };
        let metrics = all[line].metrics();
        let end = (rooms.get(&id(true))).filter(|(of, _)| *of == line);
        let (left, right) = match end {
            Some((_, end)) => (start.start.min(end.start), start.end.max(end.end)),
            // (it goes on with the next line)
            None => (start.start, metrics.inline_max_coord.max(start.end)),
        };
        let rtl = end.is_some_and(|(_, end)| end.start < start.start);
        let inside = lines[line].1.iter().filter(|(x, _)| {
            let middle = (x.start + x.end) / 2.0;
            left <= middle && middle <= right
        });
        let base = inside
            .map(|(_, extent)| *extent)
            .reduce(Extent::union)
            .unwrap_or(pair.em);
        let over_text = |side: usize| match pair.barred[side] {
            true => 0.0,
            false => pair.over[side],
        };
        let mut row = (line, pair.under, 0);
        while let Some((_, of)) = inner.pop_if(|(start, _)| *start >= pair.base.start) {
            if (of.0, of.1) == (row.0, row.1) {
                row.2 = row.2.max(of.2 + 1);
            }
        }
        inner.push((pair.base.start, row));
        rows.entry(row).or_default().add(pair, base);
        of_rows.push((row, base));
        found.push(Annotation {
            node: pair.annotation,
            of_line: metrics.baseline,
            height: 0.0,
            line,
            x: left - over_text(usize::from(rtl)),
            width: (right - left + over_text(0) + over_text(1)).max(pair.width),
            baseline: 0.0,
            bottom: 0.0,
            under: pair.under,
            beyond: 0.0,
        });
    }
    let mut last: Option<((usize, bool, usize), f32)> = None;
    for (row, of) in &mut rows {
        if let Some((_, far)) = last.filter(|(last, _)| (last.0, last.1) == (row.0, row.1)) {
            of.near = of.near.max(far);
        }
        last = Some((*row, of.far()));
    }
    for (annotation, (row, base)) in found.iter_mut().zip(of_rows) {
        let of = &rows[&row];
        let metrics = all[annotation.line].metrics();
        let far = of.far();
        let (side, away, line_side) = match annotation.under {
            true => (1, 1.0, metrics.block_max_coord - metrics.baseline),
            false => (0, -1.0, metrics.baseline - metrics.block_min_coord),
        };
        annotation.height = far - base.0[side];
        annotation.baseline = metrics.baseline + away * (of.near + of.inner);
        annotation.bottom = metrics.baseline + away * of.near;
        annotation.beyond = far - line_side;
    }
    found
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, QualName, ns, test_html};

    /// A character is 12px wide, one of an annotation 6px
    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/40px monospace }} div {{ width: 240px }}</style>{html}"
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The boxes of the elements in `doc` with an id, one after the other
    fn boxes_of(doc: &BaseDocument) -> Vec<String> {
        let mut found = Vec::new();
        for id in ["p", "a", "r", "s", "b"] {
            let Some(node) = doc.get_element_by_id(id) else {
                continue;
            };
            let rects = doc.node_client_rects(node);
            let rects = rects.iter().map(|rect| {
                format!(
                    "{:.0} {:.0} {:.0} {:.0}",
                    rect.x, rect.y, rect.width, rect.height
                )
            });
            found.push(format!("{id} {}", rects.collect::<Vec<_>>().join(", ")));
        }
        found
    }

    fn boxes(html: &str) -> Vec<String> {
        boxes_of(&load(html))
    }

    #[test]
    fn an_annotation_is_over_the_middle_of_its_base() {
        let html = "<div id=p><ruby><i id=a>abcd</i><rt id=r>ab</rt></ruby></div>";
        assert_eq!(boxes(html), ["p 0 0 240 40", "a 0 8 48 23", "r 0 0 48 11"]);
    }

    #[test]
    fn a_base_is_in_the_middle_under_a_wider_annotation() {
        let html = "<div id=p><ruby><i id=a>ab</i><rt id=r>abcdefgh</rt></ruby></div>";
        assert_eq!(boxes(html), ["p 0 0 240 40", "a 12 8 24 23", "r 0 0 48 11"]);
    }

    #[test]
    fn an_annotation_is_over_some_of_the_text_next_to_it() {
        let of = |css: &str, before: &str| {
            boxes(&format!(
                "<div>{before}<ruby style='{css}'><i id=a>ab</i><rt id=r>abcdefgh</rt></ruby><i id=s>cd</i></div>"
            ))
        };
        // half of its size
        assert_eq!(
            of("", "ef"),
            ["a 31 8 24 23", "r 19 0 48 11", "s 62 8 24 23"]
        );
        // but no larger text, no box and nothing beyond the start of the line
        assert_eq!(of("", ""), ["a 12 8 24 23", "r 0 0 48 11", "s 43 8 24 23"]);
        assert_eq!(
            of("", "<b style='font-size: 21px'>ef</b>"),
            ["a 37 9 24 23", "r 25 1 48 11", "s 68 9 24 23"]
        );
        assert_eq!(
            of("", "<b style='display: inline-block'>ef</b>"),
            ["a 36 8 24 23", "r 24 0 48 11", "s 67 8 24 23"]
        );
        assert_eq!(
            of("ruby-overhang: spaces", "ef"),
            ["a 36 8 24 23", "r 24 0 48 11", "s 72 8 24 23"]
        );
        assert_eq!(
            of("ruby-overhang: spaces", "ef "),
            ["a 36 8 24 23", "r 24 0 48 11", "s 72 8 24 23"]
        );
    }

    #[test]
    fn an_annotation_is_over_the_white_space_and_the_blank_of_a_bracket_next_to_it() {
        let of = |before: &str| {
            boxes(&format!(
                "<div>ef{before}<ruby style='ruby-overhang: spaces'><i id=a>ab</i><rt id=r>abcdefgh</rt></ruby></div>"
            ))
        };
        assert_eq!(
            of("\u{a0}"),
            ["a 36 8 24 23", "r 24 0 48 11"],
            "a no-break space"
        );
        assert_eq!(
            of("\u{3000}"),
            ["a 44 8 24 23", "r 32 0 48 11"],
            "an ideographic space"
        );
        // one that is not as wide as it is high has no blank half
        assert_eq!(of("\u{300d}"), ["a 48 8 24 23", "r 36 0 48 11"]);
        let blanks = |c: char| [0, 1].map(|side| super::blank(Some(c), side, 20.0, 20.0));
        assert_eq!(
            "」（・。".chars().map(blanks).collect::<Vec<_>>(),
            [[10.0, 0.0], [0.0, 10.0], [5.0, 5.0], [0.0, 0.0]]
        );
    }

    #[test]
    fn an_annotation_at_the_end_of_a_line_is_not_beyond_it() {
        let html = "<div id=p style='width: 100px'>abcd <ruby><i id=a>ab</i><rt id=r>abcdefgh</rt></ruby> \
                    <i id=s>cd</i></div>";
        assert_eq!(
            boxes(html),
            [
                "p 0 0 100 80",
                "a 12 48 24 23",
                "r 0 40 48 11",
                "s 55 48 24 23"
            ]
        );
    }

    #[test]
    fn an_annotation_goes_under_its_base_when_asked() {
        let html = "<div id=p><ruby style='ruby-position: under'><i id=a>abcd</i><rt id=r>ab</rt></ruby></div>";
        assert_eq!(boxes(html), ["p 0 0 240 41", "a 0 8 48 23", "r 0 30 48 11"]);
    }

    #[test]
    fn a_ruby_in_a_base_is_between_it_and_its_annotation() {
        let html = "<div id=p><ruby><ruby><i id=a>ab</i><rt id=r>cd</rt></ruby><rt id=s>abcdef</rt></ruby></div>";
        assert_eq!(
            boxes(html),
            [
                "p 0 0 240 49",
                "a 6 17 24 23",
                "r 6 9 24 11",
                "s 0 -1 36 11"
            ]
        );
    }

    #[test]
    fn the_annotations_of_a_line_have_one_baseline() {
        let small = "<ruby>aa<rt id=r style='font-size: 6px'>b</rt></ruby>";
        let big = "<ruby>aa<rt id=s style='font-size: 18px'>b</rt></ruby>";
        assert_eq!(
            boxes(&format!("<div>{small}{big}</div>")),
            ["r 0 9 24 7", "s 24 -2 24 21"]
        );
        assert_eq!(
            boxes(&format!("<div>{small}<br>{big}</div>")),
            ["r 0 4 24 7", "s 0 30 24 21"]
        );
        // over the highest base
        let higher = "<ruby><b style='font: 30px monospace'>a</b><rt id=s>b</rt></ruby>";
        let plain = "<ruby>aa<rt id=r>b</rt></ruby>";
        assert_eq!(
            boxes(&format!("<div>{higher}{plain}</div>")),
            ["r 18 -1 24 11", "s 0 -1 18 11"]
        );
        // and those further away over all of the nearer ones
        let outer = |id: &str, inner: &str| format!("<ruby>{inner}<rt id={id}>c</rt></ruby>");
        let (one, other) = (outer("a", big), outer("b", plain));
        assert_eq!(
            boxes(&format!("<div>{one}{other}</div>")),
            [
                "a 0 -1 24 11",
                "r 24 16 24 11",
                "s 0 8 24 21",
                "b 24 -1 24 11"
            ]
        );
    }

    #[test]
    fn lines_make_room_for_annotations() {
        let html = "<div id=p style='line-height: 20px'>ab<br><ruby><i id=a>ab</i><rt id=r>cd</rt></ruby></div>";
        assert_eq!(
            boxes(html),
            ["p 0 0 240 49", "a 0 27 24 23", "r 0 19 24 11"]
        );
        // (where there is some already, they need no more)
        let html = "<div id=p>ab<br><ruby><i id=a>ab</i><rt id=r>cd</rt></ruby></div>";
        assert_eq!(
            boxes(html),
            ["p 0 0 240 80", "a 0 48 24 23", "r 0 40 24 11"]
        );
        // (an empty one needs none, whatever its font)
        for of in ["", " ", "<b></b>"] {
            let html = format!(
                "<div id=p style='line-height: 20px'>ab<br><ruby>ab<rt style='font-size: 50px'>{of}</rt></ruby></div>"
            );
            assert_eq!(boxes(&html), ["p 0 0 240 40"], "{of:?}");
        }
    }

    #[test]
    fn a_short_base_is_kept_on_one_line_and_a_long_one_is_not() {
        let of = |base: &str, annotation: &str| {
            boxes(&format!(
                "<div id=p style='width: 72px'>abc <ruby><i id=a>{base}</i><rt id=r>{annotation}</rt></ruby></div>"
            ))
        };
        assert_eq!(
            of("a b", "c"),
            ["p 0 0 72 80", "a 0 48 36 23", "r 0 40 36 11"]
        );
        assert_eq!(
            of("a bcde", "c"),
            ["p 0 0 72 80", "a 48 8 12 23, 0 48 48 23", "r 48 0 24 11"]
        );
        assert_eq!(
            of("a bcde", "abcdefabcdef"),
            ["p 0 0 72 80", "a 0 48 72 23", "r 0 40 72 11"]
        );
    }

    #[test]
    fn a_line_break_in_a_base_is_a_space() {
        let html = "<div id=p><ruby><i id=a>a<br>b</i><rt id=r>c<br>d</rt></ruby></div>";
        assert_eq!(boxes(html), ["p 0 0 240 40", "a 0 8 36 23", "r 0 0 36 11"]);
    }

    #[test]
    fn an_annotation_without_a_box_in_the_lines_is_none() {
        for (annotation, outer) in [
            ("<input type=hidden style='display: ruby-text'>", ""),
            (
                "<input type=hidden style='display: ruby-text'>",
                "<rt id=r>ab</rt>",
            ),
            ("<rt style='position: absolute'>ab</rt>", ""),
            ("<rt style='float: left'>ab</rt>", ""),
            ("<rt style='display: none'>ab</rt>", ""),
            ("<rt style='display: contents'>ab</rt>", ""),
        ] {
            for base in ["", "<i id=a>ab</i>"] {
                let doc = load(&format!(
                    "<div id=p>x<ruby>{base}{annotation}{outer}</ruby>y</div>"
                ));
                let found = boxes_of(&doc);
                assert!(found[0].starts_with("p 0 0 240"), "{annotation} {found:?}");
            }
        }
    }

    #[test]
    fn what_is_around_an_annotation_counts() {
        let html = "<div id=p><ruby><i id=a>ab</i><rt id=r style='padding: 2px 6px; margin: 3px'>abcd</rt></ruby></div>";
        assert_eq!(boxes(html), ["p 0 0 240 50", "a 9 18 24 23", "r 3 3 36 15"]);
    }

    #[test]
    fn an_annotation_that_changes_moves_its_base() {
        let mut doc =
            load("<div id=p><ruby><i id=a>ab</i><rt id=r>ab</rt></ruby><i id=s>cd</i></div>");
        assert_eq!(
            boxes_of(&doc),
            ["p 0 0 240 40", "a 0 8 24 23", "r 0 0 24 11", "s 24 8 24 23"]
        );
        let annotation = doc.get_element_by_id("r").unwrap();
        let name = QualName::new(None, ns!(), "style".into());
        (doc.mutate()).set_attribute(annotation, name.clone(), "font-size: 20px; padding: 0 12px");
        doc.resolve(0.0);
        assert_eq!(
            boxes_of(&doc),
            [
                "p 0 0 240 49",
                "a 12 17 24 23",
                "r 0 -3 48 23",
                "s 38 17 24 23"
            ]
        );
        (doc.mutate()).set_attribute(annotation, name, "display: none");
        doc.resolve(0.0);
        let mut left = boxes_of(&doc);
        left.retain(|found| !found.starts_with('r'));
        assert_eq!(left, ["p 0 0 240 40", "a 0 8 24 23", "s 24 8 24 23"]);
    }

    #[test]
    fn a_ruby_from_right_to_left_has_its_annotation_over_it_too() {
        let html =
            "<div id=p dir=rtl>ab <ruby><i id=a>ab</i><rt id=r>abcdefgh</rt></ruby> cd</div>";
        assert_eq!(
            boxes(html),
            ["p 0 0 240 40", "a 173 8 24 23", "r 161 0 48 11"]
        );
    }
}
