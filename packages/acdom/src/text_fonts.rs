//! acrender: what the fonts of a text have to do with how it is shown in each of them: the size
//! `font-size-adjust` gives it there, the features `font-variant-alternates` names for its family
//! (`@font-feature-values`) and those of its `@font-face`. Text in a font that is not the first of its
//! element is then a part with properties of its own (Parley knows one size and one list of features for
//! all fonts of a style).
use std::borrow::Cow;
use std::collections::HashMap;

use acss::ComputedStyle;
use acss::properties::keywords::FontVariantEmoji;
use acss::values::font_features::FontSizeAdjustOf;
use icu_properties::CodePointSetData;
use icu_properties::props::{Emoji, EmojiPresentation};
use parley::fontique::{QueryFont, QueryStatus};
use parley::{
    FontContext, FontFamily, FontFamilyName, FontFeature, FontFeatures, FontVariation,
    FontVariations, GenericFamily, LineHeight, StyleProperty, TreeBuilder,
};

use skrifa::raw::TableProvider as _;

use crate::NodeTree;
use crate::acss_to_parley;
use crate::font_metrics;
use crate::layout::inline::push_part;
use crate::layout::text_transform::is_mark;
use crate::node::{TextBrush, TextLayout};
use crate::small_caps::Caps;
use crate::traits::node_id::NodeId;
use crate::web_fonts::{FaceQuery, FaceSettings, WebFonts};

/// The variation selectors of emoji
const AS_TEXT: char = '\u{fe0e}';
const AS_EMOJI: char = '\u{fe0f}';
/// What makes a key of the digit before it
const KEYCAP: char = '\u{20e3}';

/// Whether `text` says of some of its characters whether they are emoji
pub(crate) fn selects_emoji(text: &str) -> bool {
    text.contains([AS_EMOJI, KEYCAP])
}

/// Whether glyphs of `font` may have colours of their own
fn has_colors(font: &skrifa::FontRef<'_>) -> bool {
    font.colr().is_ok() || font.sbix().is_ok() || font.cbdt().is_ok() || font.svg().is_ok()
}

/// More fonts than a text is looked for in, one by one
const MOST_FONTS: usize = 64;

/// How a style is shown in one font, where that is other than its values say
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FontUse {
    /// The font size, in px
    pub size: Option<f32>,
    /// What its `@font-face` has, which that of the style goes before
    pub face: FaceSettings,
    /// Those `font-variant-alternates` names
    pub alternates: Vec<FontFeature>,
}

static PLAIN: FontUse = FontUse {
    size: None,
    face: FaceSettings {
        features: Vec::new(),
        axes: Vec::new(),
        variations: Vec::new(),
        size: None,
    },
    alternates: Vec::new(),
};

/// How text of a style is shown
#[derive(Clone, Copy, Debug)]
pub(crate) struct Shown<'a> {
    pub caps: Caps,
    font: &'a FontUse,
    /// What goes before the families of the style, where it is not in the first font
    lead: Option<Lead<'a>>,
}

#[derive(Clone, Copy, Debug)]
enum Lead<'a> {
    Family(&'a str),
    Emoji,
    Symbols,
}

/// Where a part of a text is shown
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum Place {
    /// One of the fonts of its style
    Font(usize),
    /// The emoji of the system
    Emoji,
    /// A font of the system with characters that are emoji too, as text
    Symbols,
}

/// The families of the system which may have the characters that are emoji as text
const SYMBOLS: [&str; 6] = [
    "Apple Symbols",
    "Zapf Dingbats",
    "Lucida Grande",
    "Noto Sans Symbols 2",
    "Noto Sans Symbols2",
    "DejaVu Sans",
];

/// How a character that is an emoji is shown (<https://drafts.csswg.org/css-fonts-4/#font-variant-emoji-desc>)
#[derive(Clone, Copy, Debug, PartialEq)]
enum Presentation {
    Emoji,
    Text,
}

/// A font a text may be shown in
#[derive(Clone, Debug)]
struct Font {
    font: QueryFont,
    family: Box<str>,
    shown: FontUse,
    /// Whether its glyphs may have colours of their own
    is_colored: bool,
}

