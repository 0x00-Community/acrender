//! acrender: fullwidth punctuation next to more of it, and at the edges of lines, takes half its width
//! (css-text-4 §8.4, `text-spacing-trim`): brackets, commas and full stops are drawn in one half of their
//! em box, and the other half is only a space.
//!
//! What a character is depends on its font (some draw the full stop in the middle, and quotes are narrow
//! in many), and which ones are at the edges of lines on where these are broken. So the text is built with
//! a guess ([`Building`]), then its glyphs are looked at ([`find`]) and it is built again if that was
//! wrong. While lines are broken, [`Lines`] counts with the widths that brackets have at their edges, and
//! the text is built with those once it is known where all lines end
//! ([`LayoutPassState::trim_lines`]). The narrow form is the font's own (`halt`): characters of a font
//! without it keep their width.
//!
//! The room between ideographs and other letters (`autospace`) goes the same way: it is in the text
//! wherever it is inside of a line, and there is none at the end of one.
use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::ops::Range;

use acss::properties::keywords::TextSpacingTrim;
use parley::layout::{BreakLines, BreakReason, BreakerState, FloatedBoxData, LineBreakData};
use parley::{FloatedBox, FontFeatures, IndentOptions, Layout, StyleProperty, TreeBuilder};
use skrifa::MetadataProvider as _;
use skrifa::instance::{LocationRef, NormalizedCoord, Size};
use skrifa::outline::{DrawSettings, OutlinePen};
use skrifa::raw::TableProvider as _;
use skrifa::raw::tables::gpos::{PositionSubtables, SinglePos};

use super::autospace::{self, Around, Gap};
use super::breaks::is_wide;
use super::justify::{Behind, Widened};
use super::vertical::{Upright, stands_upright, vertical_features};
use crate::acss_to_parley;
use crate::fonts::UprightFont;
use crate::layout::LayoutPassState;
use crate::node::{InlineEdge, TextBrush, TextLayout};
use crate::small_caps::Caps;
use crate::text_fonts::Shown as InFont;
use crate::traits::node_id::NodeId;

/// Lengths of lines that are as close (layout units) are the same
const CLOSE: f32 = 0.02;
const OBJECT: char = '\u{FFFC}';

/// What a character is to the punctuation beside it
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Class {
    /// Drawn in the right half of its em
    Open,
    /// Drawn in the left half
    Close,
    /// In the middle
    Middle,
    OpenNarrow,
    CloseNarrow,
    Other,
}

/// The characters whose width may change
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Sort {
    Opening,
    Closing,
    /// A comma, a full stop, a colon: where it is drawn is up to the font
    Point,
}

impl Sort {
    fn of(c: char) -> Option<Self> {
        match c {
            '\u{3008}' | '\u{300A}' | '\u{300C}' | '\u{300E}' | '\u{3010}' | '\u{3014}'
            | '\u{3016}' | '\u{3018}' | '\u{301A}' | '\u{301D}' | '\u{FF08}' | '\u{FF3B}'
            | '\u{FF5B}' | '\u{FF5F}' | '\u{2018}' | '\u{201C}' => Some(Self::Opening),
            '\u{3009}' | '\u{300B}' | '\u{300D}' | '\u{300F}' | '\u{3011}' | '\u{3015}'
            | '\u{3017}' | '\u{3019}' | '\u{301B}' | '\u{301E}' | '\u{301F}' | '\u{FF09}'
            | '\u{FF3D}' | '\u{FF5D}' | '\u{FF60}' | '\u{2019}' | '\u{201D}' => Some(Self::Closing),
            '\u{3001}' | '\u{3002}' | '\u{FF0C}' | '\u{FF0E}' | '\u{FF1A}' | '\u{FF1B}' => {
                Some(Self::Point)
            }
            _ => None,
        }
    }
}

fn is_quote(c: char) -> bool {
    matches!(c, '\u{2018}' | '\u{2019}' | '\u{201C}' | '\u{201D}')
}

impl Class {
    /// What `c` most likely is, whatever the font
    fn guess(c: char) -> Self {
        match (Sort::of(c), c) {
            (Some(Sort::Opening), _) if is_quote(c) => Self::OpenNarrow,
            (Some(Sort::Closing), _) if is_quote(c) => Self::CloseNarrow,
            (Some(Sort::Opening), _) => Self::Open,
            (Some(Sort::Closing), _) => Self::Close,
            (Some(Sort::Point), '\u{FF1A}' | '\u{FF1B}') => Self::Middle,
            (Some(Sort::Point), _) => Self::Close,
            (None, '\u{3000}' | '\u{30FB}' | '\u{B7}' | '\u{2027}') => Self::Middle,
            (None, '(' | '[' | '{' | '\u{FF62}') => Self::OpenNarrow,
            (None, ')' | ']' | '}' | '\u{FF63}') => Self::CloseNarrow,
            (None, _) => Self::Other,
        }
    }

    /// Whether a character of this class, spaced as `trim` says, is half as wide between those
    fn is_narrow_between(
        self,
        trim: TextSpacingTrim,
        before: Option<Self>,
        after: Option<Self>,
    ) -> bool {
        match self {
            Self::Open | Self::Close | Self::Middle if trim == TextSpacingTrim::TrimAll => true,
            Self::Open => matches!(
                before,
                Some(Self::Open | Self::Middle | Self::Close | Self::OpenNarrow)
            ),
            Self::Close => matches!(after, Some(Self::Close | Self::Middle | Self::CloseNarrow)),
            _ => false,
        }
    }
}

/// How the punctuation in text styled `style` is spaced; `None` when it has all its width
fn trim_of(style: &acss::ComputedStyle) -> Option<TextSpacingTrim> {
    let trim = *style.groups.text_spacing_trim();
    let given = |features: &[parley::FontFeature]| {
        let own = [
            b"halt", b"vhal", b"palt", b"vpal", b"chws", b"vchw", b"hwid", b"pwid",
        ];
        (features.iter())
            .any(|feature| feature.value != 0 && own.contains(&&feature.tag.to_bytes()))
    };
    (trim != TextSpacingTrim::SpaceAll
        && !given(&acss_to_parley::font_features(
            style,
            InFont::plain(Caps::Own),
        )))
    .then_some(trim)
}

