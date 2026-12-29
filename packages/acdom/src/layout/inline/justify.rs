//! acrender: how lines of justified text are stretched (css-text-4 §6.4, `text-justify`). Parley only
//! stretches spaces; between ideographs, or all characters, the room is letter spacing.
//!
//! Which characters it goes to depends on where the lines end, so once these are known the text is built
//! again with that spacing, and its lines are ended after as many characters. The spaces are left to
//! Parley, with their share of the room.
use std::borrow::Cow;
use std::ops::Range;

use acss::values::TextJustify;
use icu_segmenter::GraphemeClusterSegmenter;
use parley::layout::{Alignment, BreakReason};
use parley::{FontFeatures, StyleProperty, TreeBuilder};

use super::autospace::Gap;
use super::breaks::is_wide;
use super::hyphens::joins;
use crate::layout::LayoutPassState;
use crate::node::{InlineEdge, TextBrush, TextLayout};
use crate::traits::node_id::NodeId;

const OBJECT: char = '\u{FFFC}';
/// Room (layout units) that is not worth building the text again for
const LEAST: f32 = 0.05;

/// The stretches of the text (bytes), in order, that have more room after each character, and how much
/// (CSS pixels)
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Widened(Vec<(Range<usize>, f32)>);

/// How text is added where something is behind a glyph of it
pub(super) struct Behind<'a, F> {
    /// The bytes that glyph is of, in order
    pub gaps: &'a [Gap],
    /// The font features of the text, with ligatures: letters that are apart otherwise have none
    pub features: &'a [parley::FontFeature],
    /// Adds what comes after the gap
    pub mark: F,
}

impl Widened {
    pub(super) fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    pub(super) fn add(&mut self, range: Range<usize>, more: f32) {
        match self.0.last_mut() {
            Some((last, room)) if last.end == range.start && *room == more => last.end = range.end,
            _ => self.0.push((range, more)),
        }
    }

    /// With `gaps` as well, but those at the bytes of `closed`
    pub(super) fn with(&self, gaps: &[Gap], closed: &[usize]) -> Self {
        let is_open = |gap: &&Gap| closed.binary_search(&gap.range.start).is_err();
        let mut gaps = gaps.iter().filter(is_open).peekable();
        let mut all = Self::default();
        for (range, more) in &self.0 {
            let mut start = range.start;
            while start < range.end {
                match gaps.peek().map(|gap| (gap.range.clone(), gap.room)) {
                    Some((gap, room)) if gap.start <= start => {
                        gaps.next();
                        let is_in = gap.end > start;
                        all.0
                            .push((gap.clone(), room + if is_in { *more } else { 0.0 }));
                        start = start.max(gap.end);
                    }
                    Some((gap, _)) if gap.start < range.end => {
                        all.0.push((start..gap.start, *more));
                        start = gap.start;
                    }
                    _ => {
                        all.0.push((start..range.end, *more));
                        break;
                    }
                }
            }
        }
        all.0.extend(gaps.map(|gap| (gap.range.clone(), gap.room)));
        all
    }

    /// With `others`, which may be on the same stretches
    pub(super) fn and(self, others: &Self) -> Self {
        if self.is_empty() || others.is_empty() {
            return if self.is_empty() {
                others.clone()
            } else {
                self
            };
        }
        let on = |all: &Self, at: usize| {
            let nth = all.0.partition_point(|(range, _)| range.end <= at);
            all.0
                .get(nth)
                .filter(|(range, _)| range.start <= at)
                .map(|(_, more)| *more)
        };
        let ranges = self.0.iter().chain(&others.0);
        let mut edges: Vec<usize> = ranges
            .flat_map(|(range, _)| [range.start, range.end])
            .collect();
        edges.sort_unstable();
        edges.dedup();
        let mut all = Self::default();
        for edge in edges.windows(2) {
            let (one, other) = (on(&self, edge[0]), on(others, edge[0]));
            if one.is_some() || other.is_some() {
                let more = one.unwrap_or_default() + other.unwrap_or_default();
                all.0.push((edge[0]..edge[1], more));
            }
        }
        all
    }

