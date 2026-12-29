//! acrender: `font-variant-caps` in a font that has no glyphs for it. As Chrome 159 does, the letters
//! that would be small capitals are capitals at 0.7 times the font size then, and petite capitals are
//! small ones where the font has those.
use std::borrow::Cow;
use std::collections::HashMap;

use acss::ComputedStyle;
use acss::properties::keywords::{FontSynthesisSmallCaps, FontVariantCaps};
use parley::{FontContext, LineHeight, StyleProperty, TreeBuilder};
use skrifa::raw::TableProvider as _;

use crate::NodeTree;
use crate::acss_to_parley;
use crate::layout::inline::push_part;
use crate::layout::text_transform::{is_mark, upper_case};
use crate::node::{TextBrush, TextLayout};
use crate::traits::node_id::NodeId;

/// The size of made small capitals, of the font size
const SMALL: f32 = 0.7;

/// How text has the capitals its `font-variant-caps` asks for
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub(crate) enum Caps {
    /// The font has them, or there is nothing to have
    #[default]
    Own,
    /// The font has small capitals in the place of petite ones, or of `unicase`'s capitals
    Small,
    /// They are made of its capitals
    Made(Made),
}

/// What small capitals are made of
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Made {
    /// The lower case letters
    Lower,
    /// All the text
    All,
    /// All but the lower case letters
    Upper,
}

/// The capitals of the text with `font-variant-caps` in the lines of a block, where its font has none
/// as asked for
#[derive(Clone, Debug, Default)]
pub(crate) struct CapsOfText {
    found: HashMap<TextBrush, (Caps, OwnFont)>,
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

impl CapsOfText {
    /// Those of the text of `elements`
    pub(crate) fn find(
        nodes: &NodeTree,
        elements: Vec<NodeId>,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = HashMap::new();
        for id in elements {
            let brush = |first_line| TextBrush { id, first_line };
            let own = nodes[id].style().map(|style| (brush(false), style));
            let first = (nodes.first_line_style(id)).map(|style| (brush(true), style));
            for (brush, style) in own.into_iter().chain(first) {
                if found.contains_key(&brush) {
                    continue;
                }
                let caps = Caps::of(font_ctx, style);
                if caps == Caps::Own {
                    continue;
                }
                let line = crate::font_metrics::text_line(font_ctx, style, scale);
                let font = OwnFont {
                    size: acss_to_parley::font_size(style) * scale,
                    ascent: line.ascent * scale,
                    descent: line.descent * scale,
                };
                found.insert(brush, (caps, font));
            }
        }
        Self { found, scale }
    }

    pub(crate) fn of(&self, brush: TextBrush) -> Caps {
        self.found.get(&brush).map_or(Caps::Own, |(caps, _)| *caps)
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
        self.caps.font_height(run)
    }

    /// The font size (layout units) of the element whose text `run` is
    pub fn font_size(&self, run: &parley::GlyphRun<'_, TextBrush>) -> f32 {
        self.caps
            .font_size(run.style().brush, run.run().font_size())
    }
}

/// A piece of text in one size
pub(crate) struct Piece<'a> {
    pub text: Cow<'a, str>,
    pub is_small: bool,
}

impl Caps {
    /// Those of text styled `style`, by its first font
    pub(crate) fn of(font_ctx: &mut FontContext, style: &ComputedStyle) -> Self {
        let asked = *style.groups.font_variant_caps();
        if matches!(
            asked,
            FontVariantCaps::Normal | FontVariantCaps::TitlingCaps
        ) {
            return Self::Own;
        }
        let font = crate::font_metrics::query_for(font_ctx, style).first_available_font();
        let Some(font) = font else {
            return Self::Own;
        };
        let Ok(font) = skrifa::FontRef::from_index(font.blob.as_ref(), font.index) else {
            return Self::Own;
        };
        let refused = *style.groups.font_synthesis_small_caps() == FontSynthesisSmallCaps::None;
        let has = |tags: &[&[u8; 4]]| tags.iter().all(|tag| has_feature(&font, tag));
        let or_small = |own: &[&[u8; 4]], small: &[&[u8; 4]], made| match has(own) {
            true => Self::Own,
            false if has(small) => Self::Small,
            false if refused => Self::Own,
            false => Self::Made(made),
        };
        match asked {
            FontVariantCaps::Normal | FontVariantCaps::TitlingCaps => Self::Own,
            FontVariantCaps::SmallCaps => or_small(&[b"smcp"], &[b"smcp"], Made::Lower),
            FontVariantCaps::AllSmallCaps => {
                or_small(&[b"smcp", b"c2sc"], &[b"smcp", b"c2sc"], Made::All)
            }
            FontVariantCaps::PetiteCaps => or_small(&[b"pcap"], &[b"smcp"], Made::Lower),
            FontVariantCaps::AllPetiteCaps => {
                or_small(&[b"pcap", b"c2pc"], &[b"smcp", b"c2sc"], Made::All)
            }
            FontVariantCaps::Unicase => or_small(&[b"unic"], &[b"c2sc"], Made::Upper),
        }
    }

