//! acrender: text and colours of 2D canvases. The font of a canvas is CSS: what it is set to is
//! computed as a declaration of the canvas element, and text is laid out as an element styled so
//! has it, on one line.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use acss::properties::keywords::FontVariantCaps;
use acss::properties::{Declaration, DeclarationBlock};
use acss::values::effects::ComputedFilter;
use acss::values::{AbsoluteColor, Uses};
use acss::{ComputedFontStyle, ComputedStyle, Family};
use parley::{FontContext, Language, Layout, LayoutContext};

use crate::acss_sync::{Facts, id};
use crate::acss_to_parley;
use crate::font_metrics::{BaseLines, acss_font_metrics, base_lines};
use crate::fonts::{seed_fallbacks, seed_language};
use crate::node::TextBrush;
use crate::small_caps;
use crate::text_fonts::{Asks, Fonts, Shown};
use crate::web_fonts::WebFonts;
use crate::{BaseDocument, NodeId};

/// What a canvas filter is computed to
#[derive(Clone, Debug)]
pub struct FilterValue {
    pub functions: ComputedFilter,
    /// What `currentcolor` is
    pub current: AbsoluteColor,
    /// Whether another font of the canvas may change it
    pub is_font_relative: bool,
}

/// How canvas text is styled: `css` are CSS declarations (`font`, `letter-spacing`, …), in which
/// lengths relative to a font are to the one declared
#[derive(Clone, Copy, Debug)]
pub struct CanvasFont<'a> {
    pub css: &'a str,
    pub lang: Option<&'a str>,
    pub rtl: bool,
}

/// A line of canvas text
pub struct CanvasLine {
    pub layout: Layout<TextBrush>,
    pub lines: BaseLines,
    /// The font size
    pub size: f32,
}

/// What a canvas font is computed to; [`FontValue::css`] is how it is written
#[derive(Clone, Debug, PartialEq)]
pub struct FontValue {
    /// The slope and the weight, unless they are `normal`, each followed by a space
    pub slope_and_weight: String,
    pub caps: &'static str,
    /// The keyword of the width, `normal` for one without
    pub stretch: &'static str,
    pub size_and_family: String,
}

impl FontValue {
    pub fn css(&self) -> String {
        let caps = ["", "small-caps "][usize::from(self.caps == "small-caps")];
        format!("{}{caps}{}", self.slope_and_weight, self.size_and_family)
    }

    fn of(style: &ComputedStyle) -> Self {
        use std::fmt::Write as _;
        let groups = &style.groups;
        let mut slope_and_weight = match *groups.font_style() {
            ComputedFontStyle::Normal => String::new(),
            _ => format!("{} ", style.value("font-style").unwrap_or_default()),
        };
        let weight = groups.font_weight().0;
        if weight == 700.0 {
            slope_and_weight.push_str("bold ");
        } else if weight != 400.0 {
            let _ = write!(slope_and_weight, "{weight} ");
        }
        let width = style.value("font-width").unwrap_or_default();
        let stretch = WIDTHS.iter().find(|(percent, _)| *percent == width);
        let mut size_and_family = style.value("font-size").unwrap_or_default();
        for (index, family) in groups.font_family().0.iter().enumerate() {
            size_and_family.push_str([", ", " "][usize::from(index == 0)]);
            match family {
                Family::Generic(name) => size_and_family.push_str(name),
                Family::Named(name) => push_family(&mut size_and_family, name),
            }
        }
        Self {
            slope_and_weight,
            caps: match groups.font_variant_caps() {
                FontVariantCaps::SmallCaps => "small-caps",
                _ => "normal",
            },
            stretch: stretch.map_or("normal", |(_, name)| name),
            size_and_family,
        }
    }
}

const WIDTHS: [(&str, &str); 8] = [
    ("50%", "ultra-condensed"),
    ("62.5%", "extra-condensed"),
    ("75%", "condensed"),
    ("87.5%", "semi-condensed"),
    ("112.5%", "semi-expanded"),
    ("125%", "expanded"),
    ("150%", "extra-expanded"),
    ("200%", "ultra-expanded"),
];