/// How text of one style is shown in its fonts
#[derive(Clone, Debug)]
pub(crate) struct Fonts {
    pub caps: Caps,
    /// None where all of them have it as the style says
    fonts: Vec<Font>,
    first: usize,
    emoji: FontVariantEmoji,
}

impl Shown<'static> {
    pub(crate) fn plain(caps: Caps) -> Self {
        Self {
            caps,
            font: &PLAIN,
            lead: None,
        }
    }
}

impl Shown<'_> {
    pub(crate) fn is_plain(&self) -> bool {
        self.caps == Caps::Own && *self.font == PLAIN && self.lead.is_none()
    }

    pub(crate) fn without_caps(self) -> Self {
        let caps = Caps::Own;
        Self { caps, ..self }
    }

    pub(crate) fn features_of_face(&self) -> &[FontFeature] {
        &self.font.face.features
    }

    pub(crate) fn alternates(&self) -> &[FontFeature] {
        &self.font.alternates
    }

    /// The font size of text styled `style`, in px
    pub(crate) fn size(&self, style: &ComputedStyle) -> f32 {
        (self.font.size).unwrap_or_else(|| acss_to_parley::font_size(style))
    }

    fn variations(&self, style: &ComputedStyle) -> Vec<FontVariation> {
        let size = self.size(style) * self.font.face.size.unwrap_or(1.0);
        variations_in(style, &self.font.face, size)
    }

    fn families(&self, style: &ComputedStyle) -> FontFamily<'static> {
        let named = |name: &str| FontFamilyName::Named(Cow::Owned(name.to_owned()));
        let mut families = match self.lead {
            None => Vec::new(),
            Some(Lead::Family(family)) => vec![named(family)],
            Some(Lead::Emoji) => vec![FontFamilyName::Generic(GenericFamily::Emoji)],
            Some(Lead::Symbols) => SYMBOLS.into_iter().map(named).collect(),
        };
        families.extend(acss_to_parley::font_families(style));
        FontFamily::List(Cow::Owned(families))
    }

    /// `text_style`, that of text styled `style`, as it is shown
    pub(crate) fn styled(
        self,
        text_style: parley::TextStyle<'static, 'static, TextBrush>,
        style: &ComputedStyle,
    ) -> parley::TextStyle<'static, 'static, TextBrush> {
        if self.is_plain() {
            return text_style;
        }
        let features = acss_to_parley::font_features(style, self);
        let mut out = parley::TextStyle {
            font_features: FontFeatures::List(Cow::Owned(features)),
            ..text_style
        };
        if self.lead.is_some() {
            out.font_family = self.families(style);
        }
        if *self.font != PLAIN || self.lead.is_some() {
            out.font_size = self.size(style);
            out.font_variations = FontVariations::List(Cow::Owned(self.variations(style)));
        }
        out
    }
}

/// Where the axes of a font are for text styled `style` of `size` in a face with `face`, each once
/// (<https://drafts.csswg.org/css-fonts-4/#apply-font-matching-variations>)
fn variations_in(style: &ComputedStyle, face: &FaceSettings, size: f32) -> Vec<FontVariation> {
    let of_style = acss_to_parley::font_variation_settings(style);
    let all = (face.axes.iter().copied())
        .chain(acss_to_parley::optical_size_at(style, size))
        .chain(face.variations.iter().copied())
        .chain(of_style);
    let mut out: Vec<FontVariation> = Vec::new();
    for axis in all {
        out.retain(|known| known.tag != axis.tag);
        out.push(axis);
    }
    out
}

/// Whether text styled `style` may be shown in other ways in some fonts than its values say
pub(crate) fn is_by_font(style: &ComputedStyle, web_fonts: &WebFonts) -> bool {
    *style.groups.font_size_adjust() != FontSizeAdjustOf::None
        || *style.groups.font_variant_alternates() != Default::default()
        || *style.groups.font_variant_emoji() != FontVariantEmoji::Normal
        || web_fonts.has_settings()
}

impl Fonts {
    /// Those of text styled `style`
    pub(crate) fn of(
        font_ctx: &mut FontContext,
        style: &ComputedStyle,
        web_fonts: &WebFonts,
    ) -> Self {
        Self::with(font_ctx, style, web_fonts, false)
    }

