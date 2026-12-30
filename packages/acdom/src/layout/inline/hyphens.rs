//! acrender: hyphens (css-text-3 §5.4): a line may end after a soft one, and shows a hyphen there.
//!
//! Parley lets a line end after U+00AD but knows of no hyphen, so construction puts an inline box
//! behind each ([`InlineEdge::hyphen_id`]), which takes no room, but for the one that a line ends
//! with: that is as wide as the hyphen of its element ([`Marks`]), and paint draws it there. Whether
//! there is room for the hyphen is asked where a line has ended ([`Lines`]): if not, the line ends at
//! the place before. A floated box next to each says how long the line is there. With all lines
//! broken, the boxes at their ends get their widths and the lines are put where they are ([`show`]).
//!
//! With `hyphens: auto` there is such a box between the syllables of a word too ([`syllables`]). Those that
//! no line ends with would keep the letters on their sides from being shaped together, so once the lines are
//! known the text is built again without them ([`LayoutPassState::settle_hyphens`]).

use std::collections::HashMap;
use std::ops::Range;

use acss::properties::keywords::Hyphens;
use acss::values::text::HyphenateCharacter;
use parley::layout::{BreakLines, BreakerState, FloatedBoxData, LineBreakData};
use parley::{BreakReason, ContentWidths, FloatedBox, FontContext, InlineBox, Layout};
use parley::{LayoutContext, TextWrapMode, TreeBuilder};

use super::breaks::{Object, Sources};
use super::vertical::Upright;
use crate::acss_to_parley;
use crate::layout::LayoutPassState;
use crate::node::{InlineEdge, TextBrush, TextLayout};
use crate::text_fonts::Fonts;
use crate::traits::node_id::NodeId;

pub(super) const SOFT_HYPHEN: char = '\u{AD}';

/// How many places too close to the end of the line for their hyphen are given up for one line.
const MOST_REFUSED: usize = 32;

/// How far two sums of the same advances may be apart, in layout units.
const CLOSE: f32 = 0.01;

/// The hyphens of an inline root.
#[derive(Clone, Default)]
pub struct SoftHyphens {
    /// In the order of the text
    places: Vec<Place>,
    marks: HashMap<NodeId, Mark>,
    /// Which of the places between syllables are in the text, once that is known: those lines end at
    kept: Option<Vec<usize>>,
}

#[derive(Clone, Copy)]
struct Place {
    /// Where the character of the box is in the text
    at: usize,
    /// Which of the inline boxes it is
    index: usize,
    node: NodeId,
    /// Which of the places between syllables it is, if it is one
    syllable: Option<usize>,
}

/// The hyphen of an element, in its style
#[derive(Clone)]
struct Mark {
    layout: Layout<TextBrush>,
    /// What of it stands upright in a vertical line
    upright: Upright,
    width: f32,
}

impl SoftHyphens {
    /// The hyphen that is drawn for the inline box `id`, if it is one for that
    pub fn mark(&self, id: u64) -> Option<(&Layout<TextBrush>, &Upright)> {
        let mark = self.marks.get(&InlineEdge::hyphen_of(id)?)?;
        Some((&mark.layout, &mark.upright))
    }

    /// Whether the text has only those of the hyphens that its lines ended with
    pub(super) fn is_settled(&self) -> bool {
        self.kept.is_some()
    }

    /// The text is to have all of them
    pub(super) fn unsettle(&mut self) {
        self.kept = None;
    }

    fn width(&self, node: NodeId) -> f32 {
        self.marks.get(&node).map_or(0.0, |mark| mark.width)
    }
}

/// Whether lines of text in `style` do not end at its soft hyphens
pub(super) fn are_off(style: &acss::ComputedStyle) -> bool {
    *style.groups.hyphens() == Hyphens::None
}

/// How the words of an element are taken apart
#[derive(Clone, Copy)]
pub(super) struct Syllables {
    #[cfg(feature = "hyphenation")]
    language: hypher::Lang,
    /// How many characters a word has at least, and how many of them are before and after a hyphen
    word: usize,
    before: usize,
    after: usize,
}