/// The name of a family as canvases write it: quoted, unless it is one plain word
fn push_family(out: &mut String, name: &str) {
    let alone = DeclarationBlock::parse(&format!("font-family: {name}"));
    let is_bare = alone.entries().iter().any(|entry| match &entry.decl {
        Declaration::FontFamily(families) => {
            matches!(&*families.0, [Family::Named(only)] if **only == *name)
        }
        _ => false,
    });
    if is_bare && !name.contains(' ') {
        out.push_str(name);
        return;
    }
    out.push('"');
    for ch in name.chars() {
        match ch {
            '"' | '\\' => out.extend(['\\', ch]),
            ch if ch.is_control() => out.push_str(&format!("\\{:x} ", u32::from(ch))),
            ch => out.push(ch),
        }
    }
    out.push('"');
}

/// `name: value` when that is a declaration of its own, for any element
fn declaration(name: &str, value: &str) -> Option<Arc<DeclarationBlock>> {
    const WIDE: [&str; 6] = [
        "initial",
        "inherit",
        "unset",
        "revert",
        "revert-layer",
        "revert-rule",
    ];
    let value = value.trim();
    let is_wide = WIDE.iter().any(|wide| value.eq_ignore_ascii_case(wide));
    if value.is_empty() || is_wide {
        return None;
    }
    let css = acss::style_attr_set_property("", name, value, false)?;
    let block = DeclarationBlock::parse(&css);
    // (a value with `var()` and the like is only known on an element)
    let is_known =
        (block.entries().iter()).all(|entry| !matches!(entry.decl, Declaration::Unparsed(..)));
    (is_known && !block.entries().is_empty()).then(|| Arc::new(block))
}

/// The styles canvas text was laid out with lately
#[derive(Default)]
pub(crate) struct CanvasStyles {
    known: HashMap<String, Arc<ComputedStyle>>,
}

impl CanvasStyles {
    const MOST: usize = 256;

    fn of(
        &mut self,
        engine: &mut acss::Engine,
        fonts: &Mutex<FontContext>,
        web_fonts: Option<&WebFonts>,
        font: &CanvasFont,
    ) -> Option<Arc<ComputedStyle>> {
        let direction = ["ltr", "rtl"][usize::from(font.rtl)];
        let css = format!(
            "font: 10px sans-serif; {}; line-height: normal; white-space: pre; direction: {direction}",
            font.css
        );
        if let Some(style) = self.known.get(&css) {
            return Some(style.clone());
        }
        let style = computed(engine, fonts, web_fonts, &css, None)?;
        // (those are of the document as it is now)
        let elsewhere = Uses::ROOT_FONT.union(Uses::VIEWPORT).union(Uses::METRICS);
        if !style.uses.intersects(elsewhere) {
            if self.known.len() >= Self::MOST {
                self.known.clear();
            }
            self.known.insert(css, style.clone());
        }
        Some(style)
    }
}

fn computed(
    engine: &mut acss::Engine,
    fonts: &Mutex<FontContext>,
    web_fonts: Option<&WebFonts>,
    css: &str,
    parent: Option<&ComputedStyle>,
) -> Option<Arc<ComputedStyle>> {
    detached(
        engine,
        fonts,
        web_fonts,
        &Arc::new(DeclarationBlock::parse(css)),
        parent,
    )
}

fn detached(
    engine: &mut acss::Engine,
    fonts: &Mutex<FontContext>,
    web_fonts: Option<&WebFonts>,
    declarations: &Arc<DeclarationBlock>,
    parent: Option<&ComputedStyle>,
) -> Option<Arc<ComputedStyle>> {
    let metrics =
        |face: &acss::FontFace, size: f32| acss_font_metrics(fonts, web_fonts, face, (size, 1.0));
    engine.detached_style(declarations, parent, &metrics)
}

/// What the values of a canvas without an element are relative to
const ALONE: &str = "font: 10px sans-serif; color: #000";

fn font_value(
    engine: &mut acss::Engine,
    fonts: &Mutex<FontContext>,
    web_fonts: Option<&WebFonts>,
    text: &str,
    parent: Option<Arc<ComputedStyle>>,
) -> Option<FontValue> {
    let font = declaration("font", text)?;
    let parent = parent.or_else(|| computed(engine, fonts, web_fonts, ALONE, None));
    let style = detached(engine, fonts, web_fonts, &font, parent.as_deref())?;
    Some(FontValue::of(&style))
}