    /// The same for text in which characters may be asked for as emoji (`selects_emoji`)
    fn with(
        font_ctx: &mut FontContext,
        style: &ComputedStyle,
        web_fonts: &WebFonts,
        selects_emoji: bool,
    ) -> Self {
        let caps = Caps::of(font_ctx, style);
        let emoji = *style.groups.font_variant_emoji();
        let has_emoji = selects_emoji || emoji != FontVariantEmoji::Normal;
        let (fonts, first) = match has_emoji || is_by_font(style, web_fonts) {
            true => found(font_ctx, style, web_fonts, has_emoji),
            false => (Vec::new(), 0),
        };
        Self {
            caps,
            fonts,
            first,
            emoji,
        }
    }

    pub(crate) const fn plain() -> Self {
        Self {
            caps: Caps::Own,
            fonts: Vec::new(),
            first: 0,
            emoji: FontVariantEmoji::Normal,
        }
    }

    pub(crate) fn is_plain(&self) -> bool {
        self.fonts.is_empty() && self.caps == Caps::Own
    }

    /// As in its first font
    pub(crate) fn first(&self) -> Shown<'_> {
        self.shown(self.place_of_first())
    }

    pub(crate) fn place_of_first(&self) -> Place {
        Place::Font(self.first)
    }

    /// As in the font at `place`
    pub(crate) fn shown(&self, place: Place) -> Shown<'_> {
        let (font, lead) = match place {
            Place::Emoji => (None, Some(Lead::Emoji)),
            Place::Symbols => (None, Some(Lead::Symbols)),
            Place::Font(at) => {
                let font = self.fonts.get(at);
                let other = font.filter(|_| at != self.first);
                (font, other.map(|font| Lead::Family(&font.family)))
            }
        };
        Shown {
            caps: self.caps,
            font: font.map_or(&PLAIN, |font| &font.shown),
            lead,
        }
    }

    /// The parts of `text` and the places of the fonts they are in; that of the first where they are shown
    /// as in it
    pub(crate) fn split<'t>(&self, text: &'t str) -> Vec<(&'t str, Place)> {
        let first = self.first().font;
        let has_emoji = match self.emoji {
            FontVariantEmoji::Normal => {
                !self.fonts.is_empty() && text.contains([AS_TEXT, AS_EMOJI, KEYCAP])
            }
            FontVariantEmoji::Emoji => true,
            FontVariantEmoji::Text | FontVariantEmoji::Unicode => !text.is_ascii(),
        };
        if !has_emoji && self.fonts.iter().all(|font| font.shown == *first) {
            return vec![(text, self.place_of_first())];
        }
        self.pieces(text)
    }

    /// How the character `c`, before `next`, is shown, if it is an emoji
    fn presentation(&self, c: char, next: Option<char>) -> Option<Presentation> {
        let is_emoji = || CodePointSetData::new::<Emoji>().contains(c);
        match (next, self.emoji) {
            (Some(AS_EMOJI), _) => Some(Presentation::Emoji),
            (Some(AS_TEXT), _) => Some(Presentation::Text),
            (Some(KEYCAP), FontVariantEmoji::Emoji) => Some(Presentation::Emoji),
            (Some(KEYCAP), _) => Some(Presentation::Text),
            (Some('\u{200d}'), _) | (_, FontVariantEmoji::Normal) => None,
            (_, FontVariantEmoji::Emoji) => is_emoji().then_some(Presentation::Emoji),
            (_, FontVariantEmoji::Text) => is_emoji().then_some(Presentation::Text),
            (_, FontVariantEmoji::Unicode) => {
                is_emoji().then(
                    || match CodePointSetData::new::<EmojiPresentation>().contains(c) {
                        true => Presentation::Emoji,
                        false => Presentation::Text,
                    },
                )
            }
        }
    }

    /// Adds `text`, that of an element styled `style` on a screen of `scale`, with `push`, by the fonts it
    /// is shown in
    pub(crate) fn push(
        &self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (style, scale): (&ComputedStyle, f32),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str, Shown<'_>),
    ) {
        for (piece, place) in self.split(text) {
            let shown = self.shown(place);
            if shown.lead.is_none() {
                push(builder, piece, shown);
                continue;
            }
            let Place::Font(at) = place else {
                push_part(builder, &[StyleProperty::FontFamily(shown.families(style))]);
                push(builder, piece, shown);
                builder.pop_style_span();
                continue;
            };
            let font = &self.fonts[at];
            let features = acss_to_parley::font_features(style, shown);
            let line_height = self.line_height(font, style, scale);
            let properties = [
                StyleProperty::FontFamily(shown.families(style)),
                StyleProperty::FontSize(shown.size(style)),
                StyleProperty::LineHeight(line_height),
                StyleProperty::FontFeatures(FontFeatures::List(Cow::Owned(features))),
                StyleProperty::FontVariations(FontVariations::List(Cow::Owned(
                    shown.variations(style),
                ))),
            ];
            push_part(builder, &properties);
            push(builder, piece, shown);
            builder.pop_style_span();
        }
    }

    /// The line height of text in `font`: as with one font, but a line of a given height is as high with
    /// others in it (CSS 2 § 10.8.1)
    fn line_height(&self, font: &Font, style: &ComputedStyle, scale: f32) -> LineHeight {
        let Some(height) = acss_to_parley::line_height(style) else {
            return LineHeight::NORMAL;
        };
        let of = |font: &Font| {
            let shown = Shown {
                caps: Caps::Own,
                font: &font.shown,
                lead: None,
            };
            let size = shown.size(style) * scale;
            font_metrics::ascent_and_descent(&font.font, size, &shown.variations(style))
        };
        let Some(((ascent, descent), (its, under))) =
            (self.fonts.get(self.first).and_then(of)).zip(of(font))
        else {
            return LineHeight::Absolute(height);
        };
        let over = ((height * scale - ascent - descent) / 2.0).floor();
        let room = (ascent + over - its).min(height * scale - ascent - over - under);
        LineHeight::Absolute((its + under + 2.0 * room).max(0.0) / scale)
    }

    /// See [`Self::split`]
    fn pieces<'t>(&self, text: &'t str) -> Vec<(&'t str, Place)> {
        let first = self.first().font;
        let maps: Vec<_> = self.fonts.iter().map(|font| font.font.charmap()).collect();
        let with = |c: char, is_colored: Option<bool>, next: Option<char>| {
            // (line ends and tabs have no glyphs, and are white space of the font that has a space)
            let c = if c.is_control() { ' ' } else { c };
            let has = |(font, map): (&Font, &Option<parley::fontique::Charmap<'_>>), c: char| {
                is_colored.is_none_or(|is_colored| font.is_colored == is_colored)
                    && font.font.in_unicode_range(c)
                    && (map.as_ref())
                        .and_then(|map| map.map(c))
                        .is_some_and(|glyph| glyph != 0)
            };
            let has_key = |font: &(&Font, _)| next != Some(KEYCAP) || has(*font, KEYCAP);
            (self.fonts.iter().zip(&maps)).position(|font| has(font, c) && has_key(&font))
        };
        let place_of = |c: char, next: Option<char>| match self.presentation(c, next) {
            Some(Presentation::Emoji) => {
                with(c, Some(true), next).map_or(Place::Emoji, Place::Font)
            }
            Some(Presentation::Text) => {
                with(c, Some(false), next).map_or(Place::Symbols, Place::Font)
            }
            None => {
                let font = with(c, None, None).filter(|at| self.fonts[*at].shown != *first);
                Place::Font(font.unwrap_or(self.first))
            }
        };
        let mut pieces: Vec<(&str, Place)> = Vec::new();
        let (mut start, mut current, mut joined) = (0, self.place_of_first(), false);
        for (at, c) in text.char_indices() {
            let goes_on = at > 0 && (joined || c == '\u{200d}' || c.is_control() || is_mark(c));
            joined = c == '\u{200d}';
            if goes_on {
                continue;
            }
            let place = place_of(c, text[at + c.len_utf8()..].chars().next());
            if at > start && place != current {
                pieces.push((&text[start..at], current));
                start = at;
            }
            current = place;
        }
        if start < text.len() {
            pieces.push((&text[start..], current));
        }
        pieces
    }
}

