//! acrender: what the fonts of a text have to do with how it is shown in each of them: the size
//! `font-size-adjust` gives it there, the features `font-variant-alternates` names for its family
//! (`@font-feature-values`) and those of its `@font-face`. Text in a font that is not the first of its
//! element is then a part with properties of its own (Parley knows one size and one list of features for
//! all fonts of a style).
use crate::maps::HashMap;
use std::borrow::Cow;

use acss::ComputedStyle;
use acss::properties::keywords::FontVariantEmoji;
use acss::values::font_features::FontSizeAdjustOf;
use icu_properties::props::{Emoji, EmojiModifierBase, EmojiPresentation, Script};
use icu_properties::{CodePointMapData, CodePointSetData};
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

/// What a text has that is looked for in its fonts, character by character
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Asks {
    /// Some of its characters say whether they are emoji, or are in the system's font of emoji, which has a
    /// size of its own
    emoji: bool,
    /// There are symbols, for which the system picks fonts
    symbols: bool,
}

impl Asks {
    pub(crate) fn of(text: &str) -> Self {
        Self {
            emoji: has_emoji(text),
            symbols: crate::fonts::has_symbols(text),
        }
    }

    pub(crate) fn any(self) -> bool {
        self.emoji || self.symbols
    }

    pub(crate) fn and(self, other: Self) -> Self {
        Self {
            emoji: self.emoji || other.emoji,
            symbols: self.symbols || other.symbols,
        }
    }
}

/// Whether `c` is an emoji on its own and those of the system have sizes of their own (`fonts::emoji_size`).
/// As in Chrome the hands and the people a skin tone may go with are, too
fn is_sized_emoji(c: char) -> bool {
    crate::fonts::EMOJI.is_some()
        && match c {
            '\u{231a}'..='\u{2bff}' => {
                CodePointSetData::new::<EmojiPresentation>().contains(c)
                    || CodePointSetData::new::<EmojiModifierBase>().contains(c)
            }
            '\u{1f000}'..='\u{1faff}' => CodePointSetData::new::<Emoji>().contains(c),
            _ => false,
        }
}

