//! acrender: the font metrics acss resolves font-relative lengths with (`ex`, `ch`, `cap`, `ic`,
//! `normal` line height), measured from the fonts text layout picks.

use std::sync::Mutex;

use acss::values::font_features::{AdjustOf, FontSizeAdjustOf};
use parley::fontique::{Query, QueryFont, QueryStatus};
use parley::{FontContext, FontVariation};
use skrifa::MetadataProvider as _;
use skrifa::charmap::Charmap;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::{GlyphMetrics, Metrics};
use skrifa::raw::TableProvider as _;

/// The first font `query` finds that shows `ch` (with `unicode-range`)
pub(crate) fn find_font_for(query: &mut Query, ch: char) -> Option<QueryFont> {
    let mut font = None;
    query.matches_with(|q_font: &QueryFont| {
        if !q_font.in_unicode_range(ch) {
            return QueryStatus::Continue;
        }
        let Ok(font_ref) = skrifa::FontRef::from_index(q_font.blob.as_ref(), q_font.index) else {
            return QueryStatus::Continue;
        };

        let charmap = font_ref.charmap();
        if charmap.map(ch).is_some() {
            font = Some(q_font.clone());
            QueryStatus::Stop
        } else {
            QueryStatus::Continue
        }
    });
    font
}

pub(crate) fn location_of(
    font: &skrifa::FontRef<'_>,
    variations: &[FontVariation],
) -> skrifa::instance::Location {
    let axis = |v: &FontVariation| (skrifa::Tag::from_be_bytes(v.tag.to_bytes()), v.value);
    font.axes().location(variations.iter().map(axis))
}

