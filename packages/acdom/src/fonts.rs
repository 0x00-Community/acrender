//! acrender: 2D canvas text, using the shared font context

use std::sync::{Arc, Mutex};

use parley::{
    FontContext, FontFamily, FontStyle, FontVariations, FontWeight, Language, Layout,
    LayoutContext, StyleProperty,
};

pub(crate) mod synthetic;
mod system;

pub use synthetic::Synthetic;

pub use system::{
    BULLET_FONT, TextScripts, decode_font_bytes, seed_fallbacks, seed_language,
    seed_text_fallbacks, system_font_ctx,
};
pub(crate) use system::{is_installed, make_way_for_page_faces};

use crate::node::TextBrush;

/// acrender: the font of a canvas text run. `family` is a CSS family list;
/// sizes and spacings in canvas pixels
#[derive(Clone, Copy, Debug)]
pub struct CanvasFont<'a> {
    pub family: &'a str,
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    pub letter_spacing: f32,
    pub word_spacing: f32,
}

/// acrender: lays out canvas text away from a document (an OffscreenCanvas in a worker),
/// with the fonts a document shares
pub struct CanvasTextShaper {
    font_ctx: Arc<Mutex<FontContext>>,
    layout_ctx: LayoutContext<TextBrush>,
}

impl CanvasTextShaper {
    pub fn new(font_ctx: Arc<Mutex<FontContext>>) -> Self {
        Self {
            font_ctx,
            layout_ctx: LayoutContext::new(),
        }
    }

    pub fn layout(&mut self, text: &str, font: &CanvasFont) -> Layout<TextBrush> {
        let mut font_ctx = self.font_ctx.lock().unwrap();
        layout_canvas_line(
            &mut font_ctx,
            &mut self.layout_ctx,
            None,
            TextBrush::default(),
            text,
            font,
        )
    }
}

pub(crate) fn layout_canvas_line(
    font_ctx: &mut FontContext,
    layout_ctx: &mut LayoutContext<TextBrush>,
    lang: Option<Language>,
    brush: TextBrush,
    text: &str,
    font: &CanvasFont,
) -> Layout<TextBrush> {
    if let Some(language) = &lang {
        seed_language(&mut font_ctx.collection, language.as_str());
    }
    seed_fallbacks(&mut font_ctx.collection, text);
    let mut builder = layout_ctx.ranged_builder(font_ctx, text, 1.0, true);
    // as element text: the same family resolution, and font-optical-sizing: auto
    let families = crate::acss_to_parley::canvas_families(font.family);
    builder.push_default(StyleProperty::FontFamily(FontFamily::List(
        std::borrow::Cow::Owned(families),
    )));
    builder.push_default(StyleProperty::FontVariations(FontVariations::List(
        std::borrow::Cow::Owned(vec![crate::acss_to_parley::optical_size(font.size)]),
    )));
    builder.push_default(StyleProperty::FontSize(font.size));
    builder.push_default(StyleProperty::FontWeight(FontWeight::new(font.weight)));
    builder.push_default(StyleProperty::FontStyle(if font.italic {
        FontStyle::Italic
    } else {
        FontStyle::Normal
    }));
    builder.push_default(StyleProperty::Locale(lang));
    builder.push_default(StyleProperty::Brush(brush));
    if font.letter_spacing != 0.0 {
        builder.push_default(StyleProperty::LetterSpacing(font.letter_spacing));
    }
    if font.word_spacing != 0.0 {
        builder.push_default(StyleProperty::WordSpacing(font.word_spacing));
    }
    let mut layout = builder.build(text);
    layout.break_all_lines(None);
    layout
}

#[cfg(all(test, target_vendor = "apple", feature = "system-fonts"))]
mod tests {
    use super::*;

    /// The glyph ids of a laid-out line
    fn glyphs(layout: &Layout<TextBrush>) -> Vec<u32> {
        let mut ids = Vec::new();
        for line in layout.lines() {
            for item in line.items() {
                if let parley::PositionedLayoutItem::GlyphRun(run) = item {
                    ids.extend(run.glyphs().map(|g| g.id));
                }
            }
        }
        ids
    }

    /// Symbols that are neither in Helvetica nor in PingFang: Chrome draws them with fonts later
    /// in the system's cascade list (Apple Symbols, Menlo …)
    const SYMBOLS: [&str; 7] = ["⌘", "⌥", "⌃", "⌫", "✓", "☀", "⎋"];

    #[test]
    fn canvas_text_finds_symbols_in_the_cascade_list() {
        for language in ["zh-Hans", "ja", "en"] {
            let mut doc = crate::BaseDocument::new(crate::DocumentConfig {
                default_lang: Some(language.into()),
                ..Default::default()
            });
            for symbol in SYMBOLS {
                for text in [
                    symbol.to_owned(),
                    format!("Hold {symbol} or Shift"),
                    format!("按住 {symbol} 或"),
                ] {
                    let layout =
                        doc.layout_canvas_text(&text, "sans-serif", 24.0, 400.0, false, 0.0, 0.0);
                    let ids = glyphs(&layout);
                    assert!(!ids.is_empty());
                    assert!(
                        ids.iter().all(|&id| id != 0),
                        "{text:?} in {language} has a missing glyph: {ids:?}"
                    );
                }
            }
        }
    }
}