/// A character whose width may change, in the text as it was built
#[derive(Clone, Copy, Debug)]
struct Place {
    /// The byte of the text it is at
    at: usize,
    sort: Sort,
    trim: TextSpacingTrim,
    class: Class,
    /// How much shorter its narrow form is (layout units), 0 when the font has none
    shrink: f32,
    /// How it was built
    built: Built,
}

impl Place {
    /// Whether it is narrow where it starts a line that was wrapped
    fn is_narrow_at_start(&self) -> bool {
        use TextSpacingTrim as T;
        !matches!(self.trim, T::Normal | T::Auto)
    }
}

/// Whether a bracket starts a paragraph narrow
fn is_narrow_at_first(trim: TextSpacingTrim) -> bool {
    use TextSpacingTrim as T;
    matches!(trim, T::TrimStart | T::TrimBoth | T::TrimAll)
}

/// Puts a floated box where the text ends, at the end of what it is beside or not
type PutMark<'a> = dyn Fn(&mut TreeBuilder<TextBrush>, bool) + 'a;

/// What a floated box in the text is beside, by its number
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mark {
    Place(usize),
    Gap(usize),
}

/// The punctuation in the text of an inline root whose width may change
#[derive(Clone, Debug, Default)]
pub(crate) struct Spacing {
    places: Vec<Place>,
    /// The room there is between ideographs and other letters, and that of it which is at the end of a line
    /// (the byte it starts at): this is not in the text
    gaps: Vec<Gap>,
    closed: Vec<usize>,
    /// How many layout units a CSS pixel is
    scale: f32,
    /// The floated boxes that are beside a bracket (before one that opens, after one that closes) or after a
    /// gap, with that: they tell how long a line is there
    marks: Vec<(usize, Mark)>,
    /// What is in the text, but nothing for what is beside it: the edges of inline elements and the
    /// controls of `unicode-bidi`
    passed_over: Vec<usize>,
    /// The places at the edges of lines that are otherwise there than inside of one, and whether narrow
    at_edges: Vec<(usize, bool)>,
    /// What has more room after it for a line to be justified
    pub(super) widened: Widened,
}

impl Spacing {
    /// How much shorter than in the text the character at the byte `at` is, built as is `known` (device px)
    pub(super) fn taken(&self, known: &Known, at: usize) -> f32 {
        let nth = self.places.binary_search_by_key(&at, |place| place.at).ok();
        nth.filter(|nth| known.get(*nth).is_some_and(|built| built.narrow))
            .map_or(0.0, |nth| self.places[nth].shrink)
    }

    /// The first place at or after the byte `at`, over what is nothing for it
    fn starts_at(&self, text: &str, mut at: usize) -> Option<(usize, &Place)> {
        while self.passed_over.binary_search(&at).is_ok() {
            at += text.get(at..)?.chars().next()?.len_utf8();
        }
        let nth = self.places.partition_point(|place| place.at < at);
        (self.places.get(nth))
            .filter(|place| place.at == at)
            .map(|place| (nth, place))
    }

    /// The text has its gaps at other places now, by `moved`
    pub(super) fn shift(&mut self, moved: impl Fn(usize) -> usize) {
        for gap in &mut self.gaps {
            gap.range = moved(gap.range.start)..moved(gap.range.end);
        }
    }

    /// Whether something in it is as it is at the edge of a line
    fn is_fitted(&self) -> bool {
        !self.at_edges.is_empty() || !self.closed.is_empty()
    }

    fn place(&self, mark: Mark) -> Option<&Place> {
        match mark {
            Mark::Place(nth) => self.places.get(nth),
            Mark::Gap(_) => None,
        }
    }

    /// Where in the text `mark` is beside something
    fn at(&self, mark: Mark) -> Option<usize> {
        match mark {
            Mark::Place(nth) => self.places.get(nth).map(|place| place.at),
            Mark::Gap(nth) => self.gaps.get(nth).map(|gap| gap.range.start),
        }
    }

    /// How much shorter a line can be for ending there (layout units)
    fn trimmed(&self, mark: Mark) -> Option<f32> {
        let shrink = match mark {
            Mark::Place(nth) => (self.places.get(nth))
                .filter(|place| place.class == Class::Close && !place.built.narrow)
                .map(|place| place.shrink),
            Mark::Gap(nth) => self.gaps.get(nth).map(|gap| gap.room * self.scale),
        };
        shrink.filter(|shrink| *shrink > 0.0)
    }

    /// How much longer than in the text a line is that starts with `place`
    fn at_start(place: &Place) -> f32 {
        match (place.built.narrow, place.is_narrow_at_start()) {
            _ if place.class != Class::Open => 0.0,
            (true, false) => place.shrink,
            (false, true) => -place.shrink,
            _ => 0.0,
        }
    }
}

/// How the punctuation of a text is to be built, in its order
pub(super) type Known = Vec<Built>;

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct Built {
    narrow: bool,
    /// Whether a floated box is beside it. Letters are not kerned across that: quotation marks only have one
    /// when they are known to be as wide as others
    marked: bool,
}

/// The punctuation of an inline root while its text is built
#[derive(Default)]
pub(super) struct Building {
    known: Option<Known>,
    at_edges: Vec<(usize, bool)>,
    /// Where they are, with how they are spaced
    places: Vec<(usize, Sort, TextSpacingTrim, Built)>,
    /// How many of them it is known of where
    located: usize,
    pub(super) widened: Widened,
    gaps: Vec<Gap>,
    closed: Vec<usize>,
    /// `widened`, with the gaps in the text
    pub(super) rooms: Widened,
    /// The parts of the text with room between ideographs and other letters
    sources: Vec<(Range<usize>, Around)>,
}

impl Building {
    pub(super) fn new(before: Spacing, known: Option<Known>) -> Self {
        // (only the room in the lines is another one then)
        let as_before = || before.places.iter().map(|place| place.built).collect();
        Self {
            known: known.or_else(|| (!before.widened.is_empty()).then(as_before)),
            at_edges: before.at_edges,
            places: Vec::new(),
            located: 0,
            rooms: before.widened.with(&before.gaps, &before.closed),
            widened: before.widened,
            gaps: before.gaps,
            closed: before.closed,
            sources: Vec::new(),
        }
    }

    /// The characters of the text take as much more of the line as `heights` says, for standing upright in it
    pub(super) fn stand(&mut self, heights: &Widened) {
        self.rooms = std::mem::take(&mut self.rooms).and(heights);
    }