    /// Adds `text`, whose letters are `spacing` apart, with `push`
    pub(super) fn push(
        &self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        spacing: f32,
        behind: &mut Behind<'_, impl FnMut(&mut TreeBuilder<TextBrush>)>,
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        if self.is_empty() && behind.gaps.is_empty() {
            push(builder, text);
            return;
        }
        let is_space = |c: char| c.is_ascii_whitespace();
        let mut rest = text;
        while !rest.is_empty() {
            // (what is left of these depends on what is around them)
            let word = rest.trim_start_matches(is_space);
            let (spaces, _) = rest.split_at(rest.len() - word.len());
            if !spaces.is_empty() {
                push(builder, spaces);
            }
            let (mut word, after) = word.split_at(word.find(is_space).unwrap_or(word.len()));
            rest = after;
            let mut at = super::build::len_with_space(builder);
            let mut nth = self.0.partition_point(|(range, _)| range.end <= at);
            while !word.is_empty() {
                let next = self.0.get(nth);
                let (more, end) = match next {
                    Some((range, more)) if range.start <= at => (Some(more), range.end),
                    Some((range, _)) => (None, range.start),
                    None => (None, usize::MAX),
                };
                let gap = behind.gaps.partition_point(|gap| gap.range.end <= at);
                let gap = behind.gaps.get(gap).map(|gap| &gap.range);
                let end = gap.map_or(end, |gap| end.min(gap.end));
                let len = (end - at).min(word.len());
                // (the text is another one while it is built without the marks of `unicode-bidi`)
                let len = (len..=word.len()).find(|len| word.is_char_boundary(*len));
                let (now, later) = word.split_at(len.unwrap_or(word.len()));
                if let Some(more) = more {
                    let spaced = [
                        StyleProperty::LetterSpacing(spacing + more),
                        StyleProperty::FontFeatures(FontFeatures::List(Cow::Borrowed(
                            behind.features,
                        ))),
                    ];
                    let is_joined = spacing == 0.0 && gap.is_some_and(|gap| gap.start <= at);
                    let spaced = match is_joined {
                        true => &spaced[..],
                        false => &spaced[..1],
                    };
                    super::build::push_part(builder, spaced);
                }
                push(builder, now);
                if more.is_some() {
                    builder.pop_style_span();
                }
                at += now.len();
                if gap.is_some_and(|gap| gap.end == at) {
                    (behind.mark)(builder);
                }
                nth += usize::from(next.is_some_and(|(range, _)| range.end <= at));
                word = later;
            }
        }
    }
}

/// How the lines of an inline root are aligned
#[derive(Clone, Copy, Debug)]
pub(super) struct Justified {
    pub(super) how: TextJustify,
    /// Lines that go on in the next one, and others
    pub(super) lines: (Alignment, Option<Alignment>),
}

impl Justified {
    /// Whether the lines that end for `reason` are stretched other than at spaces
    fn applies(&self, reason: BreakReason) -> bool {
        let is_soft = matches!(reason, BreakReason::Regular | BreakReason::Emergency);
        let alignment = if is_soft {
            Some(self.lines.0)
        } else {
            self.lines.1
        };
        alignment == Some(Alignment::Justify)
            && matches!(self.how, TextJustify::Auto | TextJustify::InterCharacter)
    }
}

/// What there is on a line that room may be beside
#[derive(Clone, Debug)]
enum Item {
    /// These bytes of the text
    Text(Range<usize>),
    Space,
    /// The inline box with this index
    Box(usize),
}