impl Syllables {
    /// Those in `style`, for text in `language`: only with `hyphens: auto`, and where the patterns of the
    /// language are known
    #[cfg(feature = "hyphenation")]
    pub(super) fn of(style: &acss::ComputedStyle, language: Option<&str>) -> Option<Self> {
        let config = acss_to_parley::line_break_config(style, None);
        if *style.groups.hyphens() != Hyphens::Auto
            || acss_to_parley::text_wrap_mode(style) != TextWrapMode::Wrap
            || config.word_break == parley::WordBreak::BreakAll
            || config.line_break == parley::LineBreak::Anywhere
        {
            return None;
        }
        let code: [u8; 2] = (language?.split(['-', '_']).next())
            .and_then(|code| code.as_bytes().try_into().ok())?;
        let language = hypher::Lang::from_iso(code.map(|c| c.to_ascii_lowercase()))?;
        let [word, before, after] = (style.groups.hyphenate_limit_chars().0)
            .map(|limit| limit.and_then(|limit| usize::try_from(limit).ok()));
        let bounds = language.bounds();
        Some(Self {
            language,
            word: word.unwrap_or(SHORTEST_WORD),
            before: before.unwrap_or(bounds.0),
            after: after.unwrap_or(bounds.1),
        })
    }

    #[cfg(not(feature = "hyphenation"))]
    pub(super) fn of(_: &acss::ComputedStyle, _: Option<&str>) -> Option<Self> {
        None
    }

    /// Where the syllables of `word`, which is letters only, start: all but the first
    #[cfg(feature = "hyphenation")]
    fn starts(self, word: &str) -> Vec<usize> {
        // (a name in English is left as it is, like in Chrome)
        let is_name =
            self.language == hypher::Lang::English && word.starts_with(char::is_uppercase);
        if is_name || word.len() > LONGEST_WORD || word.chars().count() < self.word {
            return Vec::new();
        }
        let mut starts = Vec::new();
        let mut at = 0;
        for syllable in hypher::hyphenate_bounded(word, self.language, self.before, self.after) {
            starts.push(at);
            at += syllable.len();
        }
        // (none between a letter and what is over it)
        let is_letter = |at: &usize| {
            word.get(*at..)
                .is_some_and(|rest| !rest.starts_with(is_mark))
        };
        starts.into_iter().skip(1).filter(is_letter).collect()
    }

    #[cfg(not(feature = "hyphenation"))]
    fn starts(self, _: &str) -> Vec<usize> {
        Vec::new()
    }
}

/// The shortest word with hyphens, where the style does not say it (as in Chrome)
#[cfg(feature = "hyphenation")]
const SHORTEST_WORD: usize = 5;

/// The longest word with hyphens, in bytes: finding them takes time by the length of the word and of the
/// patterns, and more than this is none.
#[cfg(feature = "hyphenation")]
const LONGEST_WORD: usize = 400;

fn is_mark(c: char) -> bool {
    use icu_properties::props::GeneralCategory;
    matches!(
        icu_properties::CodePointMapData::<GeneralCategory>::new().get(c),
        GeneralCategory::NonspacingMark | GeneralCategory::SpacingMark
    )
}

/// The first word of letters in `text`
fn word_in(text: &str) -> Option<Range<usize>> {
    let start = text.find(char::is_alphabetic)?;
    let rest = &text[start..];
    let end = rest.find(|c: char| !c.is_alphabetic() && !is_mark(c));
    Some(start..end.map_or(text.len(), |end| start + end))
}

/// Puts the boxes in as the text is built
#[derive(Default)]
pub(super) struct Hyphenation {
    /// Which of the places between syllables get one, if not all
    kept: Option<Vec<usize>>,
    /// How many of those places were met
    met: usize,
    /// For each of the boxes, which of those places it is at
    boxes: Vec<Option<usize>>,
    /// The floated box that goes where a line ends that ends at the last soft hyphen: after the
    /// end edges that follow it
    waiting: Option<u64>,
}

impl Hyphenation {
    /// For text whose hyphens were `before`
    pub(super) fn new(before: SoftHyphens) -> Self {
        Self {
            kept: before.kept,
            ..Self::default()
        }
    }

    /// Whether text in `style` gets hyphens
    pub(super) fn applies(style: &acss::ComputedStyle) -> bool {
        !are_off(style)
            && acss_to_parley::text_wrap_mode(style) == TextWrapMode::Wrap
            && !matches!(style.groups.hyphenate_character(), HyphenateCharacter::String(s) if s.is_empty())
    }