    fn next(&self, c: char, guess: impl FnOnce() -> bool) -> Built {
        let nth = self.places.len();
        if let Some(known) = &self.known {
            return known.get(nth).copied().unwrap_or_default();
        }
        Built {
            narrow: match self.at_edges.binary_search_by_key(&nth, |(nth, _)| *nth) {
                Ok(edge) => self.at_edges[edge].1,
                Err(_) => guess(),
            },
            marked: !is_quote(c) && Sort::of(c) != Some(Sort::Point),
        }
    }

    /// Adds `text`, in the style of `source` with its letters `spacing` apart and `shown` so, with
    /// `push`
    pub(super) fn push(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (source, spacing, shown): (&crate::Node, f32, InFont<'_>),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        let own = source.style();
        let wraps = own.is_some_and(|style| {
            acss_to_parley::text_wrap_mode(style) == parley::TextWrapMode::Wrap
        });
        let mark = |builder: &mut TreeBuilder<TextBrush>, end: bool| {
            if wraps {
                builder.push_floated_box(FloatedBox {
                    id: InlineEdge::punctuation_id(source.id, end),
                    index: 0,
                });
            }
        };
        let features = own.filter(|_| !self.gaps.is_empty()).map(|style| {
            let joined = [b"liga", b"clig"].map(|tag| acss_to_parley::feature(tag, 1));
            // (none of the text is on its side when some is upright)
            match text
                .chars()
                .next()
                .is_some_and(|c| stands_upright(style, c))
            {
                true => vertical_features(style, shown),
                false => (joined.into_iter())
                    .chain(acss_to_parley::font_features(style, shown))
                    .collect::<Vec<_>>(),
            }
        });
        let gaps = std::mem::take(&mut self.gaps);
        let mut behind = Behind {
            gaps: &gaps,
            features: features.as_deref().unwrap_or_default(),
            mark: |builder: &mut TreeBuilder<TextBrush>| mark(builder, true),
        };
        let mut push = |builder: &mut TreeBuilder<TextBrush>, text: &str, rooms: &Widened| {
            rooms.push(builder, text, spacing, &mut behind, &mut push);
        };
        let start = builder.text().len();
        self.push_places(builder, text, (source, shown, &mark), &mut push);
        self.gaps = gaps;
        if let Some(around) = own.and_then(|style| Around::of(style)) {
            self.sources.push((start..builder.text().len(), around));
        }
    }

    /// The same, where all of `text` is added with `push` and `mark` puts a floated box
    fn push_places(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (source, shown, mark): (&crate::Node, InFont<'_>, &PutMark<'_>),
        push: &mut impl FnMut(&mut TreeBuilder<TextBrush>, &str, &Widened),
    ) {
        // (quotation marks among letters are as narrow as these)
        let quotes = !text.contains(|c: char| c.is_ascii_alphanumeric()) || text.contains(is_wide);
        let is_place = |c: char| Sort::of(c).filter(|_| quotes || !is_quote(c));
        let trimmed = (text.contains(|c| is_place(c).is_some()))
            .then(|| source.style())
            .flatten()
            .and_then(|style| Some((style, trim_of(style)?)));
        let Some((style, trim)) = trimmed else {
            push(builder, text, &self.rooms);
            return;
        };
        let mut done = 0;
        for (at, c) in text.char_indices() {
            let Some(sort) = is_place(c) else {
                continue;
            };
            let end = at + c.len_utf8();
            let built = self.next(c, || {
                let before = match text[..at].chars().next_back() {
                    None if builder.has_pending_whitespace() => Some(' '),
                    None => (builder.text().chars().rev()).find(|c| *c != OBJECT),
                    before => before,
                };
                let after = text[end..].chars().next();
                match Class::guess(c) {
                    Class::Open if before.is_none_or(|c| c == '\n') => is_narrow_at_first(trim),
                    class => class.is_narrow_between(
                        trim,
                        before.map(Class::guess),
                        after.map(Class::guess),
                    ),
                }
            });
            let alone = built.narrow || built.marked;
            if alone && done < at {
                self.add(builder, &text[done..at], push);
            }
            self.places.push((usize::MAX, sort, trim, built));
            if !alone {
                continue;
            }
            if built.marked && sort == Sort::Opening {
                mark(builder, false);
            }
            if built.narrow {
                let (mut features, narrow) = match stands_upright(style, c) {
                    true => (vertical_features(style, shown), b"vhal"),
                    false => (acss_to_parley::font_features(style, shown), b"halt"),
                };
                features.push(acss_to_parley::feature(narrow, 1));
                let features = FontFeatures::List(Cow::Owned(features));
                super::build::push_part(builder, &[StyleProperty::FontFeatures(features)]);
            }
            self.add(builder, &text[at..end], push);
            if built.narrow {
                builder.pop_style_span();
            }
            if built.marked && sort == Sort::Closing {
                mark(builder, true);
            }
            done = end;
        }
        if done < text.len() {
            self.add(builder, &text[done..], push);
        }
    }

    /// Adds `text` with `push`, and notes where the places in it are then
    fn add(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        push: &mut impl FnMut(&mut TreeBuilder<TextBrush>, &str, &Widened),
    ) {
        let start = builder.text().len();
        push(builder, text, &self.rooms);
        let added = builder.text()[start..].char_indices();
        let mut found = added.filter_map(|(at, c)| Some((start + at, Sort::of(c)?)));
        for place in &mut self.places[self.located..] {
            place.0 = (found.find(|(_, sort)| *sort == place.1)).map_or(usize::MAX, |(at, _)| at);
        }
        self.located = self.places.len();
    }

    /// Looks at the glyphs of `layout`, just built of `text`. Also says which places are to be narrow, and
    /// whether it was built otherwise
    pub(super) fn find(
        self,
        layout: &mut Layout<TextBrush>,
        (text, upright): (&str, &Upright),
        controls: &[usize],
    ) -> (Spacing, (Known, bool)) {
        let mut spacing = Spacing {
            at_edges: self.at_edges,
            widened: self.widened,
            closed: self.closed,
            scale: layout.scale(),
            ..Spacing::default()
        };
        if self.places.is_empty() && self.sources.is_empty() {
            return (spacing, (Known::new(), !self.gaps.is_empty()));
        }
        spacing.places = (self.places.into_iter())
            .map(|(at, sort, trim, built)| Place {
                at,
                sort,
                trim,
                class: Class::Other,
                shrink: 0.0,
                built,
            })
            .collect();
        // (runs are only told of lines)
        layout.break_all_lines(None);
        if !spacing.places.is_empty() {
            measure(&mut spacing.places, layout, (text, upright));
        }
        let edges = (layout.inline_boxes())
            .filter(|ibox| InlineEdge::of(ibox.id).is_some())
            .map(|ibox| ibox.index);
        spacing.passed_over = edges.chain(controls.iter().copied()).collect();
        spacing.passed_over.sort_unstable();
        if !self.sources.is_empty() {
            // (what is isolated is beside nothing outside of it)
            let char_at = |at| text.get(at..).and_then(|rest: &str| rest.chars().next());
            let is_isolate = |at| matches!(char_at(at), Some('\u{2066}'..='\u{2069}'));
            let is_passed = |at| spacing.passed_over.binary_search(&at).is_ok() && !is_isolate(at);
            spacing.gaps = autospace::find(text, &self.sources, layout, is_passed);
        }
        spacing.marks = marks_of(layout, &spacing);

        let is_passed = |(at, _): &(usize, char)| spacing.passed_over.binary_search(at).is_err();
        let places = &spacing.places;
        let class_at = |nth: Option<usize>, (at, c): (usize, char)| {
            nth.and_then(|nth| places.get(nth))
                .filter(|place| place.at == at)
                .map_or_else(|| Class::guess(c), |place| place.class)
        };
        let mut narrow: Vec<bool> = (places.iter().enumerate())
            .map(|(nth, place)| {
                let Some(own) = text.get(place.at..).and_then(|rest| rest.chars().next()) else {
                    return false;
                };
                let before = text[..place.at].char_indices().rev().find(is_passed);
                if before.is_none_or(|(_, c)| c == '\n') && place.class == Class::Open {
                    return is_narrow_at_first(place.trim);
                }
                let end = place.at + own.len_utf8();
                let after = text[end..].char_indices().map(|(at, c)| (end + at, c));
                let after = after.into_iter().find(is_passed);
                place.class.is_narrow_between(
                    place.trim,
                    before.map(|before| class_at(nth.checked_sub(1), before)),
                    after.map(|after| class_at(Some(nth + 1), after)),
                )
            })
            .collect();
        for (nth, edge) in &spacing.at_edges {
            if let Some(narrow) = narrow.get_mut(*nth) {
                *narrow = *edge;
            }
        }
        let known: Known = (places.iter().zip(narrow))
            .map(|(place, narrow)| Built {
                narrow,
                marked: matches!(place.class, Class::Open | Class::Close)
                    && place.sort != Sort::Point,
            })
            .collect();
        let differs = places.iter().zip(&known).any(|(place, known)| {
            place.shrink > 0.0
                && (place.built.narrow != known.narrow || (known.marked && !place.built.marked))
        });
        let differs = differs || spacing.gaps != self.gaps;
        (spacing, (known, differs))
    }
}

/// What each of the floated boxes is beside that tell where something is
fn marks_of(layout: &Layout<TextBrush>, spacing: &Spacing) -> Vec<(usize, Mark)> {
    let places = &spacing.places;
    let mut marks = Vec::new();
    for (nth, float) in layout.floated_boxes().enumerate() {
        let Some(edge) = InlineEdge::punctuation_of(float.id) else {
            continue;
        };
        let gap = (spacing.gaps).binary_search_by_key(&float.index, |gap| gap.range.end);
        if let (Ok(gap), true) = (gap, edge.end) {
            marks.push((nth, Mark::Gap(gap)));
            continue;
        }
        let after = places.partition_point(|place| place.at < float.index);
        let place = if edge.end {
            after.checked_sub(1)
        } else {
            Some(after)
        };
        if let Some(place) = place.filter(|place| *place < places.len()) {
            marks.push((nth, Mark::Place(place)));
        }
    }
    marks
}

/// Finds out from the glyphs in `layout`, with all of `text` in lines, what `places` are
fn measure(places: &mut [Place], layout: &Layout<TextBrush>, text: (&str, &Upright)) {
    SHAPES.with_borrow_mut(|known| measure_with(known, places, layout, text));
}

/// A font (its data, the face in that and how it is varied), a glyph of it, the character that is and whether it
/// stands upright in a vertical line
type Shown = (u64, u32, Box<[i16]>, u32, (char, bool));

/// How many glyphs of punctuation are remembered
const MOST_SHAPES: usize = 2048;

thread_local! {
    /// What the glyphs of punctuation are, by the last fonts there was text in
    static SHAPES: RefCell<HashMap<Shown, (Class, f32)>> = RefCell::default();
}

fn measure_with(
    known: &mut HashMap<Shown, (Class, f32)>,
    places: &mut [Place],
    layout: &Layout<TextBrush>,
    (text, upright): (&str, &Upright),
) {
    for run in layout
        .lines()
        .flat_map(|line| line.runs().collect::<Vec<_>>())
    {
        let range = run.text_range();
        let first = places.partition_point(|place| place.at < range.start);
        let count = places[first..].partition_point(|place| place.at < range.end);
        let mut rest = places[first..first + count].iter_mut().peekable();
        if rest.peek().is_none() {
            continue;
        }
        let standing = (upright.has_run(&run))
            .then(|| UprightFont::of(&run))
            .flatten();
        for cluster in run.clusters() {
            let at = cluster.text_range().start;
            while rest.next_if(|place| place.at < at).is_some() {}
            let Some(place) = rest.next_if(|place| place.at == at) else {
                continue;
            };
            let glyph = cluster.glyphs().next();
            let c = text.get(at..).and_then(|rest| rest.chars().next());
            let (Some(glyph), Some(c)) = (glyph, c) else {
                continue;
            };
            let font = run.font();
            let varied = (run.normalized_coords().iter()).map(|coord| coord.to_bits());
            let shown = (c, standing.is_some());
            let key = (
                font.data.id(),
                font.index,
                varied.collect(),
                glyph.id,
                shown,
            );
            if known.len() >= MOST_SHAPES && !known.contains_key(&key) {
                known.clear();
            }
            let (class, shrink) = *known.entry(key).or_insert_with(|| {
                let coords: Vec<NormalizedCoord> = (run.normalized_coords().iter())
                    .map(|coord| NormalizedCoord::from_bits(coord.to_bits()))
                    .collect();
                let shape = |font: skrifa::FontRef<'_>| match &standing {
                    Some(standing) => {
                        let em = run.font_size();
                        let of_box = (
                            standing.height(glyph.id) / em,
                            standing.origin(glyph.id) / em,
                        );
                        shape_of(&font, &coords, glyph.id.into(), place.sort, Some(of_box))
                    }
                    None => shape_of(&font, &coords, glyph.id.into(), place.sort, None),
                };
                skrifa::FontRef::from_index(font.data.as_ref(), font.index)
                    .ok()
                    .and_then(|font| {
                        let unturned = standing.is_some() && is_unturned_colon(&font, c, glyph.id);
                        let (class, narrow) = shape(font)?;
                        Some((if unturned { Class::Other } else { class }, narrow))
                    })
                    .unwrap_or((Class::guess(c), 0.0))
            });
            place.class = class;
            place.shrink = shrink * run.font_size();
        }
    }
}