/// `text` as canvases write colours: `#rrggbb`, or as computed when that does not say it
fn color_value(
    engine: &mut acss::Engine,
    fonts: &Mutex<FontContext>,
    text: &str,
    parent: Option<Arc<ComputedStyle>>,
) -> Option<String> {
    let color = declaration("color", text)?;
    let parent = parent.or_else(|| computed(engine, fonts, None, ALONE, None));
    let value = detached(engine, fonts, None, &color, parent.as_deref())?.value("color")?;
    let bytes = value.strip_prefix("rgb(").and_then(|rest| {
        let mut parts = rest.strip_suffix(')')?.split(", ").map(str::parse::<u8>);
        let bytes = [
            parts.next()?.ok()?,
            parts.next()?.ok()?,
            parts.next()?.ok()?,
        ];
        parts.next().is_none().then_some(bytes)
    });
    Some(bytes.map_or(value, |[r, g, b]| format!("#{r:02x}{g:02x}{b:02x}")))
}

/// `text` as the filter of a canvas whose font is `font`, declarations
fn filter_value(
    engine: &mut acss::Engine,
    fonts: &Mutex<FontContext>,
    web_fonts: Option<&WebFonts>,
    (text, font): (&str, &str),
    parent: Option<Arc<ComputedStyle>>,
) -> Option<FilterValue> {
    let filter = declaration("filter", text)?;
    let css = format!("font: 10px sans-serif; color: #000; {font}");
    let font = computed(engine, fonts, web_fonts, &css, None);
    let style = detached(engine, fonts, web_fonts, &filter, font.as_deref())?;
    let current = *parent.as_ref().unwrap_or(&style).color();
    Some(FilterValue {
        functions: style.groups.filter().clone(),
        current,
        is_font_relative: style.uses.intersects(Uses::FONT.union(Uses::METRICS)),
    })
}

fn layout(
    (font_ctx, web_fonts): (&Mutex<FontContext>, Option<&WebFonts>),
    layout_ctx: &mut LayoutContext<TextBrush>,
    brush: TextBrush,
    text: &str,
    (style, lang): (&ComputedStyle, Option<&str>),
) -> CanvasLine {
    let size = acss_to_parley::font_size(style);
    // white space is spaces, and nothing is as high or as wide as nothing
    let is_space = |ch: char| matches!(ch, '\t' | '\n' | '\x0c' | '\r');
    let text = match text.contains(is_space) {
        _ if size <= 0.0 => Cow::Borrowed(""),
        true => Cow::Owned(text.replace(is_space, " ")),
        false => Cow::Borrowed(text),
    };
    let mut fonts = (font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
    let fonts = &mut *fonts;
    if let Some(language) = lang.and_then(|lang| Language::parse(lang).ok()) {
        seed_language(&mut fonts.collection, language.as_str());
    }
    seed_fallbacks(&mut fonts.collection, &text);
    if let Some(web_fonts) = web_fonts {
        web_fonts.want_styled(fonts, style, &text);
    }
    let lines = if size > 0.0 {
        base_lines(fonts, style)
    } else {
        BaseLines::default()
    };
    let asked = (Asks::of(&text), lang);
    let own_fonts = Fonts::with(
        fonts,
        style,
        web_fonts.unwrap_or(&WebFonts::default()),
        asked,
    );
    let look = |shown: Shown<'_>, is_small: bool| {
        let own = shown.styled_at(
            1.0,
            acss_to_parley::style(brush.id, style, lang, 1.0),
            style,
        );
        parley::TextStyle {
            font_size: match is_small {
                true => small_caps::small((style, shown), 1.0).0,
                false => own.font_size,
            },
            brush,
            ..own
        }
    };
    let mut builder = layout_ctx.style_run_builder(fonts, 1.0, true);
    builder.set_base_direction(acss_to_parley::base_direction(style));
    let first = own_fonts.first();
    let index = builder.push_style(look(first, false), None);
    let mut written = String::with_capacity(text.len());
    let mut known = vec![((own_fonts.place_of_first(), false), index)];
    for (text, font) in own_fonts.split(&text) {
        let shown = own_fonts.shown(font);
        for piece in shown.caps.pieces(text, lang) {
            let start = written.len();
            written.push_str(&piece.text);
            let key = (font, piece.is_small);
            let index = match known.iter().find(|(known, _)| *known == key) {
                Some((_, index)) => *index,
                None => {
                    let index = builder.push_style(look(shown, piece.is_small), None);
                    known.push((key, index));
                    index
                }
            };
            builder.push_style_run(index, start..written.len());
            builder.push_shaping_split(written.len());
        }
    }
    if written.is_empty() {
        builder.push_style_run(index, 0..0);
    }
    let mut layout = builder.build(&written);
    layout.break_all_lines(None);
    CanvasLine {
        layout,
        lines,
        size,
    }
}