    /// Adds `text` of the element `source`, whose letters are `spacing` apart, with `add`, and a box behind
    /// each of its soft hyphens (`soft`) and between its syllables
    pub(super) fn text(
        &mut self,
        text: &str,
        source: (NodeId, f32),
        (soft, syllables): (bool, Option<Syllables>),
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
        mut add: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        let mut rest = text;
        let mut from = 0;
        let mut is_after = false;
        while soft && let Some(found) = rest[from..].find(SOFT_HYPHEN) {
            let end = from + found + SOFT_HYPHEN.len_utf8();
            let after = rest[end..].chars().next();
            let before = rest[..end - SOFT_HYPHEN.len_utf8()].chars().next_back();
            // (one box for several in a row; none between letters that would no longer join)
            if after == Some(SOFT_HYPHEN) || before.is_some_and(joins) && after.is_some_and(joins) {
                from = end;
                continue;
            }
            self.words(
                &rest[..end],
                source,
                (syllables, is_after),
                builder,
                breaks,
                &mut add,
            );
            self.put(None, source, builder, breaks);
            (rest, from, is_after) = (&rest[end..], 0, true);
        }
        self.words(
            rest,
            source,
            (syllables, is_after),
            builder,
            breaks,
            &mut add,
        );
    }

    /// Adds `text`, with a box between the syllables of its words, but for those with a soft hyphen in them:
    /// that says where they are taken apart. One is before `text` if it `is_after` that
    fn words(
        &mut self,
        mut text: &str,
        source: (NodeId, f32),
        (syllables, mut is_after): (Option<Syllables>, bool),
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
        add: &mut impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        // (up to where it was looked at)
        let mut from = 0;
        while let Some(syllables) = syllables
            && let Some(word) = word_in(&text[from..])
        {
            let (start, end) = (from + word.start, from + word.end);
            let mut taken = 0;
            let is_told = is_after && start == 0 || text[end..].starts_with(SOFT_HYPHEN);
            is_after = false;
            let starts = match is_told {
                true => Vec::new(),
                false => syllables.starts(&text[start..end]),
            };
            for at in starts {
                let nth = self.met;
                self.met += 1;
                let is_kept = |kept: &Vec<usize>| kept.binary_search(&nth).is_ok();
                if !self.kept.as_ref().is_none_or(is_kept) {
                    continue;
                }
                let at = start + at;
                self.settle(builder);
                add(builder, &text[taken..at]);
                self.put(Some(nth), source, builder, breaks);
                taken = at;
            }
            (text, from) = (&text[taken..], end - taken);
        }
        if !text.is_empty() {
            self.settle(builder);
            add(builder, text);
        }
    }

    /// Adds a box for a hyphen, between the syllables where `syllable` says or behind a soft one
    fn put(
        &mut self,
        syllable: Option<usize>,
        (source, spacing): (NodeId, f32),
        builder: &mut TreeBuilder<TextBrush>,
        breaks: &mut Sources<NodeId>,
    ) {
        let id = InlineEdge::hyphen_id(source);
        let item = InlineBox {
            id,
            index: 0,
            width: 0.0,
            height: 0.0,
            baseline: None,
            vertical_align: Default::default(),
        };
        super::build::push_box(builder, item, spacing);
        breaks.edge(builder.text(), Object::EndEdge);
        if syllable.is_some() {
            breaks.chance(builder.text().len());
        }
        self.boxes.push(syllable);
        self.waiting = Some(id);
    }

    /// What comes next may start a line
    pub(super) fn settle(&mut self, builder: &mut TreeBuilder<TextBrush>) {
        if let Some(id) = self.waiting.take() {
            builder.push_floated_box(FloatedBox { id, index: 0 });
        }
    }
}

/// Whether `c` is of a script whose letters join. Parley shapes what is on the two sides of an
/// inline box apart
pub(super) fn joins(c: char) -> bool {
    matches!(c, '\u{600}'..='\u{8ff}' | '\u{1800}'..='\u{18af}' | '\u{a840}'..='\u{a87f}'
        | '\u{10ac0}'..='\u{10aff}' | '\u{10d00}'..='\u{10d3f}' | '\u{1e900}'..='\u{1e95f}')
}

