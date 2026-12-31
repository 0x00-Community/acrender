//! acrender: what a font says of how formulas are set in it: the constants, larger glyphs and glyphs made of
//! parts in its `MATH` table, with the fallbacks MathML Core (§5) has for fonts without one.

use parley::fontique::QueryFont;
use skrifa::instance::{Location, Size};
use skrifa::metrics::{GlyphMetrics, Metrics};
use skrifa::raw::tables::math::{Math, MathConstants, MathGlyphConstruction, MathValueRecord};
use skrifa::raw::{FontRef, TableProvider as _};
use skrifa::{GlyphId, MetadataProvider as _};

use crate::font_metrics::{adjusted_size, location_of, query_for};

/// The first available font of an element
pub(super) struct MathFont {
    font: QueryFont,
    location: Location,
    /// In CSS px
    size: f32,
    units: f32,
    x_height: f32,
    /// How thick an underline is, which is how thick lines are in a font that does not say
    rule: f32,
}

/// Which way a glyph is made larger
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Axis {
    Across,
    Down,
}

/// Where the ink of a glyph is about its origin: how far over and under the baseline
#[derive(Clone, Copy, Debug)]
pub(super) struct Extent {
    pub ascent: f32,
    pub descent: f32,
}

impl Extent {
    /// The same height with its middle `axis` over the baseline
    pub(super) fn about(self, axis: f32) -> Self {
        let half = (self.ascent + self.descent) / 2.0;
        Self {
            ascent: half + axis,
            descent: half - axis,
        }
    }
}

/// A glyph made as large as asked, or as nearly as the font can
pub(super) struct Shape {
    /// The glyphs, by how far each one's edge is from the start (the left, or the bottom)
    pub parts: Vec<(GlyphId, f32)>,
    /// How large it is along the axis
    pub size: f32,
    pub width: f32,
    pub extent: Extent,
    /// How far its top leans to the right
    pub italic: f32,
}

/// Glyph parts, from the start to the end
struct Part {
    glyph: GlyphId,
    is_extender: bool,
    start: f32,
    end: f32,
    advance: f32,
}

/// No glyph is made of more parts than this
const MOST_PARTS: usize = 4096;

impl MathFont {
    pub(super) fn of(fonts: &mut parley::FontContext, style: &acss::ComputedStyle) -> Option<Self> {
        let font = query_for(fonts, style).first_available_font()?;
        let variations = crate::acss_to_parley::font_variations(style);
        let size = adjusted_size(&font, style, &variations)
            .unwrap_or_else(|| crate::acss_to_parley::font_size(style));
        let read = FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
        let location = location_of(&read, &variations);
        let metrics = Metrics::new(&read, Size::unscaled(), &location);
        let units = f32::from(metrics.units_per_em).max(1.0);
        let unit = size / units;
        Some(Self {
            size,
            units,
            x_height: metrics.x_height.unwrap_or(units * 0.5) * unit,
            rule: metrics.underline.map_or(0.0, |line| line.thickness) * unit,
            font,
            location,
        })
    }