/// The room in the lines of `text`: that after characters, and that after boxes (index, layout units)
fn rooms(text: &TextLayout, justified: Justified, scale: f32) -> (Widened, Vec<(usize, f32)>) {
    let mut widened = Widened::default();
    let mut boxes = Vec::new();
    // (these are above the text)
    let annotations = text.rubies.annotations();
    let mut next_box = (text.layout.inline_boxes().enumerate())
        .map(|(nth, ibox)| {
            let is_nothing =
                InlineEdge::of(ibox.id).is_some() || annotations.binary_search(&nth).is_ok();
            (nth, (ibox.index, is_nothing))
        })
        .peekable();
    let segmenter = GraphemeClusterSegmenter::new();
    let last_line = text.layout.len().saturating_sub(1);
    let mut items: Vec<(Item, bool)> = Vec::new();
    for (nth, line) in text.layout.lines().enumerate() {
        let metrics = *line.metrics();
        let width = metrics.inline_max_coord - metrics.inline_min_coord;
        let free = width - metrics.indent - metrics.advance + metrics.hanging_advance;
        let range = line.text_range();
        if free < LEAST || !justified.applies(line.break_reason()) {
            continue;
        }
        while next_box.next_if(|(_, (at, _))| *at < range.start).is_some() {}
        items.clear();
        let content = text.text[range.clone()].trim_end_matches('\n');
        let content = match metrics.hanging_advance > 0.0 {
            true => content.trim_end_matches(|c: char| c.is_whitespace() && c != '\u{A0}'),
            false => content,
        };
        let all = justified.how == TextJustify::InterCharacter;
        let ends = segmenter.segment_str(content).skip(1);
        let mut start = 0;
        for end in ends {
            let part = start..end;
            start = end;
            let place = range.start + part.start;
            let Some(first) = content[part.clone()].chars().next() else {
                continue;
            };
            let ibox = next_box.next_if(|(_, (at, _))| first == OBJECT && *at == place);
            let (item, both) = match (first, ibox) {
                (_, Some((_, (_, true)))) => continue,
                (_, Some((index, _))) => (Item::Box(index), all),
                (' ' | '\u{A0}', _) => (Item::Space, true),
                _ if text.bidi_controls.binary_search(&place).is_ok() || is_nothing(first) => {
                    continue;
                }
                _ => {
                    let both = is_ideographic(first) || all && !joins(first);
                    (Item::Text(place..range.start + part.end), both)
                }
            };
            let after = both || matches!(item, Item::Space);
            if both
                && !matches!(item, Item::Space)
                && let Some((_, room)) = items.last_mut()
            {
                *room = true;
            }
            items.push((item, after));
        }
        if let Some((_, room)) = items.last_mut() {
            *room = false;
        }
        let count = items.iter().filter(|(_, room)| *room).count();
        let is_ours = |item: &Item| !matches!(item, Item::Space);
        if !(items.iter()).any(|(item, room)| *room && is_ours(item)) {
            continue;
        }
        // (a line that ends the text with a break is broken where there is no more room)
        let ends_text = nth + 1 == last_line && line.break_reason() == BreakReason::Explicit;
        let free = if ends_text { free - LEAST / 2.0 } else { free };
        let room = free / count as f32;
        for (item, _) in items.drain(..).filter(|(_, room)| *room) {
            match item {
                Item::Text(range) => widened.add(range, room / scale),
                Item::Box(index) => boxes.push((index, room)),
                Item::Space => {}
            }
        }
    }
    (widened, boxes)
}

/// How many characters each line of `text` keeps; none for the one that ends it with a break, after which
/// there is another
fn ends(text: &TextLayout) -> Vec<(usize, u32)> {
    (text.layout.lines().enumerate())
        .filter(|(_, line)| {
            line.break_reason() != BreakReason::Explicit || line.text_range().end < text.text.len()
        })
        .map(|(index, line)| {
            let chars = text.text[line.text_range()].chars().count();
            (index, u32::try_from(chars).unwrap_or(u32::MAX))
        })
        .collect()
}