/// acrender: what `font-size-adjust` asks for: a metric of the font, and how much of the font size it is
type Ratio = (&'static str, f32);

fn ratio_of(style: &acss::ComputedStyle) -> Option<Ratio> {
    match style.groups.font_size_adjust() {
        FontSizeAdjustOf::Metric(metric, AdjustOf::Number(ratio)) => Some((metric, *ratio)),
        FontSizeAdjustOf::None | FontSizeAdjustOf::Metric(_, AdjustOf::FromFont) => None,
    }
}

/// acrender: the size of text of `size` in `font` with `font-size-adjust` (css-fonts-5 § 3.3); that of one
/// that has not the metric stays
fn size_in(
    font: &skrifa::FontRef<'_>,
    location: LocationRef<'_>,
    size: f32,
    ratio: Option<Ratio>,
) -> f32 {
    let Some((metric, ratio)) = ratio else {
        return size;
    };
    let metrics = Metrics::new(font, Size::unscaled(), location);
    let units = f32::from(metrics.units_per_em);
    let glyph = |c| Charmap::new(font).map(c);
    let across = |c| GlyphMetrics::new(font, Size::unscaled(), location).advance_width(glyph(c)?);
    let its = match metric {
        "cap-height" => metrics.cap_height,
        "ch-width" => across('0'),
        "ic-width" => across('\u{6c34}').or(Some(units)),
        "ic-height" => {
            let heights = font.vhea().and_then(|_| font.vmtx()).ok();
            let own = heights.and_then(|heights| heights.advance(glyph('\u{6c34}')?));
            own.map(f32::from)
                .or(Some(metrics.ascent - metrics.descent))
        }
        _ => metrics.x_height,
    };
    match its.filter(|its| *its > 0.0 && units > 0.0) {
        Some(its) => size * ratio * units / its,
        None => size,
    }
}

/// acrender: the size of text styled `style` in `font` with its axes at `variations`, in px, where
/// `font-size-adjust` gives it one
pub(crate) fn adjusted_size(
    font: &QueryFont,
    style: &acss::ComputedStyle,
    variations: &[FontVariation],
) -> Option<f32> {
    let ratio = ratio_of(style)?;
    let font = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let location = location_of(&font, variations);
    let size = crate::acss_to_parley::font_size(style);
    Some(size_in(&font, (&location).into(), size, Some(ratio)))
}

/// acrender: the first available font of text styled `style`, and its font size there, in px
fn first_font(font_ctx: &mut FontContext, style: &acss::ComputedStyle) -> (Option<QueryFont>, f32) {
    let font = query_for(font_ctx, style).first_available_font();
    let size = font.as_ref().and_then(|font| {
        adjusted_size(font, style, &crate::acss_to_parley::font_variations(style))
    });
    (
        font,
        size.unwrap_or_else(|| crate::acss_to_parley::font_size(style)),
    )
}

/// acrender: the ascent and the descent of the font in the data `file`, whose `metrics` at `size` device pixels
/// these are, in whole pixels
fn whole(file: &parley::fontique::Blob<u8>, metrics: &Metrics, size: f32) -> (f32, f32) {
    let ascent = crate::fonts::whole_ascent(file.id(), size);
    (
        ascent.unwrap_or_else(|| metrics.ascent.round()),
        (-metrics.descent).round(),
    )
}

/// acrender: those of `font` at `size` with its axes at `variations`, in whole pixels
pub(crate) fn ascent_and_descent(
    font: &QueryFont,
    size: f32,
    variations: &[FontVariation],
) -> Option<(f32, f32)> {
    let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let location = location_of(&font_ref, variations);
    let metrics = Metrics::new(&font_ref, Size::new(size), &location);
    Some(whole(&font.blob, &metrics, size))
}

/// How text is measured: its font size, the device pixels of a px, and `font-size-adjust`
#[derive(Clone, Copy)]
struct Asked {
    size: f32,
    scale: f32,
    ratio: Option<Ratio>,
}

/// Scales the advance the same way as Parley's shaped glyph advances (font units × size / upem)
/// rather than with skrifa's FreeType-compatible fixed-point scale, so that `ch`/`ic`
/// lengths exactly match the width of the corresponding laid-out text.
fn advance_of(
    query: &mut Query,
    ch: char,
    (size, ratio): (f32, Option<Ratio>),
    variations: &[FontVariation],
) -> Option<f32> {
    let asked = Asked {
        size,
        scale: 1.0,
        ratio,
    };
    advances_of(query, ch, asked, variations).map(|(across, _)| across)
}

/// The same, and how much of a vertical line it takes when it stands upright there
/// (`fonts::UprightFont`)
fn advances_of(
    query: &mut Query,
    ch: char,
    asked: Asked,
    variations: &[FontVariation],
) -> Option<(f32, f32)> {
    let font = find_font_for(query, ch)?;
    let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let location = location_of(&font_ref, variations);
    let location_ref = LocationRef::from(&location);
    let upem = Metrics::new(&font_ref, Size::unscaled(), location_ref).units_per_em;
    if upem == 0 {
        return None;
    }
    let glyph_metrics = GlyphMetrics::new(&font_ref, Size::unscaled(), location_ref);
    let char_map = Charmap::new(&font_ref);
    let glyph_id = char_map.map(ch)?;
    let advance = glyph_metrics.advance_width(glyph_id)?;
    let scale = asked.scale;
    let font_size = size_in(&font_ref, location_ref, asked.size, asked.ratio);
    let unit = font_size / f32::from(upem);
    let own = (font_ref.vhea().and_then(|_| font_ref.vmtx()).ok())
        .and_then(|heights| heights.advance(glyph_id));
    let down = own.map_or_else(
        || {
            let size = font_size * scale;
            let metrics = Metrics::new(&font_ref, Size::new(size), location_ref);
            let (ascent, descent) = whole(&font.blob, &metrics, size);
            (ascent + descent) / scale
        },
        |height| f32::from(height) * unit,
    );
    Some((advance * unit, down))
}

fn metrics_of(query: &mut Query, asked: Asked, variations: &[FontVariation]) -> Option<Measured> {
    let font = query.first_available_font()?;
    let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let location = location_of(&font_ref, variations);
    let location_ref = LocationRef::from(&location);
    let scale = asked.scale;
    let font_size = size_in(&font_ref, location_ref, asked.size, asked.ratio);
    let metrics = Metrics::new(&font_ref, Size::new(font_size), location_ref);
    // Line spacing as Parley's LineHeight::NORMAL lays out a line: ascent + descent + leading, each
    // in whole device pixels
    let in_layout = Metrics::new(&font_ref, Size::new(font_size * scale), location_ref);
    let (ascent, descent) = whole(&font.blob, &in_layout, font_size * scale);
    let spacing = (ascent + descent + in_layout.leading.round()) / scale;
    Some(Measured {
        line_spacing: Some(spacing).filter(|s| *s > 0.0),
        x_height: metrics.x_height,
        cap_height: metrics.cap_height,
        script_scales: script_scales(&font_ref),
        ..Measured::default()
    })
}

/// acrender: how large scripts, and scripts of scripts, are in formulas in `font`, when it says
fn script_scales(font: &skrifa::FontRef<'_>) -> Option<[f32; 2]> {
    let constants = font.math().ok()?.math_constants().ok()?;
    let scales = [
        constants.script_percent_scale_down(),
        constants.script_script_percent_scale_down(),
    ];
    let scales = scales.map(|percent| f32::from(percent) / 100.0);
    scales.iter().all(|scale| *scale > 0.0).then_some(scales)
}

#[derive(Default)]
struct Measured {
    line_spacing: Option<f32>,
    x_height: Option<f32>,
    cap_height: Option<f32>,
    zero: Option<(f32, f32)>,
    ic: Option<(f32, f32)>,
    script_scales: Option<[f32; 2]>,
}

fn measure(query: &mut Query, asked: Asked, variations: &[FontVariation]) -> Measured {
    let zero = advances_of(query, '0', asked, variations);
    let ic = advances_of(query, '\u{6C34}', asked, variations);
    let Some(of_font) = metrics_of(query, asked, variations) else {
        return Measured {
            zero,
            ic,
            ..Measured::default()
        };
    };
    Measured {
        zero,
        ic,
        ..of_font
    }
}

/// acrender: font metrics for acss (`ex`, `ch`, `cap`, `ic`); the font is described by acss's
/// computed font values. `ch` / `ic` advances are scaled like Parley's shaped glyph advances, so
/// those lengths match the width of the laid-out text. A web font they would be measured in is
/// asked for, as if text used it. `scale`: the device pixels of a px.
pub(crate) fn acss_font_metrics(
    font_ctx: &Mutex<FontContext>,
    web_fonts: Option<&crate::web_fonts::WebFonts>,
    face: &acss::FontFace,
    (font_size, scale): (f32, f32),
) -> Option<acss::FontMetrics> {
    use crate::acss_to_parley::parley::{FontStyle, FontWeight, FontWidth, Tag};
    use parley::fontique::Attributes;

    let mut font_ctx = font_ctx.lock().ok()?;
    let font_ctx = &mut *font_ctx;
    // the same family mapping as text layout's, so `ex` / `ch` measure the font text uses
    let families = face
        .family
        .0
        .iter()
        .map(crate::acss_to_parley::query_font_family);
    let asked = Attributes {
        width: FontWidth::from_percentage(face.width / 100.0),
        weight: FontWeight::new(face.weight),
        style: match face.style {
            acss::ComputedFontStyle::Normal => FontStyle::Normal,
            acss::ComputedFontStyle::Italic => FontStyle::Italic,
            acss::ComputedFontStyle::Oblique(angle) => {
                FontStyle::Oblique(Some(angle.unwrap_or(14.0)))
            }
        },
    };
    let face_query = crate::web_fonts::FaceQuery {
        weight: asked.weight,
        style: asked.style,
        width: asked.width,
    };
    if let Some(web_fonts) = web_fonts {
        web_fonts.want(font_ctx, families.clone(), face_query, " 0");
    }
    let mut query = font_ctx.collection.query(&mut font_ctx.source_cache);
    query.set_families(families.chain([DEFAULT_FAMILY]));
    query.set_attributes(asked);
    let variations: Vec<FontVariation> = face
        .variations
        .iter()
        .filter_map(|(tag, value)| {
            let bytes: [u8; 4] = tag.as_bytes().try_into().ok()?;
            Some(FontVariation {
                tag: Tag::from_bytes(bytes),
                value: *value,
            })
        })
        .collect();
    let asked = Asked {
        size: font_size,
        scale,
        ratio: face.size_adjust,
    };
    let measured = measure(&mut query, asked, &variations);
    Some(acss::FontMetrics {
        line_spacing: measured.line_spacing,
        x_height: measured.x_height.filter(|xh| *xh != 0.0),
        zero_advance: measured.zero.map(|(across, _)| across),
        cap_height: measured.cap_height,
        ic_width: measured.ic.map(|(across, _)| across),
        zero_height: measured.zero.map(|(_, down)| down),
        ic_height: measured.ic.map(|(_, down)| down),
        script_scales: measured.script_scales,
    })
}

#[cfg(feature = "svg")]
/// acrender: the vertical metrics of the first available font of an element, in px
#[derive(Clone, Copy, Debug)]
pub(crate) struct LineMetrics {
    pub ascent: f64,
    /// positive below the baseline
    pub descent: f64,
    pub x_height: f64,
    /// how far the middle of an underline is below the baseline, and how thick the font wants it
    pub underline: (f64, f64),
}

/// acrender: the font of text none of whose families is there, as in text layout
const DEFAULT_FAMILY: parley::fontique::QueryFamily<'static> =
    parley::fontique::QueryFamily::Generic(parley::GenericFamily::Serif);

/// acrender: the fonts of text styled `style`, the first available one first
pub(crate) fn query_for<'a>(
    font_ctx: &'a mut FontContext,
    style: &acss::ComputedStyle,
) -> Query<'a> {
    use crate::acss_to_parley as convert;
    let mut query = font_ctx.collection.query(&mut font_ctx.source_cache);
    let families = &style.groups.font_family().0;
    let families = families.iter().map(convert::query_font_family);
    query.set_families(families.chain([DEFAULT_FAMILY]));
    query.set_attributes(parley::fontique::Attributes {
        width: convert::font_width(style),
        weight: convert::font_weight(style),
        style: convert::font_style(style),
    });
    query
}