/// Whether some of `text` may be in the system's font of emoji for another reason than that the fonts of its
/// style lack it, or with a size of its own
fn has_emoji(text: &str) -> bool {
    !text.is_ascii() && text.contains(|c| matches!(c, AS_EMOJI | KEYCAP) || is_sized_emoji(c))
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
    /// Whether that is the font whose emoji have sizes of their own (`fonts::emoji_size`)
    is_emoji: bool,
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
    /// The family of the system a symbol is in that none of the fonts of its style have
    System(&'static str),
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
    /// The language of the text, where there are symbols in it that the system may pick fonts for
    symbols: Option<Box<str>>,
}

impl Font {
    /// Its ascent and descent at `size` device pixels for text styled `style`, in whole ones
    fn height(&self, size: f32, style: &ComputedStyle) -> Option<(f32, f32)> {
        let shown = Shown {
            caps: Caps::Own,
            font: &self.shown,
            lead: None,
            is_emoji: false,
        };
        font_metrics::ascent_and_descent(&self.font, size, &shown.variations(style))
    }
}

impl Shown<'static> {
    pub(crate) fn plain(caps: Caps) -> Self {
        Self {
            caps,
            font: &PLAIN,
            lead: None,
            is_emoji: false,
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

    /// The font size of text styled `style` on a screen of `scale`, and what goes between its characters
    /// besides the style's
    fn size_on(&self, scale: f32, style: &ComputedStyle) -> (f32, f32) {
        let size = self.size(style);
        if !self.is_emoji {
            return (size, 0.0);
        }
        let shown = crate::fonts::emoji_size(size * scale);
        (shown / scale, (shown.round() - shown) / scale)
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

    /// The same in fonts for a screen of `scale`
    pub(crate) fn styled_at(
        self,
        scale: f32,
        text_style: parley::TextStyle<'static, 'static, TextBrush>,
        style: &ComputedStyle,
    ) -> parley::TextStyle<'static, 'static, TextBrush> {
        let mut out = self.styled(text_style, style);
        if self.is_emoji {
            let (size, spacing) = self.size_on(scale, style);
            out.font_size = size;
            out.letter_spacing += spacing;
        }
        crate::fonts::for_scale(&mut out, scale);
        out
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
        Self::with(font_ctx, style, web_fonts, (Asks::default(), None))
    }

    /// The same for text that asks for that, in `language`
    pub(crate) fn with(
        font_ctx: &mut FontContext,
        style: &ComputedStyle,
        web_fonts: &WebFonts,
        (asks, language): (Asks, Option<&str>),
    ) -> Self {
        let caps = Caps::of(font_ctx, style);
        let emoji = *style.groups.font_variant_emoji();
        let has_emoji = asks.emoji || emoji != FontVariantEmoji::Normal;
        let looks = has_emoji || asks.symbols;
        let (fonts, first) = match looks || is_by_font(style, web_fonts) {
            true => found(font_ctx, style, web_fonts, (has_emoji, looks)),
            false => (Vec::new(), 0),
        };
        Self {
            caps,
            fonts,
            first,
            emoji,
            symbols: (asks.symbols).then(|| language.unwrap_or_default().into()),
        }
    }

    pub(crate) const fn plain() -> Self {
        Self {
            caps: Caps::Own,
            fonts: Vec::new(),
            first: 0,
            emoji: FontVariantEmoji::Normal,
            symbols: None,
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
            Place::System(family) => (None, Some(Lead::Family(family))),
            Place::Font(at) => {
                let font = self.fonts.get(at);
                let other = font.filter(|_| at != self.first);
                (font, other.map(|font| Lead::Family(&font.family)))
            }
        };
        let family = match place {
            Place::Emoji => crate::fonts::EMOJI,
            Place::Symbols => None,
            Place::System(family) => Some(family),
            Place::Font(_) => font.map(|font| &*font.family),
        };
        Shown {
            caps: self.caps,
            is_emoji: family.is_some() && family == crate::fonts::EMOJI,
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
                !self.fonts.is_empty() && (text.contains(AS_TEXT) || has_emoji(text))
            }
            FontVariantEmoji::Emoji => true,
            FontVariantEmoji::Text | FontVariantEmoji::Unicode => !text.is_ascii(),
        };
        let has_symbols = self.symbols.is_some() && crate::fonts::has_symbols(text);
        let one = || self.fonts.iter().all(|font| font.shown == *first);
        if !has_emoji && !has_symbols && one() {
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
            let (size, spacing) = shown.size_on(scale, style);
            let font = match place {
                Place::Font(at) => Some(&self.fonts[at]),
                _ => None,
            };
            let family = match place {
                Place::System(family) => Some(family),
                Place::Emoji => crate::fonts::EMOJI,
                _ => None,
            };
            let of_system = |family| crate::fonts::height_of(family, size * scale);
            let height = (family.and_then(of_system))
                .or_else(|| font.and_then(|font| font.height(size * scale, style)));
            let line_height = self.line_height(height, style, scale);
            let spacing = acss_to_parley::letter_spacing(style) + spacing;
            if font.is_none() {
                let families = shown.families(style);
                let families = crate::fonts::families_for(families, size * scale);
                let properties = [
                    StyleProperty::FontFamily(families),
                    StyleProperty::FontSize(size),
                    StyleProperty::LetterSpacing(spacing),
                    StyleProperty::LineHeight(line_height),
                ];
                push_part(builder, &properties);
                push(builder, piece, shown);
                builder.pop_style_span();
                continue;
            }
            let features = acss_to_parley::font_features(style, shown);
            let properties = [
                StyleProperty::FontFamily(shown.families(style)),
                StyleProperty::FontSize(size),
                StyleProperty::LetterSpacing(spacing),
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

    /// The line height of text in a font whose ascent and descent are `its`: as with one font, but a line
    /// of a given height is as high with others in it (CSS 2 § 10.8.1)
    fn line_height(
        &self,
        its: Option<(f32, f32)>,
        style: &ComputedStyle,
        scale: f32,
    ) -> LineHeight {
        let Some(height) = acss_to_parley::line_height(style, scale) else {
            return LineHeight::NORMAL;
        };
        let first = self.fonts.get(self.first);
        let size = self.first().size(style) * scale;
        let Some(((ascent, descent), (its, under))) =
            first.and_then(|font| font.height(size, style)).zip(its)
        else {
            return LineHeight::Absolute(height);
        };
        let over = ((height * scale - ascent - descent) / 2.0).floor();
        let room = (ascent + over - its).min(height * scale - ascent - over - under);
        LineHeight::Absolute((its + under + 2.0 * room).max(0.0) / scale)
    }

    /// The families the system picks for the symbols in `text` that no font of its style `has`, by where
    /// they are. It picks them for runs of one script, which emoji are in none of (`symbol_families`)
    fn picked(&self, text: &str, has: impl Fn(char) -> bool) -> HashMap<usize, &'static str> {
        let mut out = HashMap::default();
        let (Some(language), Some(base)) = (&self.symbols, self.fonts.get(self.first)) else {
            return out;
        };
        if !crate::fonts::has_symbols(text) {
            return out;
        }
        // (the name of the family may be followed by which of its ascents it is)
        let base = base.family.split('\u{1}').next().unwrap_or_default();
        let mut run: Vec<(usize, char)> = Vec::new();
        let mut end = |run: &mut Vec<(usize, char)>| {
            if run.iter().any(|(_, c)| crate::fonts::is_symbol(*c)) {
                let mut missing: Vec<char> = Vec::new();
                for (_, c) in run.iter() {
                    if !missing.contains(c) {
                        missing.push(*c);
                    }
                }
                let families = crate::fonts::symbol_families(base, Some(language), &missing);
                for (at, c) in run.iter().filter(|(_, c)| crate::fonts::is_symbol(*c)) {
                    let found = missing.iter().position(|known| known == c);
                    out.extend(found.and_then(|found| Some((*at, families[found]?))));
                }
            }
            run.clear();
        };
        let scripts = CodePointMapData::<Script>::new();
        let mut script = None;
        for (at, c) in text.char_indices() {
            if CodePointSetData::new::<EmojiPresentation>().contains(c) || is_sized_emoji(c) {
                end(&mut run);
                continue;
            }
            let own = Some(scripts.get(c));
            if !matches!(own, Some(Script::Common | Script::Inherited)) && own != script {
                if script.is_some() {
                    end(&mut run);
                }
                script = own;
            }
            if !c.is_control() && !is_mark(c) && !has(c) {
                run.push((at, c));
            }
        }
        end(&mut run);
        out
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
        let has = |c| with(c, None, None).is_some();
        let picked = self.picked(text, has);
        let place_of = |at: usize, c: char, next: Option<char>| match self.presentation(c, next) {
            Some(Presentation::Emoji) => {
                with(c, Some(true), next).map_or(Place::Emoji, Place::Font)
            }
            Some(Presentation::Text) => {
                with(c, Some(false), next).map_or(Place::Symbols, Place::Font)
            }
            None => {
                if let Some(family) = picked.get(&at) {
                    return Place::System(family);
                }
                let font = with(c, None, None);
                if font.is_none() && is_sized_emoji(c) {
                    return Place::Emoji;
                }
                let is_other = |font: &Font| {
                    font.shown != *first || Some(&*font.family) == crate::fonts::EMOJI
                };
                let font = font.filter(|at| is_other(&self.fonts[*at]));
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
            let place = place_of(at, c, text[at + c.len_utf8()..].chars().next());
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
    /// Those of the text of `elements`, and what that asks for
    pub(crate) fn find(
        nodes: &NodeTree,
        elements: Vec<(NodeId, Asks)>,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = HashMap::default();
        // (what all the texts of an element ask for)
        let mut asked: HashMap<NodeId, Asks> = HashMap::default();
        for (id, asks) in &elements {
            let known = asked.entry(*id).or_default();
            *known = known.and(*asks);
        }
        for (id, _) in elements {
            let asks = asked.get(&id).copied().unwrap_or_default();
            let brush = |first_line| TextBrush { id, first_line };
            let own = nodes[id].style().map(|style| (brush(false), style));
            let first = (nodes.first_line_style(id)).map(|style| (brush(true), style));
            for (brush, style) in own.into_iter().chain(first) {
                if found.contains_key(&brush) {
                    continue;
                }
                let asked = (asks, nodes[id].language());
                let fonts = Fonts::with(font_ctx, style, &nodes.web_fonts, asked);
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
    (has_emoji, looks): (bool, bool),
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
    if !looks && fonts.iter().all(|font| font.shown == PLAIN) {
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
        let people = match is_sized_emoji('\u{1f469}') {
            true => vec![
                ("b", first),
                ("\u{1f469}\u{200d}\u{1f680}", Place::Emoji),
                ("c", first),
            ],
            false => vec![("b\u{1f469}\u{200d}\u{1f680}c", first)],
        };
        assert_eq!(
            fonts.split("a\u{2764}\u{fe0f}b\u{1f469}\u{200d}\u{1f680}c2\u{20e3}"),
            [
                &[("a", first), ("\u{2764}\u{fe0f}", Place::Emoji)],
                &*people,
                &[("2\u{20e3}", Place::Emoji)],
            ]
            .concat()
        );
    }

    /// By the fonts Chrome 159 has them in (`CSS.getPlatformFontsForNode`): Core Text's for the first of
    /// them, which goes on for all it has
    #[cfg(all(target_os = "macos", feature = "system-fonts"))]
    #[test]
    fn small_emoji_are_larger_than_the_text() {
        let size = |size: f32, scale: f32| {
            let css = format!("<style>p {{ font: {size}px Arial; width: max-content }}</style>");
            let html = css + "<p id=p>\u{1f600}</p>";
            let config = crate::DocumentConfig {
                viewport: Some(crate::traits::shell::Viewport::new(
                    800,
                    600,
                    scale,
                    crate::traits::shell::ColorScheme::Light,
                )),
                ..Default::default()
            };
            let mut doc = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            let id = doc.get_element_by_id("p").unwrap();
            let size = doc.nodes[id].unrounded_layout().size;
            (size.width, size.height)
        };
        assert_eq!(size(16.0, 1.0), (20.0, 26.0));
        assert_eq!(size(14.0, 1.0), (18.0, 23.0));
        assert_eq!(size(20.0, 1.0), (22.0, 29.0));
        assert_eq!(size(32.0, 1.0), (32.0, 42.0));
        assert_eq!(size(16.0, 2.0), (16.0, 21.0));
        assert_eq!(size(10.0, 2.0), (11.0, 14.5));
    }

    #[cfg(all(target_os = "macos", feature = "system-fonts"))]
    #[test]
    fn symbols_are_in_the_fonts_the_system_picks() {
        let css = "<style>p { font: 16px Arial }</style><p id=p>\u{2714}</p>";
        let mut doc = crate::test_html::load(css, crate::DocumentConfig::default());
        doc.resolve(0.0);
        let node = doc.get_element_by_id("p").unwrap();
        let style = doc.nodes[node].style().unwrap();
        let places = |text: &str| {
            let fonts = Fonts::with(
                &mut doc.font_ctx.lock().unwrap(),
                style,
                &doc.nodes.web_fonts,
                (Asks::of(text), None),
            );
            let first = fonts.place_of_first();
            let places = fonts.split(text).into_iter();
            places
                .map(|(text, place)| match place {
                    Place::System(family) => (text.to_owned(), family),
                    place => {
                        assert_eq!(place, first);
                        (text.to_owned(), "")
                    }
                })
                .collect::<Vec<_>>()
        };
        let of = |text: &str, family| (text.to_owned(), family);
        assert_eq!(
            places("a \u{2714} b\u{2192}"),
            [
                of("a ", ""),
                of("\u{2714}", "Zapf Dingbats"),
                of(" b\u{2192}", "")
            ]
        );
        assert_eq!(places("\u{2716}"), [of("\u{2716}", "Zapf Dingbats")]);
        assert_eq!(
            places("\u{2699}\u{2716}"),
            [of("\u{2699}\u{2716}", "Menlo")]
        );
    }
}