/// Lays out canvas text away from a document (an OffscreenCanvas in a worker), with the fonts a
/// document shares
pub struct CanvasTextShaper {
    font_ctx: Arc<Mutex<FontContext>>,
    layout_ctx: LayoutContext<TextBrush>,
    engine: acss::Engine,
    styles: CanvasStyles,
}

impl CanvasTextShaper {
    pub fn new(font_ctx: Arc<Mutex<FontContext>>) -> Self {
        Self {
            font_ctx,
            layout_ctx: LayoutContext::new(),
            engine: acss::Engine::new(),
            styles: CanvasStyles::default(),
        }
    }

    pub fn layout(&mut self, text: &str, font: &CanvasFont) -> Option<CanvasLine> {
        let style = (self.styles).of(&mut self.engine, &self.font_ctx, None, font)?;
        let (fonts, context) = ((&*self.font_ctx, None), &mut self.layout_ctx);
        let brush = TextBrush::default();
        Some(layout(fonts, context, brush, text, (&style, font.lang)))
    }

    pub fn font(&mut self, text: &str) -> Option<FontValue> {
        font_value(&mut self.engine, &self.font_ctx, None, text, None)
    }

    pub fn color(&mut self, text: &str) -> Option<String> {
        color_value(&mut self.engine, &self.font_ctx, text, None)
    }

    pub fn filter(&mut self, text: &str, font: &str) -> Option<FilterValue> {
        filter_value(&mut self.engine, &self.font_ctx, None, (text, font), None)
    }
}

impl BaseDocument {
    /// The style of `canvas`, which what its context is given is relative to; `None` outside the
    /// document
    fn canvas_style(&self, canvas: Option<NodeId>) -> Option<Arc<ComputedStyle>> {
        let node = canvas.filter(|&node| {
            let node = self.nodes.get(node);
            node.is_some_and(|node| node.flags.is_in_document())
        })?;
        let mut engine = self.acss.engine.borrow_mut();
        engine.style_of_undisplayed(&Facts(self), id(node))
    }

    /// One line of text for a 2D canvas (`fillText` / `measureText`), with the document's fonts
    pub fn layout_canvas_text(&mut self, text: &str, font: &CanvasFont) -> Option<CanvasLine> {
        let web_fonts = Some(&*self.nodes.web_fonts);
        let engine = self.acss.engine.get_mut();
        let style = (self.canvas_styles).of(engine, &self.font_ctx, web_fonts, font)?;
        let brush = TextBrush::from_id(self.root_node().id);
        let lang = font.lang.or(self.nodes.default_lang.as_deref());
        let (fonts, context) = ((&*self.font_ctx, web_fonts), &mut self.layout_ctx);
        Some(layout(fonts, context, brush, text, (&style, lang)))
    }

    /// What `text`, given to the context of `canvas` as its font, is computed to; `None` when it is
    /// not one
    pub fn canvas_font(&self, canvas: Option<NodeId>, text: &str) -> Option<FontValue> {
        let (parent, web_fonts) = (self.canvas_style(canvas), Some(&*self.nodes.web_fonts));
        let mut engine = self.acss.engine.borrow_mut();
        font_value(&mut engine, &self.font_ctx, web_fonts, text, parent)
    }

