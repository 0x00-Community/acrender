//! acrender: the colours of glyphs that have some of their own, as `font-palette` and
//! `@font-palette-values` choose them (<https://drafts.csswg.org/css-fonts-4/#font-palette-control>).
//! What draws the glyphs takes the first palette of the font, so that is drawn with a copy of its file
//! where the chosen colours are the first palette.
use std::borrow::Cow;
use std::sync::{Mutex, PoisonError};

use acss::values::AbsoluteColor;
use acss::values::font_features::FontPaletteOf;
use acss::{ComputedStyle, FontPaletteColors};
use parley::FontData;
use skrifa::color::ColorPalettes;
use skrifa::raw::tables::cpal::PaletteType;
use skrifa::string::StringId;
use skrifa::{FontRef, MetadataProvider as _};

use crate::BaseDocument;
use crate::font_file::font_with_palette;

/// How large the kept copies are together at most, but for the last (bytes)
const MOST_KEPT: usize = 32 << 20;
/// More palettes of a font than are looked at
const MOST_PALETTES: u16 = 1024;

/// A colour as fonts have them: blue, green, red, alpha
type Bgra = [u8; 4];

#[derive(Debug)]
struct Copy {
    /// The font it is of, and its first palette
    of: (u64, u32),
    colors: Vec<Bgra>,
    font: FontData,
}

/// The fonts drawn with other palettes, those used last at the end
#[derive(Debug, Default)]
pub(crate) struct Copies(Mutex<Vec<Copy>>);

impl Copies {
    fn get(&self, font: &FontData, colors: Vec<Bgra>) -> Option<FontData> {
        let mut copies = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let of = (font.data.id(), font.index);
        let is_it = |copy: &Copy| copy.of == of && copy.colors == colors;
        let copy = match copies.iter().position(is_it) {
            Some(at) => copies.remove(at),
            None => {
                let file = font_with_palette(&font.data, font.index, &colors)?;
                let font = FontData::new(file, 0);
                Copy { of, colors, font }
            }
        };
        let font = copy.font.clone();
        copies.push(copy);
        let mut size = 0;
        let kept = (copies.iter().rev()).take_while(|copy| {
            let is_kept = size < MOST_KEPT;
            size += copy.font.data.len();
            is_kept
        });
        let dropped = copies.len() - kept.count();
        copies.drain(..dropped);
        Some(font)
    }
}

fn palettes_of(font: &FontRef<'_>) -> Vec<FontPaletteColors> {
    let palettes = ColorPalettes::new(font);
    (0..palettes.len().min(MOST_PALETTES))
        .map_while(|at| palettes.get(at))
        .map(|palette| {
            let is = |on: PaletteType| palette.palette_type().is_some_and(|of| of.contains(on));
            let color = |of: &skrifa::color::Color| AbsoluteColor {
                alpha: f32::from(of.alpha()) / 255.0,
                ..AbsoluteColor::rgb_u32(u32::from_be_bytes([0, of.red(), of.green(), of.blue()]))
            };
            FontPaletteColors {
                light: is(PaletteType::USABLE_WITH_LIGHT_BACKGROUND),
                dark: is(PaletteType::USABLE_WITH_DARK_BACKGROUND),
                colors: palette.colors().iter().map(color).collect(),
            }
        })
        .collect()
}

fn in_font(color: &AbsoluteColor) -> Bgra {
    let [r, g, b, alpha] = color.to_srgb();
    [b, g, r, alpha].map(|part| (part.clamp(0.0, 1.0) * 255.0).round() as u8)
}

impl BaseDocument {
    /// `font`, a run of text styled `style` is in, with the colours it has there
    pub fn font_in_palette<'a>(
        &self,
        font: &'a FontData,
        style: Option<&ComputedStyle>,
    ) -> Cow<'a, FontData> {
        let asked = style.filter(|s| *s.groups.font_palette() != FontPaletteOf::Normal);
        let copy = asked.and_then(|style| self.in_palette(font, style));
        copy.map_or(Cow::Borrowed(font), Cow::Owned)
    }

    fn in_palette(&self, font: &FontData, style: &ComputedStyle) -> Option<FontData> {
        let of = FontRef::from_index(font.data.as_ref(), font.index).ok()?;
        let palettes = palettes_of(&of);
        let normal = &palettes.first()?.colors;
        let web_fonts = &self.nodes.web_fonts;
        let family = web_fonts.family_of(font.data.id()).or_else(|| {
            let names = [StringId::TYPOGRAPHIC_FAMILY_NAME, StringId::FAMILY_NAME];
            let mut names = names.into_iter().flat_map(|id| of.localized_strings(id));
            names.next().map(|name| name.chars().collect())
        })?;
        let rules = web_fonts.rules();
        let colors = rules.palette(style.groups.font_palette(), &family, &palettes)?;
        if colors == *normal {
            return None;
        }
        let colors = colors.iter().map(in_font).collect();
        web_fonts.palettes.get(font, colors)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use parley::fontique::Blob;

    #[test]
    fn copies_of_a_font_are_made_once_and_the_oldest_leave() {
        let file = Blob::new(std::sync::Arc::new(crate::font_file::tests::colored()) as _);
        let font = FontData::new(file, 0);
        let copies = Copies::default();
        let with = |blue: u8| {
            let copy = copies.get(&font, vec![[blue, 0, 0, 255]; 2]);
            copy.unwrap().data.id()
        };
        let first = with(0);
        assert_eq!(with(0), first);
        assert_ne!(with(1), first);
        assert_eq!(with(0), first);
        let most = MOST_KEPT / font.data.len();
        assert!(most > 200, "the test wants more colours");
        for blue in 1..=255 {
            with(blue);
        }
        let kept = copies.0.lock().unwrap().len();
        assert!(kept <= most + 2, "{kept} are kept");
        assert_eq!((kept < 256), (with(0) != first));
    }
}