/// How the text in the lines of a block is shown, where that is other than its styles say: with made
/// capitals, or in other ways in some of its fonts
#[derive(Clone, Debug, Default)]
pub(crate) struct FontsOfText {
    found: HashMap<TextBrush, (Fonts, OwnFont)>,
    pub scale: f32,
}

/// The first font of an element, in layout units: the runs of the capitals made for its text have it
/// smaller
#[derive(Clone, Copy, Debug, PartialEq)]
struct OwnFont {
    size: f32,
    ascent: f32,
    descent: f32,
}

impl FontsOfText {
    /// Those of the text of `elements`, and whether that asks for characters as emoji
    pub(crate) fn find(
        nodes: &NodeTree,
        elements: Vec<(NodeId, bool)>,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = HashMap::new();
        let mut selecting = std::collections::HashSet::new();
        for (id, selects_emoji) in elements {
            let brush = |first_line| TextBrush { id, first_line };
            let own = nodes[id].style().map(|style| (brush(false), style));
            let first = (nodes.first_line_style(id)).map(|style| (brush(true), style));
            for (brush, style) in own.into_iter().chain(first) {
                let is_new = selects_emoji && selecting.insert(brush);
                if found.contains_key(&brush) && !is_new {
                    continue;
                }
                let fonts = Fonts::with(font_ctx, style, &nodes.web_fonts, selects_emoji);
                if fonts.is_plain() {
                    continue;
                }
                let line = crate::font_metrics::text_line(font_ctx, style, scale);
                let font = OwnFont {
                    size: fonts.first().size(style) * scale,
                    ascent: line.ascent * scale,
                    descent: line.descent * scale,
                };
                found.insert(brush, (fonts, font));
            }
        }
        Self { found, scale }
    }