/// Whether `c` is a colon or a semicolon that `font` draws in a vertical line as in a horizontal one, not turned:
/// the space around it is beside it then
fn is_unturned_colon(font: &skrifa::FontRef<'_>, c: char, glyph: u32) -> bool {
    matches!(c, '\u{FF1A}' | '\u{FF1B}')
        && (font.charmap().map(c)).is_some_and(|flat| flat.to_u32() == glyph)
}

/// What the character is that `font` draws with `glyph`, and how much shorter its narrow form is (em). One
/// that stands upright in a vertical line has how high its box is and how far the origin is under the top
/// of that (em).
fn shape_of(
    font: &skrifa::FontRef<'_>,
    coords: &[NormalizedCoord],
    glyph: skrifa::GlyphId,
    sort: Sort,
    upright: Option<(f32, f32)>,
) -> Option<(Class, f32)> {
    let location = LocationRef::new(coords);
    let em = f32::from(font.head().ok()?.units_per_em());
    let advance = match upright {
        Some((height, _)) => height * em,
        None => (font.glyph_metrics(Size::unscaled(), location)).advance_width(glyph)?,
    };
    if advance < 0.9 * em {
        return Some(match sort {
            Sort::Opening => (Class::OpenNarrow, 0.0),
            Sort::Closing => (Class::CloseNarrow, 0.0),
            Sort::Point => (Class::Other, 0.0),
        });
    }
    let class = match sort {
        Sort::Opening => Class::Open,
        Sort::Closing => Class::Close,
        Sort::Point => {
            let mut ink = Ink {
                over: upright.map(|(_, origin)| origin * em),
                from: f32::INFINITY,
                to: f32::NEG_INFINITY,
            };
            let settings = DrawSettings::unhinted(Size::unscaled(), location);
            font.outline_glyphs()
                .get(glyph)?
                .draw(settings, &mut ink)
                .ok()?;
            let middle = (ink.from + ink.to) / 2.0 / advance;
            match () {
                () if ink.to <= advance / 2.0 => Class::Close,
                () if (middle - 0.5).abs() <= 0.1 => Class::Middle,
                () => Class::Other,
            }
        }
    };
    let narrow = narrow_form(font, glyph, upright.is_some()).unwrap_or(0.0);
    Some((class, narrow / em))
}