impl LayoutPassState<'_> {
    /// Once the lines of `text` are where they are: stretches those that are justified other than at spaces
    /// only. Where the lines are when the text was built again, whose lines are still to be broken
    pub(super) fn stretch_lines(
        &mut self,
        node_id: NodeId,
        text: &mut TextLayout,
        justified: Justified,
    ) -> Option<Vec<(f32, f32, f32)>> {
        let scale = self.viewport.scale();
        let (widened, wider) = rooms(text, justified, scale);
        if widened.is_empty() && wider.is_empty() {
            return None;
        }
        let lines = super::layout::lines_of(text);
        let forced = ends(text);
        let mut boxes: Vec<_> = text.layout.inline_boxes().cloned().collect();
        for (index, room) in wider {
            boxes[index].width += room;
        }
        self.disturbances += 1;
        self.fit(node_id, text, |text| text.spacing.widened = widened);
        for (index, sized) in boxes.into_iter().enumerate() {
            text.layout.edit_inline_box(index, |item| {
                item.width = sized.width;
                item.height = sized.height;
                item.baseline = sized.baseline;
            });
        }
        text.forced_lines = forced;
        Some(lines)
    }
}

/// Whether nothing is seen of `c`, which has no room beside it
fn is_nothing(c: char) -> bool {
    matches!(c, '\u{AD}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{206F}'
        | '\u{FEFF}' | '\t' | '\n')
}

/// Whether text is stretched on both sides of `c`: East Asian characters but those of Hangul, which is
/// written with spaces, and symbols that are as wide in East Asian fonts. The same ones as in Chrome
fn is_ideographic(c: char) -> bool {
    match u32::from(c) {
        0..0x2C7 => false,
        // Hangul, Yi, and some that Chrome leaves out
        0x1100..=0x11FF
        | 0x3131..=0x318E
        | 0xA000..=0xA4CF
        | 0xA960..=0xA97F
        | 0xAC00..=0xD7FF
        | 0xFFA0..=0xFFDF
        | 0x20A9
        | 0x2329..=0x232A
        | 0x302A..=0x3030
        | 0x3099..=0x309A
        | 0x31F0..=0x31FF
        | 0xFE13..=0xFE18
        | 0xFF0D
        | 0xFF1B..=0xFF1C
        | 0xFF1E
        | 0xFF9E..=0xFF9F => false,
        0x1F100..=0x1F1FF | 0x1F300..=0x1F6FF | 0x1F900..=0x1FAFF => true,
        code => {
            is_wide(c)
                || (SYMBOLS.as_chunks().0.iter())
                    .any(|[first, last]| (*first..=*last).contains(&code))
        }
    }
}