    pub(crate) fn of(&self, brush: TextBrush) -> &Fonts {
        static PLAIN: Fonts = Fonts::plain();
        self.found.get(&brush).map_or(&PLAIN, |(fonts, _)| fonts)
    }

    /// See [`TextLayout::font_height`]
    pub(crate) fn font_height(&self, run: &parley::GlyphRun<'_, TextBrush>) -> (f32, f32) {
        let of_run = || {
            let font = run.span_metrics();
            (font.ascent, font.descent)
        };
        let own = self.font_of(run);
        own.map_or_else(of_run, |font| (font.ascent, font.descent))
    }

    fn font_of(&self, run: &parley::GlyphRun<'_, TextBrush>) -> Option<&OwnFont> {
        self.font_with(run.style().brush)
    }

    fn font_with(&self, brush: TextBrush) -> Option<&OwnFont> {
        match self.found.is_empty() {
            true => None,
            false => self.found.get(&brush).map(|(_, font)| font),
        }
    }

    /// The font size (layout units) of text with `brush` in a run of `size`
    pub(crate) fn font_size(&self, brush: TextBrush, size: f32) -> f32 {
        self.font_with(brush).map_or(size, |font| font.size)
    }
}

impl TextLayout {
    /// The ascent and descent (layout units) of the first font of the element whose text `run` is,
    /// also where that is in capitals made smaller
    pub fn font_height(&self, run: &parley::GlyphRun<'_, TextBrush>) -> (f32, f32) {
        self.fonts.font_height(run)
    }

    /// The font size (layout units) of the element whose text `run` is
    pub fn font_size(&self, run: &parley::GlyphRun<'_, TextBrush>) -> f32 {
        self.fonts
            .font_size(run.style().brush, run.run().font_size())
    }
}