/// How much shorter `halt` makes `glyph`, or `vhal` one that is `upright` in a vertical line (font units)
pub(crate) fn narrow_form(
    font: &skrifa::FontRef<'_>,
    glyph: skrifa::GlyphId,
    upright: bool,
) -> Option<f32> {
    let gpos = font.gpos().ok()?;
    let features = gpos.feature_list().ok()?;
    let lookups = gpos.lookup_list().ok()?;
    let tag = skrifa::Tag::new(if upright { b"vhal" } else { b"halt" });
    let records = features.feature_records().iter();
    for record in records.filter(|record| record.feature_tag() == tag) {
        let Ok(feature) = record.feature(features.offset_data()) else {
            continue;
        };
        for index in feature.lookup_list_indices() {
            let lookup = lookups.lookups().get(usize::from(index.get()));
            let Ok(PositionSubtables::Single(tables)) =
                lookup.and_then(|lookup| lookup.subtables())
            else {
                continue;
            };
            for table in tables.iter().filter_map(Result::ok) {
                if let Some(advance) = advance_change(&table, glyph, upright) {
                    return Some(-f32::from(advance)).filter(|shrink| *shrink > 0.0);
                }
            }
        }
    }
    None
}

fn advance_change(table: &SinglePos<'_>, glyph: skrifa::GlyphId, upright: bool) -> Option<i16> {
    let value = match table {
        SinglePos::Format1(table) => {
            table.coverage().ok()?.get(glyph)?;
            table.value_record()
        }
        SinglePos::Format2(table) => {
            let nth = usize::try_from(table.coverage().ok()?.get(glyph)?).ok()?;
            table.value_records().get(nth).ok()?
        }
        _ => return None,
    };
    match upright {
        true => value.y_advance(),
        false => value.x_advance(),
    }
}

/// From where to where an outline goes across, or down when its origin is said to be that far under the top;
/// its control points included
struct Ink {
    over: Option<f32>,
    from: f32,
    to: f32,
}

impl Ink {
    fn add(&mut self, points: &[(f32, f32)]) {
        for (x, y) in points {
            let at = self.over.map_or(*x, |over| over - y);
            self.from = self.from.min(at);
            self.to = self.to.max(at);
        }
    }
}

impl OutlinePen for Ink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(&[(x, y)]);
    }

    fn line_to(&mut self, x: f32, y: f32) {
        self.add(&[(x, y)]);
    }

    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.add(&[(x1, y1), (x, y)]);
    }

    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.add(&[(x1, y1), (x2, y2), (x, y)]);
    }

    fn close(&mut self) {}
}

/// What is tried for the line being broken
#[derive(Clone, Copy, Debug, PartialEq)]
enum Stage {
    /// It is broken as wide as there is room
    Plain,
    /// It has the room for a closing bracket, this one of the marks, to end it when that is narrow
    Longer { room: f32, mark: usize },
    /// It ends where it does
    Settled,
}