    /// A colour given to the context of `canvas`, as the context gives it back
    pub fn canvas_color(&self, canvas: Option<NodeId>, text: &str) -> Option<String> {
        let parent = self.canvas_style(canvas);
        let mut engine = self.acss.engine.borrow_mut();
        color_value(&mut engine, &self.font_ctx, text, parent)
    }

    /// The filter `text` in the context of `canvas`, whose font are the declarations `font`
    pub fn canvas_filter(
        &self,
        canvas: Option<NodeId>,
        text: &str,
        font: &str,
    ) -> Option<FilterValue> {
        let (parent, web_fonts) = (self.canvas_style(canvas), Some(&*self.nodes.web_fonts));
        let mut engine = self.acss.engine.borrow_mut();
        filter_value(&mut engine, &self.font_ctx, web_fonts, (text, font), parent)
    }
}

#[cfg(all(test, target_vendor = "apple", feature = "system-fonts"))]
mod symbols {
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
                    let font = CanvasFont {
                        css: "font: 24px sans-serif",
                        lang: None,
                        rtl: false,
                    };
                    let line = doc.layout_canvas_text(&text, &font).unwrap();
                    let ids = glyphs(&line.layout);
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::DocumentConfig;

    fn page() -> BaseDocument {
        let html = "<!DOCTYPE html><style>html { font-size: 20px } \
            canvas { font: 700 24px/2 Go Mono; color: rgb(10 20 30 / .5) }</style>\
            <canvas id=c></canvas><div style='display: none'><canvas id=h></canvas></div>";
        let config = DocumentConfig {
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    /// As in Chrome 159
    #[test]
    fn a_font_is_written_as_it_is_computed() {
        let doc = page();
        let font = |text: &str| doc.canvas_font(None, text).map(|font| font.css());
        for (text, css) in [
            ("20PX   SERIF", "20px serif"),
            ("bold italic 12pt Arial", "italic bold 16px Arial"),
            ("small-caps 550 12px a1, -b", "550 small-caps 12px a1, -b"),
            ("12px/2 Foo Bar , \"Baz\"", "12px \"Foo Bar\", Baz"),
            ("12px 'Q\"q'", "12px \"Q\\\"q\""),
            ("12px \"serif\", \"1a\"", "12px \"serif\", \"1a\""),
            ("12px 微软雅黑", "12px 微软雅黑"),
            ("0px Arial", "0px Arial"),
            ("2em Arial", "20px Arial"),
            ("bolder 150% Arial", "bold 15px Arial"),
            ("calc(5px * 2) Arial", "10px Arial"),
        ] {
            assert_eq!(font(text).as_deref(), Some(css), "{text}");
        }
        for text in [
            "",
            "12px",
            "Arial",
            "12px Arial;",
            "12px Arial !important",
            "-1px Arial",
            "inherit",
            "12px inherit",
            "12px default",
            "var(--x)",
            "12px var(--x)",
            "1em serif; color: red",
        ] {
            assert_eq!(font(text), None, "{text}");
        }
        let wide = doc
            .canvas_font(None, "small-caps condensed 12px Arial")
            .unwrap();
        assert_eq!((wide.caps, wide.stretch), ("small-caps", "condensed"));
        assert_eq!(wide.css(), "small-caps 12px Arial");
    }

    #[test]
    fn values_are_relative_to_the_canvas_when_it_is_in_the_document() {
        let doc = page();
        for selector in ["#c", "#h"] {
            let canvas = doc.query_selector(selector).unwrap();
            let font = |text: &str| doc.canvas_font(canvas, text).unwrap().css();
            assert_eq!(font("2em Arial"), "48px Arial");
            assert_eq!(font("50% Arial"), "12px Arial");
            assert_eq!(font("bolder 2rem Arial"), "900 40px Arial");
            let color = |text: &str| doc.canvas_color(canvas, text).unwrap();
            assert_eq!(color("currentcolor"), "rgba(10, 20, 30, 0.5)");
        }
        let color = |text: &str| doc.canvas_color(None, text);
        for (text, css) in [
            ("currentcolor", "#000000"),
            ("  RED ", "#ff0000"),
            ("#fa0", "#ffaa00"),
            ("#FA08", "rgba(255, 170, 0, 0.533)"),
            ("transparent", "rgba(0, 0, 0, 0)"),
            ("hsl(120 100% 50%)", "#00ff00"),
            ("color(srgb 1 0 0)", "color(srgb 1 0 0)"),
            ("color-mix(in srgb, red, blue)", "color(srgb 0.5 0 0.5)"),
            ("lab(50 20 20)", "lab(50 20 20)"),
        ] {
            assert_eq!(color(text).as_deref(), Some(css), "{text}");
        }
        for text in [
            "", "red;", "red blue", "inherit", "var(--x)", "#12", "unset",
        ] {
            assert_eq!(color(text), None, "{text}");
        }
    }

    #[test]
    fn a_filter_is_relative_to_the_font_and_the_colour_of_the_canvas() {
        use acss::values::effects::ComputedFilterFunction as Function;
        let doc = page();
        let canvas = doc.query_selector("canvas").unwrap();
        let filter = |text, font| doc.canvas_filter(canvas, text, font);
        for text in ["", "blur(-1px)", "blur(1)", "inherit", "blur(1px) x", "2px"] {
            assert!(filter(text, "").is_none(), "{text}");
        }
        assert!(filter("none", "").unwrap().functions.0.is_empty());
        let blur = |text, font| {
            let filter = filter(text, font).unwrap();
            match filter.functions.0[..] {
                [Function::Blur(radius)] => (radius, filter.is_font_relative),
                _ => panic!("{text}"),
            }
        };
        assert_eq!(blur("blur(3px", ""), (3.0, false));
        assert_eq!(blur("blur(2em)", ""), (20.0, true));
        assert_eq!(blur("blur(2em)", "font: 7px serif"), (14.0, true));
        let shadow = filter("drop-shadow(currentcolor 1px 2px)", "").unwrap();
        let color = shadow.current;
        let bytes = [color.c0, color.c1, color.c2].map(|part| (part * 255.0).round() as u8);
        assert_eq!((bytes, color.alpha), ([10, 20, 30], 0.5));
    }

    #[test]
    fn text_is_laid_out_as_its_declarations_have_it() {
        let mut doc = page();
        let mut width = |text: &str, css: &str, rtl: bool| {
            let font = CanvasFont {
                css,
                lang: None,
                rtl,
            };
            let line = doc.layout_canvas_text(text, &font).unwrap();
            line.layout.full_width().round()
        };
        let em = width("a", "font: 100px Go Mono", false);
        assert_eq!(width("ab\t\nc ", "font: 100px Go Mono", false), em * 6.0);
        assert_eq!(
            width("ab", "font: 100px Go Mono; letter-spacing: .5em", false),
            em * 2.0 + 100.0
        );
        assert_eq!(
            width("a b", "font: 100px Go Mono; word-spacing: .6em", false),
            em * 4.0
        );
        assert_eq!(
            width("a b", "font: 100px Go Mono; letter-spacing: 1rem", true),
            em * 3.0 + 60.0
        );
        assert_eq!(width("ab", "font: 0px Go Mono", false), 0.0);
    }

    #[test]
    fn a_shaper_without_a_document_does_the_same() {
        let fonts = crate::test_html::go_mono_font_ctx();
        let mut shaper = CanvasTextShaper::new(Arc::new(Mutex::new(fonts)));
        assert_eq!(
            shaper.font("2em Go Mono").unwrap().css(),
            "20px \"Go Mono\""
        );
        assert_eq!(shaper.color("CurrentColor").as_deref(), Some("#000000"));
        let css = "font: 20px Go Mono";
        let mut doc = page();
        let font = CanvasFont {
            css,
            lang: Some("en"),
            rtl: false,
        };
        let own = shaper.layout("abc", &font).unwrap();
        let theirs = doc.layout_canvas_text("abc", &font).unwrap();
        assert_eq!(own.layout.full_width(), theirs.layout.full_width());
        assert_eq!(own.lines, theirs.lines);
        assert_eq!(
            (own.lines.ascent, own.lines.descent, own.size),
            (19.0, 4.0, 20.0)
        );
    }
}