/// The first and the last one of each stretch of symbols
const SYMBOLS: &[u32] = &[
    0x2C7, 0x2C7, 0x2CA, 0x2CB, 0x2D9, 0x2D9, 0x2020, 0x2021, 0x2030, 0x2030, 0x203B, 0x203C,
    0x2042, 0x2042, 0x2047, 0x2049, 0x2051, 0x2051, 0x2100, 0x2100, 0x2103, 0x2103, 0x2105, 0x2105,
    0x2109, 0x210A, 0x2113, 0x2113, 0x2116, 0x2116, 0x2121, 0x2121, 0x212B, 0x212B, 0x213B, 0x213B,
    0x2150, 0x2152, 0x2156, 0x215A, 0x2160, 0x216B, 0x2170, 0x217B, 0x217F, 0x217F, 0x2189, 0x2189,
    0x2194, 0x2195, 0x2307, 0x2307, 0x2312, 0x2312, 0x23BE, 0x23CC, 0x23CE, 0x23CE, 0x2423, 0x2423,
    0x2460, 0x2492, 0x249C, 0x24FF, 0x25A0, 0x25A2, 0x25AA, 0x25AB, 0x25B1, 0x25B3, 0x25B6, 0x25B7,
    0x25BC, 0x25BD, 0x25C0, 0x25C1, 0x25C6, 0x25C7, 0x25C9, 0x25C9, 0x25CB, 0x25CC, 0x25CE, 0x25D3,
    0x25E2, 0x25E6, 0x25EF, 0x25EF, 0x2600, 0x2603, 0x2605, 0x2606, 0x260E, 0x260E, 0x2616, 0x2617,
    0x261D, 0x261D, 0x2620, 0x2620, 0x2640, 0x2640, 0x2642, 0x2642, 0x2660, 0x266F, 0x2672, 0x267D,
    0x2695, 0x2696, 0x26A0, 0x26A0, 0x26A7, 0x26A7, 0x26D3, 0x26D3, 0x26F9, 0x26F9, 0x2708, 0x2708,
    0x270C, 0x270D, 0x2713, 0x2713, 0x271A, 0x271A, 0x273F, 0x2740, 0x2744, 0x2744, 0x2756, 0x2756,
    0x2763, 0x2764, 0x2776, 0x277F, 0x27A1, 0x27A1, 0x2B1A, 0x2B1A, 0x303F, 0x303F, 0x3248, 0x324F,
];

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    fn page(css: &str, body: &str) -> BaseDocument {
        let html = format!(
            "<meta charset=utf-8><style>body {{ margin: 0; font: 20px/20px sans-serif }}\
             #t {{ width: 200px; text-align-last: justify; {css} }}\
             b {{ display: inline-block; width: 20px; height: 9px }}</style>{body}"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::punctuation_font_ctx()),
            ..Default::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// Where the characters of the lines of `#t` start, those of a line behind its top
    fn places(doc: &BaseDocument) -> Vec<String> {
        let node = &doc.nodes[doc.get_element_by_id("t").unwrap()];
        let text = node.element_data().unwrap().inline_layout_data.as_ref();
        let layout = &text.unwrap().layout;
        let line = |line: parley::Line<'_, _>| {
            let mut at = line.metrics().offset;
            let mut places = Vec::new();
            for item in line.items() {
                match item {
                    parley::PositionedLayoutItem::GlyphRun(run) => {
                        at = run.offset();
                        for cluster in run.run().clusters() {
                            places.push((at * 10.0).round() / 10.0);
                            at += cluster.advance();
                        }
                    }
                    parley::PositionedLayoutItem::InlineBox(ibox) => {
                        places.push((ibox.x * 10.0).round() / 10.0);
                        at = ibox.x + ibox.width;
                    }
                }
            }
            let end = (at * 10.0).round() / 10.0;
            format!("{} {places:?} {end}", line.metrics().block_min_coord)
        };
        layout.lines().map(line).collect()
    }

    fn places_in(css: &str, content: &str) -> Vec<String> {
        places(&page(css, &format!("<div id=t>{content}</div>")))
    }

    #[test]
    fn lines_are_stretched_between_ideographs() {
        assert_eq!(places_in("", "国国国"), ["0 [0.0, 90.0, 180.0] 200"]);
        assert_eq!(places_in("", "国a国a"), ["0 [0.0, 65.8, 122.9, 188.8] 200"]);
        assert_eq!(places_in("", "aa国a"), ["0 [0.0, 11.3, 95.6, 188.8] 200"]);
        assert_eq!(
            places_in("", "国 国国"),
            ["0 [0.0, 65.2, 114.8, 180.0] 200"]
        );
        assert_eq!(
            places_in("", "aa国 a a"),
            ["0 [0.0, 11.3, 54.0, 105.5, 141.5, 152.8, 188.8] 200"]
        );
        assert_eq!(
            places_in("letter-spacing: 2px", "国国国"),
            ["0 [0.0, 89.0, 178.0] 200"]
        );
        // (what goes over the line is where it is)
        assert_eq!(
            places_in("width: 30px; white-space: nowrap", "国国"),
            ["0 [0.0, 20.0] 40"]
        );
        assert_eq!(
            places_in("width: 50px", "国国国国国"),
            ["0 [0.0, 20.0] 40", "20 [0.0, 20.0] 40", "40 [0.0] 20"]
        );
        assert_eq!(
            places_in(
                "width: 50px; text-align: justify; text-align-last: auto",
                "国国国国国"
            ),
            ["0 [0.0, 30.0] 50", "20 [0.0, 30.0] 50", "40 [0.0] 20"]
        );
        assert_eq!(
            places_in("width: 50px; white-space: pre", "国国\n国国\n"),
            [
                "0 [0.0, 30.0, 50.0] 50",
                "20 [0.0, 30.0, 50.0] 50",
                "40 [] 0"
            ]
        );
        assert_eq!(
            places_in("", "国国<br>国a国"),
            ["0 [0.0, 180.0, 200.0] 200", "20 [0.0, 94.4, 180.0] 200"]
        );
        assert_eq!(
            places_in("text-indent: 30px", "国国国"),
            ["0 [30.0, 105.0, 180.0] 200"]
        );
    }

    #[test]
    fn boxes_have_room_beside_ideographs() {
        assert_eq!(places_in("", "国<b></b>国"), ["0 [0.0, 90.0, 180.0] 200"]);
        assert_eq!(places_in("", "a<b></b>国"), ["0 [0.0, 11.3, 180.0] 200"]);
        assert_eq!(
            places_in("", "国<i style='padding: 0 10px'>国</i>国"),
            ["0 [0.0, 80.0, 90.0, 170.0, 180.0] 200"]
        );
        assert_eq!(
            places_in("text-justify: inter-character", "a<b></b><b></b>a"),
            ["0 [0.0, 57.1, 122.9, 188.8] 200"]
        );
        assert_eq!(
            places_in("", "<ruby>国<rt>a</rt></ruby>国国"),
            ["11 [0.0, 0.0, 90.0, 90.0, 90.0, 180.0] 200"]
        );
    }

    #[test]
    fn text_justify_says_where_there_is_room() {
        assert_eq!(
            places_in("text-justify: none", "国 国国"),
            ["0 [0.0, 20.0, 24.5, 44.5] 64.5"]
        );
        assert_eq!(
            places_in("text-justify: inter-word", "国 国国"),
            ["0 [0.0, 20.0, 160.0, 180.0] 200"]
        );
        assert_eq!(
            places_in("text-justify: inter-character", "aa a国"),
            ["0 [0.0, 46.7, 93.4, 133.3, 180.0] 200"]
        );
        assert_eq!(places_in("", "aa a"), ["0 [0.0, 11.3, 22.5, 188.8] 200"]);
    }

    #[test]
    fn stretched_lines_have_narrow_punctuation() {
        assert_eq!(
            places_in("width: 110px", "国国（国）「国国国」国国"),
            [
                "0 [0.0, 20.0, 40.0, 60.0, 80.0] 100",
                "20 [0.0, 20.0, 40.0, 60.0, 80.0] 100",
                "40 [0.0, 90.0] 110"
            ]
        );
        assert_eq!(
            places_in("width: 90px", "国国国国」国国"),
            ["0 [0.0, 20.0, 40.0, 60.0, 80.0] 90", "20 [0.0, 70.0] 90"]
        );
    }

    #[test]
    fn stretched_lines_are_broken_anew() {
        let mut doc = page(
            "width: 50px",
            "<div style='position: absolute'><div id=t>国国a国国</div></div>",
        );
        let t = doc.get_element_by_id("t").unwrap();
        assert_eq!(
            places(&doc),
            ["0 [0.0, 20.0] 40", "20 [0.0, 11.3] 31.3", "40 [0.0] 20"]
        );
        doc.mutate().set_style_property(t, "width", "70px");
        doc.resolve(0.0);
        assert_eq!(
            places(&doc),
            ["0 [0.0, 20.0, 40.0] 51.3", "20 [0.0, 50.0] 70"]
        );
        doc.mutate().set_style_property(t, "width", "auto");
        doc.resolve(0.0);
        assert_eq!(places(&doc), ["0 [0.0, 20.0, 40.0, 51.3, 71.3] 91.3"]);
        doc.mutate().set_style_property(t, "width", "50px");
        doc.mutate().set_style_property(t, "text-justify", "none");
        doc.resolve(0.0);
        assert_eq!(
            places(&doc),
            ["0 [0.0, 20.0] 40", "20 [0.0, 11.3] 31.3", "40 [0.0] 20"]
        );
    }
}