/// acrender: whether the first available font of text styled `style` has a glyph for `ch`
pub(crate) fn first_font_has(
    font_ctx: &mut FontContext,
    style: &acss::ComputedStyle,
    ch: char,
) -> bool {
    let font = query_for(font_ctx, style).first_available_font();
    font.is_some_and(|font| {
        skrifa::FontRef::from_index(font.blob.as_ref(), font.index)
            .is_ok_and(|font| font.charmap().map(ch).is_some())
    })
}

/// acrender: the advance of a space in text of an element styled `style`, in px
pub(crate) fn space_advance(font_ctx: &Mutex<FontContext>, style: &acss::ComputedStyle) -> f32 {
    let mut fonts = (font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
    let size = crate::acss_to_parley::font_size(style);
    let variations = crate::acss_to_parley::font_variations(style);
    let asked = (size, ratio_of(style));
    let advance = advance_of(&mut query_for(&mut fonts, style), ' ', asked, &variations);
    advance.unwrap_or(size * 0.5)
}

/// acrender: a line of text with nothing else in it, in used px
#[derive(Clone, Copy, PartialEq, Debug)]
pub(crate) struct TextLine {
    pub height: f32,
    /// How far down its baseline is
    pub baseline: f32,
    /// Those of the font
    pub ascent: f32,
    pub descent: f32,
    pub cap_height: f32,
}

/// acrender: a line of text styled `style`, as Parley makes it on a screen of `scale`: with ascent,
/// descent and leading of whole device pixels
pub(crate) fn text_line(
    font_ctx: &mut FontContext,
    style: &acss::ComputedStyle,
    scale: f32,
) -> TextLine {
    let variations = crate::acss_to_parley::font_variations(style);
    let (font, size) = first_font(font_ctx, style);
    let size = size * scale;
    let metrics = font.and_then(|font| {
        let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
        let location = location_of(&font_ref, &variations);
        let metrics = Metrics::new(&font_ref, Size::new(size), &location);
        Some((whole(&font.blob, &metrics, size), metrics))
    });
    let ((ascent, descent), leading, cap_height) = match metrics {
        Some((whole, metrics)) => (
            whole,
            metrics.leading,
            metrics.cap_height.filter(|height| *height > 0.0),
        ),
        None => (((size * 0.8).round(), (size * 0.2).round()), 0.0, None),
    };
    let cap_height = cap_height.unwrap_or(ascent);
    let height = crate::acss_to_parley::line_height(style, scale)
        .map_or(ascent + descent + leading.round(), |height| height * scale);
    let over = ((height - ascent - descent) / 2.0).floor();
    TextLine {
        height: height / scale,
        baseline: (ascent + over) / scale,
        ascent: ascent / scale,
        descent: descent / scale,
        cap_height: cap_height / scale,
    }
}

/// acrender: how far the edges `text-box-edge` names are from the baseline, in the pixels of the
/// layout: over it, and those that have two sides over and under it
#[derive(Clone, Copy, Debug)]
pub(crate) struct TextEdges {
    pub ascent: f32,
    pub descent: f32,
    pub cap_height: f32,
    pub x_height: f32,
    pub ideographic: (f32, f32),
    pub ideographic_ink: (f32, f32),
    /// How far over the baseline the font has the alphabetic one
    pub alphabetic: f32,
}

/// acrender: those of the first available font of text styled `style`, on a screen of `scale`
pub(crate) fn text_edges(
    font_ctx: &mut FontContext,
    style: &acss::ComputedStyle,
    scale: f32,
) -> TextEdges {
    let variations = crate::acss_to_parley::font_variations(style);
    let (font, size) = first_font(font_ctx, style);
    let em = size * scale;
    let edges = font.and_then(|font| {
        let file = font.blob.clone();
        let font = skrifa::FontRef::from_index(file.as_ref(), font.index).ok()?;
        let location = location_of(&font, &variations);
        let metrics = Metrics::new(&font, Size::new(em), &location);
        let unit = em / f32::from(metrics.units_per_em.max(1));
        let (ascent, descent) = whole(&file, &metrics, em);
        let positive = |height: Option<f32>| height.filter(|height| *height > 0.0);
        let line = |tag: &[u8; 4]| Some(f32::from(base_line(&font, tag)?) * unit);
        let over = em_over(&font, (metrics.ascent, -metrics.descent));
        let ideographic = match (line(b"idtp"), line(b"ideo")) {
            (Some(over), Some(under)) => (over, -under),
            (None, Some(under)) => (em + under, -under),
            (Some(over), None) => (over, em - over),
            (None, None) => (over * em, (1.0 - over) * em),
        };
        // (a font without them has them in what its characters draw)
        let drawn = || {
            let glyph = font.charmap().map('\u{6c34}')?;
            let glyphs = GlyphMetrics::new(&font, Size::new(em), &location);
            let bounds = glyphs.bounds(glyph)?;
            Some((bounds.y_max, -bounds.y_min))
        };
        let ideographic_ink = match (line(b"icft"), line(b"icfb")) {
            (Some(over), Some(under)) => (over, -under),
            _ => drawn().unwrap_or(ideographic),
        };
        Some(TextEdges {
            ascent,
            descent,
            cap_height: positive(metrics.cap_height).unwrap_or(ascent),
            x_height: positive(metrics.x_height).unwrap_or(em * 0.5),
            ideographic,
            ideographic_ink,
            alphabetic: line(b"romn").unwrap_or(0.0),
        })
    });
    edges.unwrap_or_else(|| {
        let (over, under) = ((em * 0.8).round(), (em * 0.2).round());
        TextEdges {
            ascent: over,
            descent: under,
            cap_height: over,
            x_height: em * 0.5,
            ideographic: (over, under),
            ideographic_ink: (over, under),
            alphabetic: 0.0,
        }
    })
}

/// acrender: where `font` has the baseline `tag` of horizontal text, in its units
fn base_line(font: &skrifa::FontRef<'_>, tag: &[u8; 4]) -> Option<i16> {
    use skrifa::raw::TableProvider as _;
    let axis = font.base().ok()?.horiz_axis()?.ok()?;
    let tags = axis.base_tag_list()?.ok()?;
    let index = tags
        .baseline_tags()
        .iter()
        .position(|t| t.get() == skrifa::Tag::new(tag))?;
    let scripts = axis.base_script_list().ok()?;
    let data = scripts.offset_data();
    let values = scripts.base_script_records().iter().find_map(|record| {
        let script = record.base_script(data).ok()?;
        script.base_values()?.ok()
    })?;
    Some(values.base_coords().get(index).ok()?.coordinate())
}

#[cfg(feature = "svg")]
/// acrender: `1ex` of an element styled `style`, in unzoomed px
pub(crate) fn x_height(font_ctx: &Mutex<FontContext>, style: &acss::ComputedStyle) -> f64 {
    let mut fonts = (font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
    line_metrics(&mut fonts, style, style.font_size()).x_height
}

/// acrender: `1ch` of an element styled `style`, in unzoomed px
pub(crate) fn zero_advance(font_ctx: &Mutex<FontContext>, style: &acss::ComputedStyle) -> f64 {
    let mut fonts = (font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
    zero_advance_in(&mut fonts, style)
}

pub(crate) fn zero_advance_in(fonts: &mut FontContext, style: &acss::ComputedStyle) -> f64 {
    let size = style.font_size();
    let variations = crate::acss_to_parley::font_variations(style);
    let asked = (size, ratio_of(style));
    let advance = advance_of(&mut query_for(fonts, style), '0', asked, &variations);
    f64::from(advance.unwrap_or(size * 0.5))
}

#[cfg(feature = "svg")]
/// acrender: those of the text styled `style` at `font_size`
pub(crate) fn line_metrics(
    font_ctx: &mut FontContext,
    style: &acss::ComputedStyle,
    font_size: f32,
) -> LineMetrics {
    let mut query = query_for(font_ctx, style);
    let variations = crate::acss_to_parley::font_variations(style);
    let font = query.first_available_font();
    let em = f64::from(font_size);
    let metrics = font.as_ref().and_then(|font| {
        let font = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
        let location = location_of(&font, &variations);
        let size = size_in(&font, (&location).into(), font_size, ratio_of(style));
        Some(Metrics::new(&font, Size::new(size), &location))
    });
    let Some(metrics) = metrics else {
        return LineMetrics {
            ascent: em * 0.8,
            descent: em * 0.2,
            x_height: em * 0.5,
            underline: (em * 0.1, em * 0.05),
        };
    };
    let x_height = metrics.x_height.filter(|x| *x > 0.0);
    let underline = metrics.underline.filter(|u| u.thickness > 0.0);
    LineMetrics {
        ascent: f64::from(metrics.ascent),
        descent: f64::from(-metrics.descent),
        x_height: x_height.map_or(em * 0.5, f64::from),
        underline: underline.map_or((em * 0.1, em * 0.05), |u| {
            let thickness = f64::from(u.thickness);
            (thickness / 2.0 - f64::from(u.offset), thickness)
        }),
    }
}

/// acrender: how much of the em box of a font is over the baseline, as Blink has it: what its
/// typographic metrics, or else its `(ascent, descent)`, have over it, of one em
pub(crate) fn em_over(font: &skrifa::FontRef<'_>, (ascent, descent): (f32, f32)) -> f32 {
    use skrifa::raw::TableProvider as _;
    let part = |over: f32, under: f32| {
        let height = over + under;
        (height > 0.0 && over >= 0.0 && over <= height).then(|| over / height)
    };
    let typographic = font.os2().ok().and_then(|table| {
        let (over, under) = (table.s_typo_ascender(), table.s_typo_descender());
        part(over.into(), -f32::from(under))
    });
    typographic.or_else(|| part(ascent, descent)).unwrap_or(0.8)
}

/// acrender: [`em_over`] of the first available font of text styled `style`
pub(crate) fn primary_em_over(font_ctx: &mut FontContext, style: &acss::ComputedStyle) -> f32 {
    let font = query_for(font_ctx, style).first_available_font();
    font.and_then(|font| {
        let font = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
        let metrics = Metrics::new(&font, Size::unscaled(), LocationRef::default());
        Some(em_over(&font, (metrics.ascent, -metrics.descent)))
    })
    .unwrap_or(0.8)
}

/// acrender: the lines of a font that text on a canvas is aligned with, in px over the baseline
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BaseLines {
    /// Whole px, as in a line of a page
    pub ascent: f32,
    /// Under the baseline
    pub descent: f32,
    /// The em box; it is one em high
    pub em_over: f32,
    pub hanging: f32,
    pub ideographic: f32,
}

/// acrender: those of the first available font of text styled `style`
pub(crate) fn base_lines(font_ctx: &mut FontContext, style: &acss::ComputedStyle) -> BaseLines {
    let variations = crate::acss_to_parley::font_variations(style);
    let (font, em) = first_font(font_ctx, style);
    let lines = font.and_then(|font| {
        let file = font.blob.clone();
        let font = skrifa::FontRef::from_index(file.as_ref(), font.index).ok()?;
        let location = location_of(&font, &variations);
        let metrics = Metrics::new(&font, Size::new(em), &location);
        let unit = em / f32::from(metrics.units_per_em.max(1));
        let line = |tag: &[u8; 4]| Some(f32::from(base_line(&font, tag)?) * unit);
        let (ascent, descent) = whole(&file, &metrics, em);
        Some(BaseLines {
            ascent,
            descent,
            em_over: em_over(&font, (metrics.ascent, -metrics.descent)) * em,
            hanging: line(b"hang").unwrap_or(ascent * 0.8),
            ideographic: line(b"ideo").unwrap_or(-descent),
        })
    });
    lines.unwrap_or_else(|| {
        let (ascent, descent) = ((em * 0.8).round(), (em * 0.2).round());
        BaseLines {
            ascent,
            descent,
            em_over: em * 0.8,
            hanging: ascent * 0.8,
            ideographic: -descent,
        }
    })
}

/// acrender: see `rounded_font_lines` (CSS px)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct FontLines {
    pub ascent: f32,
    /// The ascent and the descent
    pub height: f32,
    /// The `normal` line spacing
    pub spacing: f32,
}

/// acrender: the primary font of `layout` (the font of its first glyph run) as Blink's `FontMetrics`
/// rounds it: ascent, descent and line gap each to whole device pixels
pub(crate) fn rounded_font_lines<B: parley::Brush>(
    layout: &parley::Layout<B>,
    font_size: f32,
    scale: f32,
) -> Option<FontLines> {
    let font = layout.lines().next().and_then(|line| {
        line.items().find_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(run) => Some(run.run().font().clone()),
            parley::PositionedLayoutItem::InlineBox(_) => None,
        })
    })?;
    let font_ref = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    let metrics = Metrics::new(
        &font_ref,
        Size::new(font_size * scale),
        LocationRef::default(),
    );
    let (ascent, descent) = whole(&font.data, &metrics, font_size * scale);
    let height = ascent + descent;
    let spacing = height + metrics.leading.max(0.0).round();
    (height > 0.0).then(|| FontLines {
        ascent: ascent / scale,
        height: height / scale,
        spacing: spacing / scale,
    })
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    /// As in Chrome 159, where a line is a whole number of device pixels high
    #[test]
    fn lh_is_as_high_as_a_line() {
        lh_is_a_line_of("Go Mono");
    }

    #[test]
    fn lh_is_that_of_the_default_font_when_no_family_is_there() {
        lh_is_a_line_of("nosuch");
    }

    fn lh_is_a_line_of(family: &str) {
        let html = format!(
            "<!DOCTYPE html><div id=a style='font: 15px {family}'>\
            <div id=b>x<br>x<br>x</div><div id=c style='height: 3lh'></div></div>"
        );
        let at = |scale| Viewport::new(800, 600, scale, ColorScheme::Light);
        let config = DocumentConfig {
            viewport: Some(at(1.0)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(&html, config);
        let height = |doc: &BaseDocument, selector: &str| {
            let id = doc.query_selector(selector).unwrap().unwrap();
            doc.nodes[id].unrounded_layout().size.height
        };
        for scale in [1.0, 1.3, 2.0, 1.0] {
            doc.set_viewport(at(scale));
            doc.resolve(0.0);
            let (lines, lh) = (height(&doc, "#b"), height(&doc, "#c"));
            assert!((lines - lh).abs() < 0.01, "at {scale}: {lines} and {lh}");
        }
    }
}