    /// The features of the font that show what `asked` for
    pub(crate) fn features(self, asked: FontVariantCaps) -> &'static [&'static [u8; 4]] {
        use FontVariantCaps as C;
        match (self, asked) {
            (Self::Made(_), _) | (_, C::Normal) => &[],
            (_, C::SmallCaps) | (Self::Small, C::PetiteCaps) => &[b"smcp"],
            (_, C::AllSmallCaps) | (Self::Small, C::AllPetiteCaps) => &[b"c2sc", b"smcp"],
            (Self::Small, C::Unicase) => &[b"c2sc"],
            (Self::Own, C::PetiteCaps) => &[b"pcap"],
            (Self::Own, C::AllPetiteCaps) => &[b"c2pc", b"pcap"],
            (Self::Own, C::Unicase) => &[b"unic"],
            (_, C::TitlingCaps) => &[b"titl"],
        }
    }

    /// `text_style`, that of text styled `style`, with these capitals
    pub(crate) fn styled(
        self,
        text_style: parley::TextStyle<'static, 'static, TextBrush>,
        style: &ComputedStyle,
    ) -> parley::TextStyle<'static, 'static, TextBrush> {
        if self == Self::Own {
            return text_style;
        }
        let features = acss_to_parley::font_features(style, self);
        parley::TextStyle {
            font_features: parley::FontFeatures::List(Cow::Owned(features)),
            ..text_style
        }
    }

    /// The pieces of `text`, in language `lang`, each of one size. They are shaped apart from each other,
    /// as Chrome does where the font has not what is asked for
    pub(crate) fn pieces<'a>(
        self,
        text: &'a str,
        lang: Option<&'a str>,
    ) -> impl Iterator<Item = Piece<'a>> {
        let mut rest = text;
        std::iter::from_fn(move || {
            if rest.is_empty() {
                return None;
            }
            if self == Self::Own {
                let text = Cow::Borrowed(std::mem::take(&mut rest));
                let is_small = false;
                return Some(Piece { text, is_small });
            }
            let (piece, is_lower) = next_piece(&mut rest);
            Some(match (self, is_lower) {
                (Self::Made(Made::Lower | Made::All), true) => Piece {
                    text: Cow::Owned(upper_case(piece, lang)),
                    is_small: true,
                },
                (caps, is_lower) => Piece {
                    text: Cow::Borrowed(piece),
                    is_small: !is_lower && matches!(caps, Self::Made(Made::All | Made::Upper)),
                },
            })
        })
    }

    /// Adds `text`, that of an element styled `style` in language `lang`, with `push`, for a screen of
    /// `scale`
    pub(crate) fn push(
        self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (style, lang, scale): (&ComputedStyle, Option<&str>, f32),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        for (nth, piece) in self.pieces(text, lang).enumerate() {
            if nth > 0 {
                builder.push_shaping_split();
            }
            if !piece.is_small {
                push(builder, &piece.text);
                continue;
            }
            let (size, line_height) = small(style, scale);
            let properties = [
                StyleProperty::FontSize(size),
                StyleProperty::LineHeight(line_height),
            ];
            push_part(builder, &properties);
            push(builder, &piece.text);
            builder.pop_style_span();
        }
    }
}

/// The font size of made small capitals in text styled `style`, whole pixels on a screen of `scale`, and
/// a line height that keeps them inside of the box of that text
pub(crate) fn small(style: &ComputedStyle, scale: f32) -> (f32, LineHeight) {
    let size = acss_to_parley::font_size(style);
    let line_height = match acss_to_parley::line_height(style) {
        None => LineHeight::NORMAL,
        Some(height) => LineHeight::Absolute(height - size / 2.0),
    };
    ((size * SMALL * scale).round() / scale, line_height)
}

