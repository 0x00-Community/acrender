//! acrender: how the glyphs of a font stand in lines that go down the page (as HarfBuzz and Blink have it).
//! A font for such lines says how high the box of each glyph is and where in it the glyph's own origin is
//! (`vmtx`, `VORG`). In others each box is as high as the font's letters are over and under their line.
use parley::{Brush, Run};
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::GlyphMetrics;
use skrifa::raw::TableProvider as _;
use skrifa::raw::tables::{vmtx::Vmtx, vorg::Vorg};
use skrifa::raw::types::F2Dot14;
use skrifa::{FontRef, GlyphId, MetadataProvider as _};

/// The font of a run whose glyphs stand upright, at the size of that (device pixels)
pub struct UprightFont<'a> {
    font: FontRef<'a>,
    coords: Vec<F2Dot14>,
    size: f32,
    heights: Option<Vmtx<'a>>,
    origins: Option<Vorg<'a>>,
    /// How large a unit of the font is
    unit: f32,
    ascent: f32,
    descent: f32,
}

impl<'a> UprightFont<'a> {
    pub fn of<B: Brush>(run: &Run<'a, B>) -> Option<Self> {
        let data = run.font();
        let font = FontRef::from_index(data.data.as_ref(), data.index).ok()?;
        let (size, metrics) = (run.font_size(), run.font_metrics());
        let units = font.head().ok()?.units_per_em().max(1);
        Some(Self {
            coords: (run.normalized_coords().iter())
                .map(|c| F2Dot14::from_bits(c.to_bits()))
                .collect(),
            size,
            heights: font.vhea().and_then(|_| font.vmtx()).ok(),
            origins: font.vorg().ok(),
            unit: size / f32::from(units),
            font,
            ascent: metrics.ascent.round(),
            descent: metrics.descent.round(),
        })
    }

    fn glyphs(&self) -> GlyphMetrics<'_> {
        let location = LocationRef::new(&self.coords);
        self.font.glyph_metrics(Size::new(self.size), location)
    }

    /// How wide the glyph is, 0 for a mark on another
    pub fn width(&self, glyph: u32) -> f32 {
        self.glyphs()
            .advance_width(GlyphId::new(glyph))
            .unwrap_or_default()
    }

    /// How much of the line it takes
    pub(crate) fn height(&self, glyph: u32) -> f32 {
        let own = self.heights.as_ref();
        let own = own.and_then(|heights| heights.advance(GlyphId::new(glyph)));
        own.map_or(self.ascent + self.descent, |height| {
            f32::from(height) * self.unit
        })
    }

    /// How much less that is with the narrow form of punctuation (`vhal`)
    pub(crate) fn narrowed(&self, glyph: u32) -> f32 {
        let narrow = crate::layout::inline::narrow_form(&self.font, GlyphId::new(glyph), true);
        narrow.map_or(0.0, |narrow| narrow * self.unit)
    }

    /// How far under the top of its box the glyph's origin is
    pub fn origin(&self, glyph: u32) -> f32 {
        let glyph = GlyphId::new(glyph);
        if let Some(origins) = &self.origins {
            return f32::from(origins.vertical_origin_y(glyph)) * self.unit;
        }
        let over = (self.heights.as_ref()).and_then(|heights| heights.side_bearing(glyph));
        let drawn = over.and_then(|over| Some((over, self.glyphs().bounds(glyph)?)));
        drawn.map_or(self.ascent, |(over, bounds)| {
            bounds.y_max + f32::from(over) * self.unit
        })
    }

    /// How far the middle of the line is over the line letters stand on
    pub fn middle(&self) -> f32 {
        (self.ascent - self.descent) / 2.0
    }
}