/// Counts with the widths that brackets have at the edges of the lines being broken
pub(super) struct Lines<'a> {
    spacing: &'a Spacing,
    text: &'a str,
    /// Whether closing brackets may be narrow for a line to have room for them
    ends: bool,
    /// The breaker where the line starts
    start: BreakerState,
    stage: Stage,
    /// How long the line is at the marks met in it
    met: Vec<(usize, f32)>,
    /// The marks before the line
    passed: usize,
    /// Where the line starts, if all before it ended after so many characters
    at: Option<usize>,
    /// How much longer than in the text it is by what it starts with
    taken: f32,
    /// The place that is narrow at its end
    end: Option<usize>,
    found: Vec<usize>,
}

impl<'a> Lines<'a> {
    /// `None` when all is in the text as it is on the lines
    pub(super) fn new(spacing: &'a Spacing, text: &'a str, ends: bool) -> Option<Self> {
        let changes = |mark: Mark| match spacing.place(mark) {
            Some(place) => place.shrink > 0.0,
            None => spacing.trimmed(mark).is_some(),
        };
        let is_needed =
            !spacing.is_fitted() && spacing.marks.iter().any(|(_, mark)| changes(*mark));
        is_needed.then(|| Self {
            spacing,
            text,
            ends,
            start: BreakerState::default(),
            stage: Stage::Plain,
            met: Vec::new(),
            passed: 0,
            at: Some(0),
            taken: 0.0,
            end: None,
            found: Vec::new(),
        })
    }

    /// How much of the room of the line is taken by what it starts with
    pub(super) fn taken(&self) -> f32 {
        self.taken
    }

    /// The line starts, at the place and in the room the breaker has
    pub(super) fn start(&mut self, breaker: &BreakLines<'_, TextBrush>) {
        self.start.clone_from(breaker.state());
        self.stage = Stage::Plain;
        self.met.clear();
        self.end = None;
    }

    /// Notes the floated box the breaker met, if it is one of the marks
    pub(super) fn meets(&mut self, found: &FloatedBoxData) {
        if let Ok(mark) = (self.spacing.marks).binary_search_by_key(&found.index, |(nth, _)| *nth) {
            self.met.push((mark, found.advance));
        }
    }

    fn place(&self, mark: usize) -> Option<&'a Place> {
        self.spacing.place(self.spacing.marks.get(mark)?.1)
    }

    /// How much shorter the line can be for ending there
    fn shorter(&self, mark: usize) -> Option<f32> {
        self.spacing.trimmed(self.spacing.marks.get(mark)?.1)
    }

    /// Breaks the line again from its start, at most `room` long
    fn again(&mut self, breaker: &mut BreakLines<'_, TextBrush>, y: f64, room: f32) {
        let x = breaker.state().line_x();
        breaker.revert_to(self.start.clone());
        let state = breaker.state_mut();
        state.set_line_x(x);
        state.set_line_y(y);
        // (Parley refuses a line longer than the longest)
        state.set_layout_max_advance(state.layout_max_advance().max(room));
        state.set_line_max_advance(room);
        self.met.clear();
    }

    /// Whether the line is being tried longer, and is to end where it did instead: something was met that is
    /// not to be placed before that is known. The breaker is back at its start then
    #[cfg(feature = "floats")]
    pub(super) fn gives_up(&mut self, breaker: &mut BreakLines<'_, TextBrush>) -> bool {
        let Stage::Longer { room, .. } = self.stage else {
            return false;
        };
        self.stage = Stage::Settled;
        let y = breaker.state().line_y();
        self.again(breaker, y, room);
        true
    }

    /// Whether `line`, just broken, is to be broken again: the breaker is back at its start then
    pub(super) fn refuses(
        &mut self,
        breaker: &mut BreakLines<'_, TextBrush>,
        line: &LineBreakData,
    ) -> bool {
        let is_soft = matches!(line.reason, BreakReason::Regular | BreakReason::Emergency);
        match self.stage {
            Stage::Settled => false,
            Stage::Plain => {
                self.stage = Stage::Settled;
                if !self.ends || !is_soft {
                    return false;
                }
                let after = self.met.last().map_or(self.passed, |(mark, _)| mark + 1);
                let mut next = (after..self.spacing.marks.len())
                    .filter_map(|mark| Some((mark, self.shorter(mark)?)));
                let Some((mark, shrink)) = next.next() else {
                    return false;
                };
                let room = breaker.state().line_max_advance();
                self.stage = Stage::Longer { room, mark };
                self.again(breaker, line.line_y_start, room + shrink);
                true
            }
            Stage::Longer { room, mark } => {
                self.stage = Stage::Settled;
                let end = line.metrics.advance;
                let shrink = self.shorter(mark).unwrap_or(0.0);
                let ends_there =
                    (self.met.iter()).any(|(nth, at)| *nth == mark && (at - end).abs() < CLOSE);
                if ends_there
                    && (is_soft || line.reason == BreakReason::None)
                    && line.metrics.hanging_advance == 0.0
                    && line.metrics.indent + end - shrink <= room
                {
                    self.end = Some(mark);
                    let state = breaker.state_mut();
                    state.set_layout_max_advance(self.start.layout_max_advance());
                    state.set_line_max_advance(room);
                    return false;
                }
                self.again(breaker, line.line_y_start, room);
                true
            }
        }
    }

    /// How much shorter than it says the line just broken is by the bracket it ends with
    #[cfg(feature = "floats")]
    pub(super) fn trimmed(&self) -> f32 {
        self.end.and_then(|mark| self.shorter(mark)).unwrap_or(0.0)
    }

    /// The line ends: as `line` says, or after so many characters
    pub(super) fn end(&mut self, line: Option<&LineBreakData>, forced: Option<u32>) {
        if let Some(mark) = self.end.take()
            && let Some((_, Mark::Place(place))) = self.spacing.marks.get(mark)
        {
            self.found.push(*place);
        }
        self.taken = 0.0;
        let starts = match (line, forced) {
            (Some(line), _) => {
                self.at = None;
                let metrics = &line.metrics;
                let ends = [metrics.advance, metrics.advance - metrics.hanging_advance];
                let after = |at: f32| ends.iter().any(|end| (at - end).abs() < CLOSE);
                let in_line = |at: f32| at <= metrics.advance + CLOSE;
                let last = self.met.iter().rfind(|(_, at)| in_line(*at));
                self.passed = last.map_or(self.passed, |(mark, _)| mark + 1);
                let is_soft = matches!(line.reason, BreakReason::Regular | BreakReason::Emergency);
                last.filter(|(_, at)| is_soft && after(*at))
                    .and_then(|(mark, _)| self.place(*mark))
            }
            (None, Some(chars)) => {
                self.at = self.at.map(|at| end_of(self.text, at, chars));
                let at = self.at.unwrap_or(self.text.len());
                let is_before =
                    |(_, mark): &(usize, Mark)| self.spacing.at(*mark).is_some_and(|it| it < at);
                self.passed = self.spacing.marks.partition_point(is_before);
                let is_soft = !self.text[..at].ends_with('\n');
                (self.spacing.starts_at(self.text, at))
                    .filter(|_| is_soft)
                    .map(|(_, place)| place)
            }
            (None, None) => None,
        };
        self.taken = starts.map_or(0.0, Spacing::at_start);
    }

    /// The places that are narrow at the ends of the lines
    pub(super) fn found(self) -> Vec<usize> {
        self.found
    }
}