/// Takes the letters that have capitals, or what comes before the next one, off the start of `rest`,
/// and whether it is the former. A mark is with what it is on
fn next_piece<'a>(rest: &mut &'a str) -> (&'a str, bool) {
    let mut kind = None;
    let end = rest.char_indices().find_map(|(at, c)| {
        if kind.is_some() && is_mark(c) {
            return None;
        }
        let is_lower = has_capital(c);
        (*kind.get_or_insert(is_lower) != is_lower).then_some(at)
    });
    let (piece, after) = rest.split_at(end.unwrap_or(rest.len()));
    *rest = after;
    (piece, kind == Some(true))
}

fn has_capital(c: char) -> bool {
    match c.is_ascii() {
        true => c.is_ascii_lowercase(),
        false => !c.to_uppercase().eq([c]),
    }
}

/// Whether `font` has the OpenType feature `tag`, or what Apple's tables have for it where the font
/// has only those
fn has_feature(font: &skrifa::FontRef<'_>, tag: &[u8; 4]) -> bool {
    match font.gsub() {
        Ok(gsub) => (gsub.feature_list())
            .is_ok_and(|list| (list.feature_records().iter()).any(|r| r.feature_tag() == *tag)),
        Err(_) => has_apple_feature(font, tag),
    }
}