/// The boxes of `layout`, just built with those of `added`, with the hyphens of their elements
pub(super) fn find(
    added: Hyphenation,
    nodes: &crate::NodeTree,
    layout: &Layout<TextBrush>,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    scale: f32,
) -> SoftHyphens {
    let mut syllables = added.boxes.into_iter();
    let places: Vec<Place> = (layout.inline_boxes().enumerate())
        .filter_map(|(index, ibox)| {
            Some(Place {
                at: ibox.index,
                index,
                node: InlineEdge::hyphen_of(ibox.id)?,
                syllable: syllables.next().flatten(),
            })
        })
        .collect();
    let mut marks: HashMap<NodeId, Mark> = HashMap::new();
    for place in &places {
        if marks.contains_key(&place.node) {
            continue;
        }
        if let Some(mark) = shape(nodes, place.node, layout_ctx, font_ctx, scale) {
            marks.insert(place.node, mark);
        }
    }
    SoftHyphens {
        places,
        marks,
        kept: added.kept,
    }
}

fn shape(
    nodes: &crate::NodeTree,
    id: NodeId,
    layout_ctx: &mut LayoutContext<TextBrush>,
    font_ctx: &mut FontContext,
    scale: f32,
) -> Option<Mark> {
    let node = nodes.get(id)?;
    let style = node.style()?;
    let text = match style.groups.hyphenate_character() {
        HyphenateCharacter::String(text) => &**text,
        // as in Chrome, one its first font has
        HyphenateCharacter::Auto => {
            match crate::font_metrics::first_font_has(font_ctx, style, '\u{2010}') {
                true => "\u{2010}",
                false => "-",
            }
        }
    };
    crate::fonts::seed_fallbacks(&mut font_ctx.collection, text);
    nodes.web_fonts.want_styled(font_ctx, style, text);
    let fonts = Fonts::of(font_ctx, style, &nodes.web_fonts);
    let shown = fonts.first().without_caps();
    let look = parley::TextStyle {
        letter_spacing: 0.0,
        word_spacing: 0.0,
        text_wrap_mode: TextWrapMode::NoWrap,
        vertical_align: Default::default(),
        ..shown.styled_at(
            scale,
            acss_to_parley::style(id, style, node.language(), scale),
            style,
        )
    };
    let (layout, upright) = Upright::lay_out_apart(
        (layout_ctx, font_ctx, scale),
        &look,
        text,
        (id, style, shown),
        |builder, text| builder.push_text(text),
    );
    let width = layout.full_width();
    Some(Mark {
        layout,
        upright,
        width,
    })
}

/// The widths of `inline` by its content: a line of the narrowest may end at each soft hyphen
pub(super) fn content_widths(inline: &mut TextLayout) -> ContentWidths {
    if inline.hyphens.places.is_empty() {
        return inline.layout.calculate_content_widths();
    }
    size(inline, |_| true);
    let min = inline.layout.calculate_content_widths().min;
    hide(inline);
    let max = inline.layout.calculate_content_widths().max;
    ContentWidths { min, max }
}

/// Gives the boxes no width, as before their lines are broken
pub(super) fn hide(inline: &mut TextLayout) {
    size(inline, |_| false);
}

fn size(inline: &mut TextLayout, mut shown: impl FnMut(usize) -> bool) {
    let hyphens = &inline.hyphens;
    for (nth, place) in hyphens.places.iter().enumerate() {
        let width = match shown(nth) {
            true => hyphens.width(place.node),
            false => 0.0,
        };
        inline
            .layout
            .edit_inline_box(place.index, |ibox| ibox.width = width);
    }
}

/// Finds whether the lines being broken have room for the hyphens they end with
pub(super) struct Lines<'a> {
    hyphens: &'a SoftHyphens,
    /// The breaker where the line starts
    start: BreakerState,
    /// How long the line is at each of the soft hyphens met in it, and how wide its hyphen is
    passed: Vec<(f32, f32)>,
    /// The room the line has
    room: f32,
    /// How long it was where there was no room for the hyphen, the last time
    refused: Option<f32>,
    tries: usize,
}

impl<'a> Lines<'a> {
    /// `None` for lines without soft hyphens
    pub(super) fn new(hyphens: &'a SoftHyphens) -> Option<Self> {
        (!hyphens.places.is_empty()).then(|| Self {
            hyphens,
            start: BreakerState::default(),
            passed: Vec::new(),
            room: 0.0,
            refused: None,
            tries: 0,
        })
    }

    /// The line starts, at the place and in the room the breaker has
    pub(super) fn start(&mut self, breaker: &BreakLines<'_, TextBrush>) {
        self.start.clone_from(breaker.state());
        self.passed.clear();
        self.refused = None;
        self.tries = 0;
    }