/// Where the `chars` characters of `text` from `at` on end
fn end_of(text: &str, at: usize, chars: u32) -> usize {
    let rest = text.get(at..).unwrap_or_default();
    let mut ends = rest.char_indices().map(|(at, c)| at + c.len_utf8());
    let last = usize::try_from(chars).unwrap_or(usize::MAX).max(1) - 1;
    at + ends.nth(last).unwrap_or(rest.len())
}

impl LayoutPassState<'_> {
    /// Before the lines of `text`, that of the inline root `node_id`, are broken: all in it is as wide as
    /// inside of a line
    pub(super) fn open_lines(&mut self, node_id: NodeId, text: &mut TextLayout) {
        let spacing = &mut text.spacing;
        if spacing.is_fitted() || !spacing.widened.is_empty() || text.hyphens.is_settled() {
            self.disturbances += 1;
            if let Some(unfitted) = text.unfitted.take() {
                let widths = text.content_widths;
                *text = *unfitted;
                text.content_widths = widths;
                text.generation = self.nodes.next_text_generation();
                return;
            }
            spacing.widened = Widened::default();
            text.spacing.at_edges.clear();
            text.spacing.closed.clear();
            text.hyphens.unsettle();
            self.build_again(node_id, text);
        }
    }

    /// Builds `text` again as `change` has it for the lines it is in, and keeps what it was before any such
    /// change
    pub(super) fn fit(
        &mut self,
        node_id: NodeId,
        text: &mut TextLayout,
        change: impl FnOnce(&mut TextLayout),
    ) {
        let unfitted = match text.unfitted.take() {
            Some(unfitted) => unfitted,
            None => Box::new(text.clone()),
        };
        change(text);
        // (the widths by the content are those of text that is not in lines)
        let widths = text.content_widths.take();
        self.build_again(node_id, text);
        text.content_widths = widths;
        text.unfitted = Some(unfitted);
    }

    /// Once the lines of `text` are broken, where `found` are narrow at their ends: how many characters
    /// they keep, when it was built again for what is at their edges
    pub(super) fn trim_lines(
        &mut self,
        node_id: NodeId,
        text: &mut TextLayout,
        found: &[usize],
        inputs: taffy::LayoutInput,
        (width, indent): (f32, (f32, IndentOptions)),
    ) -> Option<Vec<(usize, u32)>> {
        let spacing = &text.spacing;
        if spacing.places.is_empty() && spacing.gaps.is_empty() || spacing.is_fitted() {
            return None;
        }
        let mut at_edges = Vec::new();
        let mut closed = Vec::new();
        let mut forced = Vec::new();
        let mut was_soft = false;
        for (index, line) in text.layout.lines().enumerate() {
            let range = line.text_range();
            let is_soft = matches!(
                line.break_reason(),
                BreakReason::Regular | BreakReason::Emergency
            );
            if was_soft
                && let Some((nth, place)) = spacing.starts_at(&text.text, range.start)
                && Spacing::at_start(place) != 0.0
            {
                at_edges.push((nth, !place.built.narrow));
            }
            let last = spacing.places.partition_point(|place| place.at < range.end);
            if let Some(last) = last.checked_sub(1)
                && found.binary_search(&last).is_ok()
                && at_edges.last().is_none_or(|(nth, _)| *nth < last)
            {
                at_edges.push((last, true));
            }
            if is_soft {
                let gap = (spacing.gaps).partition_point(|gap| gap.range.end < range.end);
                let gap = spacing.gaps.get(gap).map(|gap| &gap.range);
                closed.extend(gap.filter(|gap| gap.end == range.end).map(|gap| gap.start));
                let chars = text.text[range].chars().count();
                forced.push((index, u32::try_from(chars).unwrap_or(u32::MAX)));
            }
            was_soft = is_soft;
        }
        if at_edges.is_empty() && closed.is_empty() {
            return None;
        }
        self.fit(node_id, text, |text| {
            (text.spacing.at_edges, text.spacing.closed) = (at_edges, closed);
        });
        let scale = self.viewport.scale();
        let known = (
            text.rtl_edges.as_deref(),
            &text.rubies,
            (&text.on_middle, &text.middles, &text.raised),
        );
        self.size_inline_boxes(&mut text.layout, known, inputs, scale);
        super::hyphens::hide(text);
        self.settle_tabs(node_id, text, Some(width + super::slack(scale)), indent);
        Some(forced)
    }
}

