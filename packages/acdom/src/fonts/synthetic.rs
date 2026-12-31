//! acrender: what a face without the weight or the slope a text asks for gets for it, as Chrome does
//! it: strokes made wider, and a slope of one in four whatever the angle asked for, from 14 degrees on.

use acss::ComputedStyle;
use acss::properties::keywords::{FontSynthesisStyle, FontSynthesisWeight, WebkitFontSmoothing};
use kurbo::Affine;

use crate::BaseDocument;
use crate::node::TextBrush;
use crate::web_fonts::FaceQuery;

pub(crate) const SLOPE: f64 = 0.25;
/// The least angle taken for a slope (degrees)
const LEAST: f32 = 14.0;

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Synthetic {
    /// Its strokes are made wider by `svg::synthetic_bold`
    pub bold: bool,
    /// How its glyphs are slanted: of the font's coordinates, whose y axis points up
    pub slant: Option<Affine>,
    /// The system may make them bolder (`-webkit-font-smoothing`)
    pub is_smoothed: bool,
}

impl Synthetic {
    /// What `run` gets in text styled `style`, whose `font-synthesis` may refuse it, in an installed font
    pub fn of(run: &parley::layout::Run<'_, TextBrush>, style: Option<&ComputedStyle>) -> Self {
        Self::with(run, style, None)
    }

    /// The same in text of `doc`, which may be in one of its web fonts
    pub fn in_page(
        run: &parley::layout::Run<'_, TextBrush>,
        style: Option<&ComputedStyle>,
        doc: &BaseDocument,
    ) -> Self {
        let attributes = run.font_attrs();
        let asked = FaceQuery {
            weight: attributes.weight,
            style: attributes.style,
            width: attributes.width,
        };
        let web_fonts = &doc.nodes.web_fonts;
        Self::with(run, style, web_fonts.lack(run.font().data.id(), &asked))
    }

    /// `lacks`: whether the face has not the weight, and not the slope, if it is known
    fn with(
        run: &parley::layout::Run<'_, TextBrush>,
        style: Option<&ComputedStyle>,
        lacks: Option<(bool, bool)>,
    ) -> Self {
        let asked = run.synthesis();
        let is_sloped = asked.skew().is_some_and(|angle| angle >= LEAST);
        let (is_light, is_upright) = lacks.unwrap_or((asked.embolden(), is_sloped));
        let groups = style.map(|style| &style.groups);
        let may_bold =
            groups.is_none_or(|g| *g.font_synthesis_weight() == FontSynthesisWeight::Auto);
        let italic = run.font_attrs().style == parley::FontStyle::Italic;
        let may_slant = groups.is_none_or(|g| match *g.font_synthesis_style() {
            FontSynthesisStyle::Auto => true,
            FontSynthesisStyle::None => false,
            FontSynthesisStyle::ObliqueOnly => !italic,
        });
        Self {
            bold: is_light && may_bold,
            slant: (is_upright && may_slant).then(|| Affine::skew(SLOPE, 0.0)),
            is_smoothed: style.is_none_or(Self::is_smoothed_in),
        }
    }

    /// Whether the system may make text styled `style` bolder
    pub fn is_smoothed_in(style: &ComputedStyle) -> bool {
        use WebkitFontSmoothing::{Antialiased, Auto, None, SubpixelAntialiased};
        match *style.groups._webkit_font_smoothing() {
            Auto | SubpixelAntialiased => true,
            Antialiased | None => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use parley::PositionedLayoutItem;

    use super::Synthetic;
    use crate::DocumentConfig;
    use crate::test_html::{go_mono_font_ctx, load};

    /// Whether text styled `css` is made bold and slanted, in a font with one upright regular face
    fn of(css: &str) -> (bool, bool) {
        let html = format!("<style>p {{ font: 20px 'Go Mono'; {css} }}</style><p id=p>text");
        let config = DocumentConfig {
            font_ctx: Some(go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = load(&html, config);
        doc.resolve(0.0);
        let id = doc.get_element_by_id("p").unwrap();
        let node = doc.get_node(id).unwrap();
        let text = node.element_data().unwrap().inline_layout_data.as_ref();
        let line = text.unwrap().layout.lines().next().unwrap();
        let run = line.items().find_map(|item| match item {
            PositionedLayoutItem::GlyphRun(run) => Some(*run.run()),
            _ => None,
        });
        let given = Synthetic::of(&run.unwrap(), node.style().map(|style| &**style));
        assert!(given.slant.is_none_or(|slant| slant.as_coeffs()[2] == 0.25));
        (given.bold, given.slant.is_some())
    }

    /// As Chrome 159 draws them; `oblique-only` as css-fonts-4 has it, which Chrome does not do
    #[test]
    fn a_face_without_the_weight_or_slope_gets_them() {
        for (css, expected) in [
            ("", (false, false)),
            ("font-weight: bold", (true, false)),
            ("font-weight: bold; font-synthesis: style", (false, false)),
            ("font-style: italic", (false, true)),
            ("font-style: italic; font-synthesis: none", (false, false)),
            (
                "font-style: italic; font-synthesis-style: oblique-only",
                (false, false),
            ),
            (
                "font-style: oblique; font-synthesis-style: oblique-only",
                (false, true),
            ),
            ("font-style: oblique 13deg", (false, false)),
            ("font-style: oblique 14deg", (false, true)),
            ("font-style: oblique 90deg", (false, true)),
            ("font-style: oblique -90deg", (false, false)),
        ] {
            assert_eq!(of(css), expected, "{css}");
        }
    }
}