    /// Whether the floated box the breaker met is that of a soft hyphen
    pub(super) fn meets(&mut self, found: &FloatedBoxData) -> bool {
        let Some(node) = InlineEdge::hyphen_of(found.id) else {
            return false;
        };
        self.passed.push((found.advance, self.hyphens.width(node)));
        true
    }

    /// How wide the hyphen is that `line`, just broken, ends with
    fn ends_with(&self, line: &LineBreakData) -> Option<(f32, f32)> {
        if !matches!(line.reason, BreakReason::Regular) {
            return None;
        }
        let end = line.metrics.advance - line.metrics.hanging_advance;
        let mut passed = self.passed.iter().rev();
        let (_, width) = passed.find(|(at, _)| (at - end).abs() < CLOSE)?;
        Some((end, *width))
    }

    /// Whether `line`, just broken, has no room for the hyphen it ends with, and is to be broken
    /// again, to end before that: the breaker is back at its start then
    pub(super) fn refuses(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        line: &LineBreakData,
    ) -> bool {
        let state = breaker.state();
        if self.refused.is_none() {
            self.room = state.line_max_advance();
        }
        let x = state.line_x();
        if let Some((end, width)) = self.ends_with(line)
            // (a line that is too long without the hyphen has no place before that)
            && line.metrics.indent + end <= self.room
            && line.metrics.indent + end + width > self.room
            && self.tries < MOST_REFUSED
            && self.refused.is_none_or(|refused| end < refused)
        {
            self.refused = Some(end);
            self.tries += 1;
            breaker.revert_to(self.start.clone());
            self.passed.clear();
            let state = breaker.state_mut();
            state.set_line_x(x);
            state.set_line_y(line.line_y_start);
            state.set_line_max_advance(line.metrics.indent + end - CLOSE);
            return true;
        }
        if self.refused.is_some() {
            // (the line is aligned in the room it has)
            breaker.set_prior_line_width(self.room);
        }
        false
    }

    /// How much longer than `line` says it is with the hyphen it ends with
    #[cfg(feature = "floats")]
    pub(super) fn adds(&self, line: &LineBreakData) -> f32 {
        self.ends_with(line).map_or(0.0, |(_, width)| width)
    }
}

fn is_soft(line: &parley::Line<'_, TextBrush>) -> bool {
    matches!(
        line.break_reason(),
        BreakReason::Regular | BreakReason::Emergency
    )
}

/// Which of the places the lines of `inline` end at, in order
fn at_ends(inline: &TextLayout) -> Vec<usize> {
    let places = &inline.hyphens.places;
    let mut ends: Vec<usize> = Vec::new();
    for line in inline.layout.lines().filter(is_soft) {
        let range = line.text_range();
        let nth = places.partition_point(|place| place.at < range.end);
        let Some(nth) = nth.checked_sub(1) else {
            continue;
        };
        let place = places[nth];
        if place.at >= range.start && ends_at(inline, place, range.end) {
            ends.push(nth);
        }
    }
    ends
}

impl LayoutPassState<'_> {
    /// Once the lines of `text` are broken: how many characters they keep, when it was built again with only
    /// those hyphens between syllables that its lines end with
    pub(super) fn settle_hyphens(
        &mut self,
        node_id: NodeId,
        text: &mut TextLayout,
        inputs: taffy::LayoutInput,
        (width, indent): (f32, (f32, parley::IndentOptions)),
    ) -> Option<Vec<(usize, u32)>> {
        let hyphens = &text.hyphens;
        let has_syllables = || hyphens.places.iter().any(|place| place.syllable.is_some());
        if hyphens.is_settled() || !has_syllables() {
            return None;
        }
        let ends = at_ends(text);
        let kept = (ends.iter())
            .filter_map(|&nth| hyphens.places[nth].syllable)
            .collect();
        let gone: Vec<usize> = (hyphens.places.iter().enumerate())
            .filter(|(nth, place)| place.syllable.is_some() && ends.binary_search(nth).is_err())
            .map(|(_, place)| place.at)
            .collect();
        let gone_before = |at: usize| gone.partition_point(|gone| *gone < at);
        let forced = (text.layout.lines().enumerate())
            .filter(|(_, line)| is_soft(line))
            .map(|(index, line)| {
                let range = line.text_range();
                let chars = text.text[range.clone()].chars().count();
                let chars = chars - (gone_before(range.end) - gone_before(range.start));
                (index, u32::try_from(chars).unwrap_or(u32::MAX))
            })
            .collect();
        self.disturbances += 1;
        self.fit(node_id, text, |text| {
            text.hyphens.kept = Some(kept);
            (text.spacing).shift(|at| at - gone_before(at) * '\u{FFFC}'.len_utf8());
        });
        let scale = self.viewport.scale();
        let known = (
            text.rtl_edges.as_deref(),
            &text.rubies,
            (&text.on_middle, &text.middles, &text.raised),
        );
        self.size_inline_boxes(&mut text.layout, known, inputs, scale);
        hide(text);
        self.settle_tabs(node_id, text, Some(width + super::slack(scale)), indent);
        Some(forced)
    }
}