/// The fonts of text styled `style`, and the place of the first of them; none where all of them show it as
/// the style says
fn found(
    font_ctx: &mut FontContext,
    style: &ComputedStyle,
    web_fonts: &WebFonts,
    has_emoji: bool,
) -> (Vec<Font>, usize) {
    let mut fonts: Vec<QueryFont> = Vec::new();
    font_metrics::query_for(font_ctx, style).matches_with(|font| {
        let is_same = |known: &QueryFont| known.family == font.family;
        if font.charmap().is_some() && !fonts.iter().any(is_same) {
            fonts.push(font.clone());
        }
        match fonts.len() < MOST_FONTS {
            true => QueryStatus::Continue,
            false => QueryStatus::Stop,
        }
    });
    let asked = FaceQuery::of(style);
    let rules = web_fonts.rules();
    let alternates = style.groups.font_variant_alternates();
    let fonts: Vec<Font> = (fonts.into_iter())
        .map(|font| {
            let family = (font_ctx.collection.family_name(font.family.0)).unwrap_or_default();
            let family: Box<str> = family.into();
            let face = web_fonts.settings_of(&font, &asked).unwrap_or_default();
            let size = acss_to_parley::font_size(style) * face.size.unwrap_or(1.0);
            let variations = variations_in(style, &face, size);
            let named = rules.alternates(alternates, &family).into_iter();
            let shown = FontUse {
                size: font_metrics::adjusted_size(&font, style, &variations),
                face,
                alternates: named
                    .map(|(tag, value)| {
                        acss_to_parley::feature(&tag, u16::try_from(value).unwrap_or(u16::MAX))
                    })
                    .collect(),
            };
            let tables = skrifa::FontRef::from_index(font.blob.as_ref(), font.index);
            let is_colored = has_emoji && tables.is_ok_and(|font| has_colors(&font));
            Font {
                font,
                family,
                shown,
                is_colored,
            }
        })
        .collect();
    if !has_emoji && fonts.iter().all(|font| font.shown == PLAIN) {
        return (Vec::new(), 0);
    }
    let first = fonts
        .iter()
        .position(|font| font.font.in_unicode_range(' '));
    (fonts, first.unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;
    use Presentation::{Emoji, Text};

    fn told(emoji: FontVariantEmoji) -> [Option<Presentation>; 8] {
        let fonts = Fonts {
            emoji,
            ..Fonts::plain()
        };
        [
            ('a', None),
            ('\u{2764}', None),
            ('\u{1f600}', None),
            ('\u{2764}', Some(AS_EMOJI)),
            ('\u{1f600}', Some(AS_TEXT)),
            ('2', Some(KEYCAP)),
            ('2', Some(AS_EMOJI)),
            ('\u{1f469}', Some('\u{200d}')),
        ]
        .map(|(c, next)| fonts.presentation(c, next))
    }

    #[test]
    fn a_selector_goes_before_font_variant_emoji() {
        assert_eq!(
            told(FontVariantEmoji::Normal),
            [
                None,
                None,
                None,
                Some(Emoji),
                Some(Text),
                Some(Text),
                Some(Emoji),
                None
            ]
        );
        assert_eq!(
            told(FontVariantEmoji::Emoji),
            [
                None,
                Some(Emoji),
                Some(Emoji),
                Some(Emoji),
                Some(Text),
                Some(Emoji),
                Some(Emoji),
                None
            ]
        );
        assert_eq!(
            told(FontVariantEmoji::Text),
            [
                None,
                Some(Text),
                Some(Text),
                Some(Emoji),
                Some(Text),
                Some(Text),
                Some(Emoji),
                None
            ]
        );
        assert_eq!(
            told(FontVariantEmoji::Unicode),
            [
                None,
                Some(Text),
                Some(Emoji),
                Some(Emoji),
                Some(Text),
                Some(Text),
                Some(Emoji),
                None
            ]
        );
    }

    #[test]
    fn a_part_of_a_text_is_never_split_from_its_marks() {
        let css = "<style>p { font-variant-emoji: emoji }</style><p id=p>a</p>";
        let doc = crate::test_html::load(
            css,
            crate::DocumentConfig {
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..Default::default()
            },
        );
        let mut doc: crate::BaseDocument = doc;
        doc.resolve(0.0);
        let node = doc.get_element_by_id("p").unwrap();
        let style = doc.nodes[node].style().unwrap();
        let fonts = Fonts::of(
            &mut doc.font_ctx.lock().unwrap(),
            style,
            &doc.nodes.web_fonts,
        );
        let first = fonts.place_of_first();
        assert_eq!(
            fonts.split("a\u{2764}\u{fe0f}b\u{1f469}\u{200d}\u{1f680}2\u{20e3}"),
            [
                ("a", first),
                ("\u{2764}\u{fe0f}", Place::Emoji),
                ("b\u{1f469}\u{200d}\u{1f680}", first),
                ("2\u{20e3}", Place::Emoji)
            ]
        );
    }
}