    fn read(&self) -> Option<FontRef<'_>> {
        FontRef::from_index(self.font.blob.as_ref(), self.font.index).ok()
    }

    fn math(&self) -> Option<Math<'_>> {
        self.read()?.math().ok()
    }

    fn unit(&self) -> f32 {
        self.size / self.units
    }

    pub(super) fn x_height(&self) -> f32 {
        self.x_height
    }

    fn length<'a>(&'a self, pick: impl Fn(&MathConstants<'a>) -> f32) -> Option<f32> {
        let constants = self.math()?.math_constants().ok()?;
        Some(pick(&constants) * self.unit())
    }

    fn value<'a>(
        &'a self,
        pick: impl Fn(&MathConstants<'a>) -> &'a MathValueRecord,
    ) -> Option<f32> {
        self.length(|constants| f32::from(pick(constants).value().to_i16()))
    }

    fn os2(&self, pick: impl Fn(&skrifa::raw::tables::os2::Os2<'_>) -> i16) -> f32 {
        let table = self
            .read()
            .and_then(|font| font.os2().ok().map(|os2| pick(&os2)));
        table.map_or(0.0, |value| f32::from(value) * self.unit())
    }

    /// How far over the baseline the middle of a minus sign is
    pub(super) fn axis(&self) -> f32 {
        self.value(MathConstants::axis_height)
            .unwrap_or(self.x_height / 2.0)
    }

    pub(super) fn largest_operator_min(&self) -> f32 {
        self.length(|c| f32::from(c.display_operator_min_height().to_u16()))
            .unwrap_or(0.0)
    }

    pub(super) fn accent_base_height(&self) -> f32 {
        self.value(MathConstants::accent_base_height)
            .unwrap_or(self.x_height)
    }

    /// The constants of `<mfrac>`
    pub(super) fn fraction(&self, display: bool) -> FractionConstants {
        let or_none = |value: Option<f32>| value.unwrap_or(0.0);
        let rule = self.rule;
        let gap = if display { 3.0 * rule } else { rule };
        match display {
            true => FractionConstants {
                up: or_none(self.value(MathConstants::fraction_numerator_display_style_shift_up)),
                down: or_none(
                    self.value(MathConstants::fraction_denominator_display_style_shift_down),
                ),
                gap_over: (self.value(MathConstants::fraction_num_display_style_gap_min))
                    .unwrap_or(gap),
                gap_under: (self.value(MathConstants::fraction_denom_display_style_gap_min))
                    .unwrap_or(gap),
                stack_up: or_none(self.value(MathConstants::stack_top_display_style_shift_up)),
                stack_down: or_none(
                    self.value(MathConstants::stack_bottom_display_style_shift_down),
                ),
                stack_gap: (self.value(MathConstants::stack_display_style_gap_min))
                    .unwrap_or(7.0 * rule),
            },
            false => FractionConstants {
                up: or_none(self.value(MathConstants::fraction_numerator_shift_up)),
                down: or_none(self.value(MathConstants::fraction_denominator_shift_down)),
                gap_over: (self.value(MathConstants::fraction_numerator_gap_min)).unwrap_or(gap),
                gap_under: (self.value(MathConstants::fraction_denominator_gap_min)).unwrap_or(gap),
                stack_up: or_none(self.value(MathConstants::stack_top_shift_up)),
                stack_down: or_none(self.value(MathConstants::stack_bottom_shift_down)),
                stack_gap: (self.value(MathConstants::stack_gap_min)).unwrap_or(3.0 * rule),
            },
        }
    }

    pub(super) fn fraction_rule(&self) -> f32 {
        self.value(MathConstants::fraction_rule_thickness)
            .unwrap_or(self.rule)
    }

    pub(super) fn radical(&self, display: bool) -> RadicalConstants {
        let rule = self.rule;
        RadicalConstants {
            gap: match display {
                true => (self.value(MathConstants::radical_display_style_vertical_gap))
                    .unwrap_or(rule + self.x_height / 4.0),
                false => {
                    (self.value(MathConstants::radical_vertical_gap)).unwrap_or(rule * 5.0 / 4.0)
                }
            },
            rule: (self.value(MathConstants::radical_rule_thickness)).unwrap_or(rule),
            extra: (self.value(MathConstants::radical_extra_ascender)).unwrap_or(rule),
            before: (self.value(MathConstants::radical_kern_before_degree))
                .unwrap_or(self.size * 5.0 / 18.0),
            after: (self.value(MathConstants::radical_kern_after_degree))
                .unwrap_or(self.size * -10.0 / 18.0),
            raise: self.constants_percent().unwrap_or(0.6),
        }
    }

    fn constants_percent(&self) -> Option<f32> {
        let constants = self.math()?.math_constants().ok()?;
        Some(f32::from(constants.radical_degree_bottom_raise_percent()) / 100.0)
    }

    pub(super) fn scripts(&self, cramped: bool) -> ScriptConstants {
        let x = self.x_height;
        let up = match cramped {
            true => (self.value(MathConstants::superscript_shift_up_cramped)).unwrap_or(0.0),
            false => (self.value(MathConstants::superscript_shift_up))
                .unwrap_or_else(|| self.os2(|os2| os2.y_superscript_y_offset())),
        };
        ScriptConstants {
            down: (self.value(MathConstants::subscript_shift_down))
                .unwrap_or_else(|| self.os2(|os2| os2.y_subscript_y_offset())),
            sub_top_max: (self.value(MathConstants::subscript_top_max)).unwrap_or(x * 4.0 / 5.0),
            sub_drop_min: (self.value(MathConstants::subscript_baseline_drop_min)).unwrap_or(0.0),
            up,
            sup_bottom_min: (self.value(MathConstants::superscript_bottom_min)).unwrap_or(x / 4.0),
            sup_drop_max: (self.value(MathConstants::superscript_baseline_drop_max)).unwrap_or(0.0),
            gap_min: (self.value(MathConstants::sub_superscript_gap_min))
                .unwrap_or(4.0 * self.rule),
            sup_bottom_max: (self.value(MathConstants::superscript_bottom_max_with_subscript))
                .unwrap_or(x * 4.0 / 5.0),
            space_after: (self.value(MathConstants::space_after_script))
                .unwrap_or(self.size / 24.0),
        }
    }

    pub(super) fn limits(&self) -> LimitConstants {
        let of = |value: Option<f32>| value.unwrap_or(0.0);
        LimitConstants {
            over_gap: of(self.value(MathConstants::upper_limit_gap_min)),
            over_rise: of(self.value(MathConstants::upper_limit_baseline_rise_min)),
            under_gap: of(self.value(MathConstants::lower_limit_gap_min)),
            under_drop: of(self.value(MathConstants::lower_limit_baseline_drop_min)),
        }
    }

    pub(super) fn stretch_stack(&self) -> LimitConstants {
        let of = |value: Option<f32>| value.unwrap_or(0.0);
        LimitConstants {
            over_gap: of(self.value(MathConstants::stretch_stack_gap_above_min)),
            over_rise: of(self.value(MathConstants::stretch_stack_top_shift_up)),
            under_gap: of(self.value(MathConstants::stretch_stack_gap_below_min)),
            under_drop: of(self.value(MathConstants::stretch_stack_bottom_shift_down)),
        }
    }

    pub(super) fn bars(&self) -> BarConstants {
        let rule = self.rule;
        BarConstants {
            over_gap: (self.value(MathConstants::overbar_vertical_gap)).unwrap_or(3.0 * rule),
            over_extra: (self.value(MathConstants::overbar_extra_ascender)).unwrap_or(rule),
            under_gap: (self.value(MathConstants::underbar_vertical_gap)).unwrap_or(3.0 * rule),
            under_extra: (self.value(MathConstants::underbar_extra_descender)).unwrap_or(rule),
        }
    }

    pub(super) fn glyph(&self, ch: char) -> Option<GlyphId> {
        self.read()?.charmap().map(ch)
    }

    fn glyph_metrics<'a>(&'a self, font: &FontRef<'a>) -> GlyphMetrics<'a> {
        GlyphMetrics::new(font, Size::unscaled(), &self.location)
    }

    pub(super) fn advance(&self, glyph: GlyphId) -> f32 {
        let font = self.read();
        let advance = font.and_then(|font| self.glyph_metrics(&font).advance_width(glyph));
        advance.unwrap_or(0.0) * self.unit()
    }

    pub(super) fn extent(&self, glyph: GlyphId) -> Extent {
        let font = self.read();
        let bounds = font.and_then(|font| self.glyph_metrics(&font).bounds(glyph));
        let unit = self.unit();
        Extent {
            ascent: bounds.map_or(0.0, |bounds| bounds.y_max * unit),
            descent: bounds.map_or(0.0, |bounds| -bounds.y_min * unit),
        }
    }

    fn construction(&self, glyph: GlyphId, axis: Axis) -> Option<MathGlyphConstruction<'_>> {
        let variants = self.math()?.math_variants().ok()?;
        let (coverage, constructions) = match axis {
            Axis::Across => (
                variants.horiz_glyph_coverage()?.ok()?,
                variants.horiz_glyph_constructions(),
            ),
            Axis::Down => (
                variants.vert_glyph_coverage()?.ok()?,
                variants.vert_glyph_constructions(),
            ),
        };
        let at = coverage.get(glyph)?;
        constructions.get(at as usize).ok()
    }

    /// Whether the font has `glyph` larger too
    pub(super) fn stretches(&self, glyph: GlyphId, axis: Axis) -> bool {
        self.construction(glyph, axis).is_some()
    }

    /// The width of the widest glyph that `glyph` may become when it is made higher
    pub(super) fn widest(&self, glyph: GlyphId) -> f32 {
        let own = self.advance(glyph);
        let Some(construction) = self.construction(glyph, Axis::Down) else {
            return own;
        };
        let variants = construction.math_glyph_variant_records().iter();
        let variants = variants.map(|variant| variant.variant_glyph().into());
        let assembly = construction.glyph_assembly().and_then(Result::ok);
        let parts = assembly.iter().flat_map(|assembly| assembly.part_records());
        let parts = parts.map(|part| part.glyph_id().into());
        variants
            .chain(parts)
            .map(|glyph| self.advance(glyph))
            .fold(own, f32::max)
    }

    fn italic(&self, glyph: GlyphId) -> f32 {
        let find = || {
            let info = self.math()?.math_glyph_info().ok()?;
            let italics = info.math_italics_correction_info()?.ok()?;
            let at = italics.coverage().ok()?.get(glyph)?;
            let value = italics.italics_correction().get(at as usize)?;
            Some(f32::from(value.value().to_i16()))
        };
        find().unwrap_or(0.0) * self.unit()
    }

    fn whole(&self, glyph: GlyphId, axis: Axis) -> Shape {
        let extent = self.extent(glyph);
        let width = self.advance(glyph);
        Shape {
            parts: vec![(glyph, 0.0)],
            size: match axis {
                Axis::Across => width,
                Axis::Down => extent.ascent + extent.descent,
            },
            width,
            extent,
            italic: self.italic(glyph),
        }
    }

    /// `glyph` at least `size` large (MathML Core §5.3): the first of its variants that is, or one made of
    /// parts, or the largest variant
    pub(super) fn stretched(&self, glyph: GlyphId, axis: Axis, size: f32) -> Shape {
        let own = self.whole(glyph, axis);
        if own.size >= size {
            return own;
        }
        let Some(construction) = self.construction(glyph, axis) else {
            return own;
        };
        let unit = self.unit();
        let mut largest = None;
        for variant in construction.math_glyph_variant_records() {
            let id: GlyphId = variant.variant_glyph().into();
            if f32::from(variant.advance_measurement().to_u16()) * unit >= size {
                return self.whole(id, axis);
            }
            largest = Some(id);
        }
        let assembled = construction.glyph_assembly().and_then(Result::ok);
        let assembled = assembled.and_then(|assembly| {
            let parts: Vec<_> = (assembly.part_records().iter())
                .map(|part| Part {
                    glyph: part.glyph_id().into(),
                    is_extender: part.part_flags().bits() & 1 != 0,
                    start: f32::from(part.start_connector_length().to_u16()) * unit,
                    end: f32::from(part.end_connector_length().to_u16()) * unit,
                    advance: f32::from(part.full_advance().to_u16()) * unit,
                })
                .collect();
            let italic = f32::from(assembly.italics_correction().value().to_i16()) * unit;
            self.assembled(&parts, axis, size, italic)
        });
        assembled
            .or_else(|| largest.map(|glyph| self.whole(glyph, axis)))
            .unwrap_or(own)
    }

    /// The glyph made of `parts`, those that repeat as often as it takes to be `size` large
    fn assembled(&self, parts: &[Part], axis: Axis, size: f32, italic: f32) -> Option<Shape> {
        let variants = self.math()?.math_variants().ok()?;
        let least = f32::from(variants.min_connector_overlap().to_u16()) * self.unit();
        let (extenders, others): (Vec<_>, Vec<_>) = parts.iter().partition(|p| p.is_extender);
        let sum = |parts: &[&Part]| parts.iter().map(|part| part.advance).sum::<f32>();
        let each = sum(&extenders) - least * extenders.len() as f32;
        if each <= 0.0 {
            return None;
        }
        let fixed = sum(&others) - least * (others.len() as f32 - 1.0);
        let times = ((size - fixed) / each).ceil().max(0.0) as usize;
        let count = times.checked_mul(extenders.len())? + others.len();
        if count == 0 || count > MOST_PARTS {
            return None;
        }
        let repeated = |part: &Part| if part.is_extender { times } else { 1 };
        let all: Vec<&Part> = (parts.iter())
            .flat_map(|part| std::iter::repeat_n(part, repeated(part)))
            .collect();
        let together: f32 = all.iter().map(|part| part.advance).sum();
        let overlap = match count {
            1 => 0.0,
            _ => {
                let most = (all.iter().zip(all.iter().skip(1)))
                    .map(|(one, next)| one.end.min(next.start))
                    .fold(f32::MAX, f32::min);
                ((together - size) / (count as f32 - 1.0))
                    .min(most)
                    .max(least)
            }
        };
        let mut at = 0.0;
        let mut placed = Vec::with_capacity(count);
        let mut width = 0.0_f32;
        let mut extent = Extent {
            ascent: 0.0,
            descent: 0.0,
        };
        for part in all {
            placed.push((part.glyph, at));
            at += part.advance - overlap;
            width = width.max(self.advance(part.glyph));
            let own = self.extent(part.glyph);
            extent.ascent = extent.ascent.max(own.ascent);
            extent.descent = extent.descent.max(own.descent);
        }
        let size = at + overlap;
        Some(Shape {
            parts: placed,
            size,
            width: match axis {
                Axis::Across => size,
                Axis::Down => width,
            },
            extent: match axis {
                Axis::Across => extent,
                Axis::Down => Extent {
                    ascent: size,
                    descent: 0.0,
                },
            },
            italic,
        })
    }

    /// The glyphs of `shape` as painted: with the left of a glyph at `x`, and its bottom, or its
    /// baseline when it was made wider, at `y` down the box
    pub(super) fn placed(&self, shape: &Shape, axis: Axis, (x, y): (f32, f32)) -> super::Glyphs {
        let place = |&(glyph, at): &(GlyphId, f32)| match axis {
            Axis::Across => (glyph.to_u32(), x + at, y),
            Axis::Down => (glyph.to_u32(), x, y - at - self.extent(glyph).descent),
        };
        super::Glyphs {
            font: parley::FontData::new(self.font.blob.clone(), self.font.index),
            size: self.size,
            coords: (self.location.coords().iter())
                .map(|coord| coord.to_bits())
                .collect(),
            glyphs: shape.parts.iter().map(place).collect(),
            is_mirrored: false,
        }
    }
}

pub(super) struct FractionConstants {
    pub up: f32,
    pub down: f32,
    pub gap_over: f32,
    pub gap_under: f32,
    pub stack_up: f32,
    pub stack_down: f32,
    pub stack_gap: f32,
}

pub(super) struct RadicalConstants {
    pub gap: f32,
    pub rule: f32,
    pub extra: f32,
    pub before: f32,
    pub after: f32,
    pub raise: f32,
}

pub(super) struct ScriptConstants {
    pub down: f32,
    pub sub_top_max: f32,
    pub sub_drop_min: f32,
    pub up: f32,
    pub sup_bottom_min: f32,
    pub sup_drop_max: f32,
    pub gap_min: f32,
    pub sup_bottom_max: f32,
    pub space_after: f32,
}

/// How far what is over and under a base is from it
pub(super) struct LimitConstants {
    pub over_gap: f32,
    pub over_rise: f32,
    pub under_gap: f32,
    pub under_drop: f32,
}

pub(super) struct BarConstants {
    pub over_gap: f32,
    pub over_extra: f32,
    pub under_gap: f32,
    pub under_extra: f32,
}