/// Gives the hyphens that the lines of `inline` end with their widths. Whether there are any: the
/// lines are to be broken again where they are then, which `forced` says how
pub(super) fn show(inline: &mut TextLayout, forced: &mut Vec<(usize, u32)>) -> bool {
    if inline.hyphens.places.is_empty() {
        return false;
    }
    let ends = at_ends(inline);
    if ends.is_empty() {
        return false;
    }
    forced.clear();
    for (index, line) in inline.layout.lines().enumerate() {
        if is_soft(&line) {
            let chars = inline.text[line.text_range()].chars().count();
            forced.push((index, u32::try_from(chars).unwrap_or(u32::MAX)));
        }
    }
    let mut ends = ends.into_iter().peekable();
    size(inline, |nth| ends.next_if_eq(&nth).is_some());
    true
}

/// Whether nothing is seen between the box of `place` and `end`, where its line ends
fn ends_at(inline: &TextLayout, place: Place, end: usize) -> bool {
    let start = place.at + '\u{FFFC}'.len_utf8();
    let mut boxes = place.index + 1;
    inline.text[start..end]
        .char_indices()
        .all(|(at, c)| match c {
            '\u{FFFC}' => {
                let ibox = inline.layout.inline_boxes().nth(boxes);
                boxes += 1;
                ibox.is_some_and(|ibox| InlineEdge::of(ibox.id).is_some())
            }
            ' ' => true,
            _ => inline.bidi_controls.binary_search(&(start + at)).is_ok(),
        })
}

#[cfg(test)]
mod tests {
    use crate::node::InlineEdge;
    use crate::test_html;
    use crate::{BaseDocument, DocumentConfig};

    /// What is on the lines of `#p` in Go Mono at 20px, 12px a character, with `-` for a hyphen
    /// that shows and nothing for the others; and how wide and high it is
    fn lines(css: &str, content: &str) -> (Vec<String>, [f32; 2]) {
        lines_of(&page(css, content))
    }