/// The same of the `feat` table: the types 37 and 38 have small (1) and petite (2) capitals for
/// lower case letters and for capitals, and the old type 3 has small capitals (3)
fn has_apple_feature(font: &skrifa::FontRef<'_>, tag: &[u8; 4]) -> bool {
    let wanted: &[(u16, u16)] = match tag {
        b"smcp" => &[(37, 1), (3, 3)],
        b"c2sc" => &[(38, 1)],
        b"pcap" => &[(37, 2)],
        b"c2pc" => &[(38, 2)],
        _ => &[],
    };
    if wanted.is_empty() || font.table_data(skrifa::Tag::new(b"morx")).is_none() {
        return false;
    }
    let Some(feat) = font.table_data(skrifa::Tag::new(b"feat")) else {
        return false;
    };
    let feat = feat.as_bytes();
    let short = |at: usize| Some(u16::from_be_bytes(*feat.get(at..)?.first_chunk()?));
    let long = |at: usize| Some(u32::from_be_bytes(*feat.get(at..)?.first_chunk()?));
    let settings_of = |record: usize| {
        let count = usize::from(short(record + 2)?);
        let start = usize::try_from(long(record + 4)?).ok()?;
        Some((0..count).filter_map(move |nth| short(start.checked_add(nth * 4)?)))
    };
    (0..usize::from(short(4).unwrap_or(0))).any(|nth| {
        let record = 12 + nth * 12;
        let Some(kind) = short(record) else {
            return false;
        };
        (wanted.iter().filter(|(wanted, _)| *wanted == kind)).any(|(_, setting)| {
            settings_of(record).is_some_and(|mut settings| settings.any(|s| s == *setting))
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    /// A character is 12px wide, a made small capital 8.4px. The font has no small capitals
    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            font_ctx: Some(test_html::go_mono_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let html = format!("<style>body {{ margin: 0; font: 20px/40px monospace }}</style>{html}");
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The width and the height of the element `x` with `css`, and the text its glyphs show
    fn shown(css: &str, text: &str) -> (f64, f64) {
        let doc = load(&format!(
            "<p><b id=x style='font-weight: 400; {css}'>{text}</b>"
        ));
        let rect = doc.get_client_bounding_rect(doc.get_element_by_id("x").unwrap());
        let rect = rect.unwrap();
        ((rect.width * 10.0).round() / 10.0, rect.height)
    }

    #[test]
    fn letters_are_small_capitals_where_the_font_has_none() {
        let caps = |caps: &str, text: &str| shown(&format!("font-variant-caps: {caps}"), text);
        assert_eq!(caps("normal", "tT, t"), (60.0, 23.0));
        assert_eq!(caps("small-caps", "tT, t"), (52.8, 23.0));
        assert_eq!(caps("petite-caps", "tT, t"), (52.8, 23.0));
        assert_eq!(caps("all-small-caps", "tT, t"), (42.0, 23.0));
        assert_eq!(caps("all-petite-caps", "tT, t"), (42.0, 23.0));
        assert_eq!(caps("unicase", "tT, t"), (49.2, 23.0));
        assert_eq!(caps("titling-caps", "tT, t"), (60.0, 23.0));
        let none = "font-variant-caps: small-caps; font-synthesis: none";
        assert_eq!(shown(none, "tT, t"), (60.0, 23.0));
    }

    #[test]
    fn pieces_of_text_have_one_size_each() {
        let of = |made, text: &str, lang| {
            let pieces = Caps::Made(made).pieces(text, lang);
            let pieces = pieces.map(|piece| format!("{}{}", piece.text, u8::from(piece.is_small)));
            pieces.collect::<Vec<_>>().join(" ")
        };
        assert_eq!(
            of(Made::Lower, "Aße e\u{301}É1", None),
            "A0 SSE1  0 E\u{301}1 É10"
        );
        assert_eq!(of(Made::All, "Ab 1", None), "A1 B1  11");
        assert_eq!(of(Made::Upper, "Ab 1", None), "A1 b0  11");
        assert_eq!(of(Made::Lower, "ıi", Some("tr")), "Iİ1");
        assert_eq!(Caps::Own.pieces("Ab", None).count(), 1);
    }

    #[test]
    fn made_capitals_are_where_text_has_other_styles() {
        let css = "<style>.c { font-variant: small-caps } p { margin: 0; float: left }</style>";
        let width = |html: &str| {
            let doc = load(&format!("{css}{html}"));
            let rect = doc.get_client_bounding_rect(doc.get_element_by_id("x").unwrap());
            (rect.unwrap().width * 10.0).round() / 10.0
        };
        // the text of a pseudo-element, of the first line, and that with room between its letters
        assert_eq!(
            width("<style>#x::before { content: 'tt' }</style><span class=c id=x>T</span>"),
            28.8
        );
        assert_eq!(
            width(
                "<style>div::first-line { font-variant: small-caps }</style><div><span id=x>tt</span></div>"
            ),
            16.8
        );
        assert_eq!(
            width("<span class=c id=x style='letter-spacing: 2px'>tT</span>"),
            24.4
        );
        assert_eq!(width("<span class=c>t<span id=x>t</span></span>"), 8.4);
        assert_eq!(
            width("<span class=c>t<span id=x style='font-variant: normal'>t</span></span>"),
            12.0
        );
    }

    #[test]
    fn a_line_is_as_high_with_made_capitals() {
        let heights = |css: &str| {
            let doc = load(&format!(
                "<style>div {{ font-variant: small-caps; {css} }}</style>\
                 <div id=a>TT</div><div id=b>tt</div><div id=c>Tt</div>"
            ));
            ["a", "b", "c"].map(|id| {
                let id = doc.get_element_by_id(id).unwrap();
                doc.get_client_bounding_rect(id).unwrap().height
            })
        };
        for (css, height) in [
            ("", 40.0),
            ("line-height: normal", 23.0),
            ("line-height: 10px", 10.0),
        ] {
            assert_eq!(heights(css), [height; 3], "{css}");
        }
    }

    /// `ß` is two letters then: what is after it has its own places in the text still
    #[test]
    fn places_in_text_are_those_of_its_letters() {
        let doc = load("<span id=x style='font-variant: small-caps'>aßb</span>c");
        let id = doc.get_element_by_id("x").unwrap();
        let rect = doc.get_client_bounding_rect(id).unwrap();
        assert_eq!((rect.width * 10.0).round(), 336.0);
    }

    /// A part of raised text with other properties is not raised again
    #[test]
    fn parts_of_raised_text_are_on_its_baseline() {
        let top = |text: &str| {
            let doc = load(&format!(
                "<p>c<b id=x style='font-weight: 400; vertical-align: 10px; font-variant: small-caps'>{text}</b>"
            ));
            let id = doc.get_element_by_id("x").unwrap();
            let paragraph = doc.nodes[id].layout_parent.get().unwrap();
            let text = doc.nodes[paragraph].element_data().unwrap();
            let layout = &text.inline_layout_data.as_ref().unwrap().layout;
            let baselines = layout
                .lines()
                .next()
                .unwrap()
                .items()
                .filter_map(|item| match item {
                    parley::PositionedLayoutItem::GlyphRun(run) => Some(run.baseline()),
                    parley::PositionedLayoutItem::InlineBox(_) => None,
                });
            baselines.collect::<Vec<_>>()
        };
        assert_eq!(top("Tt").len(), 3);
        let baselines = top("Tt");
        assert_eq!([baselines[1], baselines[2]], [baselines[0] - 10.0; 2]);
    }
}