#[cfg(test)]
mod tests {
    use super::{Class, Sort};
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    fn page(css: &str, body: &str) -> BaseDocument {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/20px sans-serif }} #t {{ {css} }}</style>{body}"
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

    /// The lines of `#t`, with an apostrophe after what is half as wide as usual
    fn lines_of(doc: &BaseDocument) -> Vec<String> {
        let node = &doc.nodes[doc.get_element_by_id("t").unwrap()];
        let text = node.element_data().unwrap().inline_layout_data.as_ref();
        let text = text.unwrap();
        let mut lines = Vec::new();
        for line in text.layout.lines() {
            let mut shown = String::new();
            for cluster in line
                .runs()
                .flat_map(|run| run.clusters().collect::<Vec<_>>())
            {
                let own = &text.text[cluster.text_range()];
                shown.push_str(own.trim_end_matches('\n'));
                let is_place = own.chars().any(|c| Sort::of(c).is_some());
                if is_place && (cluster.advance() - 10.0).abs() < 0.1 {
                    shown.push('\'');
                }
            }
            lines.push(shown);
        }
        lines
    }

    fn lines(css: &str, content: &str) -> Vec<String> {
        lines_of(&page(css, &format!("<div id=t>{content}</div>")))
    }

    #[test]
    fn punctuation_beside_more_of_it_is_half_as_wide() {
        for (content, expected) in [
            ("国。」国", "国。'」国"),
            ("「「国", "「「'国"),
            ("国」「国", "国」「'国"),
            ("国」、国", "国」'、国"),
            ("（（国））", "（（'国）'）"),
            ("国）・（国", "国）'・（'国"),
            ("国」　国", "国」'　国"),
            ("国：（国", "国：（'国"),
            ("国）：国", "国）'：国"),
            // (it is drawn in the middle in this font)
            ("国：）国", "国：）国"),
            ("国（国）国", "国（国）国"),
            ("国） （国", "国） （国"),
            ("国）“国", "国）“国"),
            // elements are not there for it, and what comes after is known only later
            ("国<b>）</b><i>）</i>国", "国）'）国"),
            (
                "国<b style='padding: 1px'>）</b><i>（</i>国",
                "国\u{FFFC}）\u{FFFC}（'国",
            ),
        ] {
            assert_eq!(lines("", content), [expected], "{content}");
        }
        let content = "国。」国<b style='text-spacing-trim: normal'>。」国</b>";
        assert_eq!(
            lines("text-spacing-trim: space-all", content),
            ["国。」国。'」国"]
        );
        assert_eq!(
            lines("font-feature-settings: 'palt'", "国。」国"),
            ["国。」国"]
        );
        assert_eq!(
            lines("text-spacing-trim: trim-all", "国（国、国：国）国"),
            ["国（'国、'国：'国）'国"]
        );
    }

    #[test]
    fn a_closing_bracket_is_half_as_wide_for_a_line_to_have_room_for_it() {
        for (width, content, expected) in [
            (72, "国国国）国国国）", vec!["国国国）'", "国国国）'"]),
            (80, "国国国）国", vec!["国国国）", "国"]),
            (69, "国国国）国", vec!["国国", "国）国"]),
            (72, "国国国<b>）</b>「国", vec!["国国国）'", "「国"]),
            (89, "国国国））国国", vec!["国国国）'）'", "国国"]),
            // nothing else is, nor is one before a space or a line break
            (72, "国国国。国", vec!["国国", "国。国"]),
            (72, "国国国） 国", vec!["国国", "国） 国"]),
            (72, "国国国）<br>国", vec!["国国", "国）", "国"]),
        ] {
            let css = format!("width: {width}px");
            assert_eq!(lines(&css, content), expected, "{width} {content}");
            let css = format!("float: left; width: {width}px");
            assert_eq!(lines(&css, content), expected, "{width} {content}");
        }
    }

    #[test]
    fn an_opening_bracket_at_the_start_of_a_line_is_as_its_style_says() {
        let content = "（国国国（国国国）（国<br>（国";
        let of = |value: &str| lines(&format!("width: 80px; text-spacing-trim: {value}"), content);
        assert_eq!(of("space-all"), ["（国国国", "（国国", "国）（国", "（国"]);
        assert_eq!(of("normal"), ["（国国国", "（国国", "国）（'国", "（国"]);
        assert_eq!(
            of("space-first"),
            ["（国国国", "（'国国国）'", "（'国", "（国"]
        );
        assert_eq!(
            of("trim-start"),
            ["（'国国国", "（'国国国）'", "（'国", "（'国"]
        );
    }

    #[test]
    fn a_bracket_that_starts_a_line_has_its_width_whatever_was_before_it() {
        // narrow behind another one, which is no longer beside it
        let expected = ["国国国）", "（国国国", "国"];
        assert_eq!(lines("width: 80px", "国国国）（国国国国"), expected);
        assert_eq!(lines("width: 89px", "国国国）（国国国国"), expected);
        assert_eq!(
            lines("width: 90px", "国国国）（国国国国"),
            ["国国国）", "（国国国", "国"]
        );
    }

    #[test]
    fn lines_have_what_fits_when_they_change() {
        let mut doc = page("width: 72px", "<div id=t>国国国）国国国</div>");
        let id = doc.get_element_by_id("t").unwrap();
        assert_eq!(lines_of(&doc), ["国国国）'", "国国国"]);
        for (width, expected) in [
            ("200px", vec!["国国国）国国国"]),
            ("72px", vec!["国国国）'", "国国国"]),
            ("60px", vec!["国国", "国）国", "国国"]),
        ] {
            doc.mutate().set_style_property(id, "width", width);
            doc.resolve(0.0);
            assert_eq!(lines_of(&doc), expected, "{width}");
        }
        doc.mutate().set_style_property(id, "width", "72px");
        doc.mutate()
            .set_style_property(id, "text-spacing-trim", "space-all");
        doc.resolve(0.0);
        assert_eq!(lines_of(&doc), ["国国", "国）国", "国国"]);
    }

    #[test]
    fn boxes_are_as_wide_as_the_punctuation_in_them() {
        for (css, content, expected) in [
            ("width: max-content", "国。」国", 70.0),
            ("width: min-content", "国。」国", 50.0),
            // (at the edge of a line it is not by the content)
            ("width: min-content", "国）", 40.0),
        ] {
            let doc = page(css, &format!("<div id=t>{content}</div>"));
            let id = doc.get_element_by_id("t").unwrap();
            assert_eq!(doc.nodes[id].final_layout().size.width, expected, "{css}");
        }
    }

    #[test]
    fn characters_are_guessed_by_what_most_fonts_draw() {
        for (c, class) in [
            ('（', Class::Open),
            ('」', Class::Close),
            ('。', Class::Close),
            ('：', Class::Middle),
            ('・', Class::Middle),
            ('“', Class::OpenNarrow),
            (')', Class::CloseNarrow),
            ('国', Class::Other),
        ] {
            assert_eq!(Class::guess(c), class, "{c}");
        }
    }
}