    fn page(css: &str, content: &str) -> BaseDocument {
        let html = format!(
            "<meta charset=utf-8><style>body {{ margin: 0; font: 20px/20px monospace }} #p {{ {css} }}\
             .f {{ float: left; width: 60px; height: 20px }} .e {{ padding: 0 6px }}</style>\
             <div id=p>{content}</div>"
        );
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            viewport: Some(crate::traits::shell::Viewport::new(
                800,
                600,
                1.0,
                crate::traits::shell::ColorScheme::Light,
            )),
            ..Default::default()
        };
        let mut doc: BaseDocument = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn lines_of(doc: &BaseDocument) -> (Vec<String>, [f32; 2]) {
        let node = &doc.nodes[doc.get_element_by_id("p").unwrap()];
        let inline = (node.element_data().unwrap().inline_layout_data.as_ref()).unwrap();
        let mut boxes = inline.layout.inline_boxes();
        let of_line = |line: parley::Line<'_, _>| -> String {
            let text = inline.text[line.text_range()].chars();
            let shown = text.filter_map(|c| match c {
                '\u{AD}' => None,
                '\u{FFFC}' => {
                    let ibox = boxes.next().unwrap();
                    let hyphen = InlineEdge::hyphen_of(ibox.id).is_some();
                    (hyphen && ibox.width > 0.0).then_some('-')
                }
                c => Some(c),
            });
            shown.collect::<String>().trim().to_owned()
        };
        let shown = inline.layout.lines().map(of_line).collect();
        let size = node.final_layout().size;
        (shown, [size.width, size.height])
    }

    #[test]
    fn a_line_that_ends_at_a_soft_hyphen_shows_a_hyphen() {
        let of = |css: &str, content: &str| lines(css, content).0;
        let word = "aaaa&shy;bbbb&shy;cccc";
        assert_eq!(of("width: 200px", word), ["aaaabbbbcccc"]);
        assert_eq!(of("width: 130px", word), ["aaaabbbb-", "cccc"]);
        // there is no room for the second hyphen
        assert_eq!(of("width: 100px", word), ["aaaa-", "bbbbcccc"]);
        assert_eq!(of("width: 100px", "dd ee aaa&shy;b"), ["dd ee", "aaab"]);
        // one that does not fit anywhere is on the line all the same
        assert_eq!(of("width: 50px", word), ["aaaa-", "bbbb-", "cccc"]);
        assert_eq!(of("width: 130px; hyphens: none", word), ["aaaabbbbcccc"]);
        let own = "width: 130px; hyphenate-character: 'xyz'";
        assert_eq!(of(own, word), ["aaaa-", "bbbbcccc"]);
        // behind the end of an element, whose padding is before the hyphen's place
        let nested = "<i class=e>aaaa&shy;</i>bbbb";
        assert_eq!(of("width: 72px", nested), ["aaaa-", "bbbb"]);
        // no line ends after the last one
        assert_eq!(of("width: 40px", "aaaa&shy;"), ["aaaa"]);
        assert_eq!(of("width: 40px", "aaaa&shy;<br>bb"), ["aaaa", "bb"]);
        assert_eq!(of("width: 72px", "אבגד&shy;הוזח"), ["אבגד-", "הוזח"]);
        assert_eq!(of("width: 0", word), ["aaaa-", "bbbb-", "cccc"]);
    }

    #[test]
    #[cfg(feature = "hyphenation")]
    fn words_are_taken_apart_between_syllables() {
        let of = |css: &str, lang: &str, content: &str| {
            let css = format!("width: 74px; hyphens: auto; {css}");
            lines(&css, &format!("<span lang='{lang}'>{content}</span>"))
                .0
                .join("|")
        };
        // (what Chrome 159 does)
        for (lang, content, expected) in [
            (
                "en",
                "regulation implementation now",
                "regu-|lation|imple-|menta-|tion|now",
            ),
            (
                "De-dE",
                "Donaudampfschifffahrt",
                "Donau-|dampf-|schiff-|fahrt",
            ),
            (
                "fr",
                "constitutionnellement",
                "consti-|tu-|tion-|nelle-|ment",
            ),
            ("ru", "ответственность", "ответ-|ствен-|ность"),
            ("", "regulation now", "regulation|now"),
            ("zh", "regulation now", "regulation|now"),
            ("en", "Regulation REGULATION", "Regulation|REGULATION"),
            ("de", "Entwicklung", "Ent-|wick-|lung"),
            ("en", "regulation42", "regu-|la-|tion42"),
            ("en", "(regulation).", "(regu-|la-|tion)."),
            ("en", "well-regulation", "well-|regu-|lation"),
            (
                "en",
                "regulat&shy;ion regulation",
                "regulat-|ion|regu-|lation",
            ),
            ("en", "a into of regular", "a into|of|regu-|lar"),
            ("fr", "de\u{301}veloppement", "de\u{301}ve-|loppe-|ment"),
        ] {
            assert_eq!(of("", lang, content), expected, "{content}");
        }
        for (css, content, expected) in [
            ("hyphens: manual", "regulation", "regulation"),
            (
                "hyphenate-limit-chars: 8",
                "regulation example",
                "regu-|lation|example",
            ),
            (
                "hyphenate-limit-chars: 5 2 6",
                "implementation",
                "imple-|men-|tation",
            ),
            (
                "word-break: break-all",
                "regulation now",
                "regula|tion n|ow",
            ),
            ("overflow-wrap: anywhere", "regulation", "regu-|lation"),
            ("white-space: nowrap", "regulation now", "regulation now"),
            ("width: 62px", "an example of it", "an|exam-|ple|of it"),
            ("width: 86px", "an example of it", "an ex-|ample|of it"),
            (
                "width: 170px; text-align: justify",
                "a regulation of implementation and example",
                "a regulation|of implementa-|tion and exam-|ple",
            ),
        ] {
            assert_eq!(of(css, "en", content), expected, "{css}");
        }
    }

    #[test]
    #[cfg(feature = "hyphenation")]
    fn only_the_syllables_at_the_ends_of_lines_are_apart() {
        let html = "<meta charset=utf-8><style>body { margin: 0; font: 20px/20px monospace }</style>\
                    <div id=p lang=en style='width: 86px; hyphens: auto'>implementation \
                    国regulation now</div>";
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc: BaseDocument = test_html::load(html, config);
        let mut of = |width: &str| {
            let id = doc.get_element_by_id("p").unwrap();
            doc.mutate().set_style_property(id, "width", width);
            doc.resolve(0.0);
            let inline = &doc.nodes[id].element_data().unwrap().inline_layout_data;
            let inline = inline.as_ref().unwrap();
            let lines = inline
                .layout
                .lines()
                .map(|line| &inline.text[line.text_range()]);
            lines.collect::<Vec<_>>().join("|").replace('\u{FFFC}', "-")
        };
        assert_eq!(of("86px"), "imple-|menta-|tion 国|regula-|tion |now");
        assert_eq!(of("400px"), "implementation 国regulation now");
        assert_eq!(of("118px"), "implemen-|tation 国|regula-|tion now");
    }

    #[test]
    #[cfg(feature = "hyphenation")]
    fn syllables_count_in_the_widths_by_the_content() {
        // (as in Chrome 159)
        for (word, chars) in [
            ("regulation", 4.0),
            ("implementation", 4.0),
            ("example", 3.0),
        ] {
            let css = "width: min-content; hyphens: auto";
            let (_, size) = lines(css, &format!("<span lang=en>{word}</span>"));
            assert_eq!((size[0] / 12.0).round(), chars, "{word}");
        }
        let css = "width: max-content; hyphens: auto";
        let (shown, _) = lines(css, "<span lang=en>regulation now</span>");
        assert_eq!(shown, ["regulation now"]);
    }

    #[test]
    fn hyphens_count_in_the_widths_by_the_content() {
        let word = "aaa&shy;bbbb&shy;cc";
        let (shown, size) = lines("width: min-content", word);
        assert_eq!(shown, ["aaa-", "bbbb-", "cc"]);
        assert_eq!(size, [60.0, 60.0]);
        let (shown, size) = lines("width: max-content", word);
        assert_eq!(shown, ["aaabbbbcc"]);
        assert_eq!(size, [108.0, 20.0]);
    }

    #[test]
    #[cfg(feature = "hyphenation")]
    fn a_change_of_what_hyphens_are_builds_the_text_again() {
        let mut doc = page("width: 74px", "<span id=s lang=en>regulation</span>");
        let s = doc.get_element_by_id("s").unwrap();
        let mut with = |name: &str, value: &str| {
            doc.mutate().set_style_property(s, name, value);
            doc.resolve(0.0);
            lines_of(&doc).0
        };
        assert_eq!(with("hyphens", "auto"), ["regu-", "lation"]);
        assert_eq!(with("hyphenate-limit-chars", "5 5 4"), ["regula-", "tion"]);
        assert_eq!(with("hyphenate-character", "''"), ["regula", "tion"]);
        assert_eq!(with("hyphens", "manual"), ["regulation"]);
        assert_eq!(with("hyphens", "auto"), ["regula", "tion"]);
        let lang = crate::QualName::new(None, crate::ns!(), crate::local_name!("lang"));
        doc.mutate().set_attribute(s, lang, "zz");
        doc.resolve(0.0);
        assert_eq!(lines_of(&doc).0, ["regulation"]);
    }

    #[test]
    #[cfg(feature = "floats")]
    fn lines_with_hyphens_stay_beside_floats() {
        let beside = "<i class=f></i>aaa&shy;bbb&shy;ccc";
        assert_eq!(
            lines("width: 108px", beside).0,
            ["aaa-", "bbbccc"],
            "the second line is below the float"
        );
        // the hyphen itself does not fit beside it
        let (shown, size) = lines("width: 100px", beside);
        assert_eq!(shown, ["aaabbb-", "ccc"]);
        assert_eq!(size[1], 60.0);
    }

    #[test]
    fn letters_that_join_are_not_taken_apart() {
        let (shown, _) = lines("width: 40px", "\u{628}\u{628}\u{628}&shy;\u{628}\u{628}");
        assert!(shown.iter().all(|line| !line.contains('-')), "{shown:?}");
    }
}
