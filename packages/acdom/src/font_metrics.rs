//! acrender: the font metrics acss resolves font-relative lengths with (`ex`, `ch`, `cap`, `ic`,
//! `normal` line height), measured from the fonts text layout picks.

use std::sync::Mutex;

use parley::fontique::{Query, QueryFont, QueryStatus};
use parley::{FontContext, FontVariation};
use skrifa::MetadataProvider as _;
use skrifa::charmap::Charmap;
use skrifa::instance::{LocationRef, Size};
use skrifa::metrics::{GlyphMetrics, Metrics};

fn find_font_for(query: &mut Query, ch: char) -> Option<QueryFont> {
    let mut font = None;
    query.matches_with(|q_font: &QueryFont| {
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

/// Scales the advance the same way as Parley's shaped glyph advances (font units × size / upem)
/// rather than with skrifa's FreeType-compatible fixed-point scale, so that `ch`/`ic`
/// lengths exactly match the width of the corresponding laid-out text.
fn advance_of(
    query: &mut Query,
    ch: char,
    font_size: f32,
    variations: &[FontVariation],
) -> Option<f32> {
    let font = find_font_for(query, ch)?;
    let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let location = font_ref.axes().location(
        variations
            .iter()
            .map(|v| (skrifa::Tag::from_be_bytes(v.tag.to_bytes()), v.value)),
    );
    let location_ref = LocationRef::from(&location);
    let upem = Metrics::new(&font_ref, Size::unscaled(), location_ref).units_per_em;
    if upem == 0 {
        return None;
    }
    let glyph_metrics = GlyphMetrics::new(&font_ref, Size::unscaled(), location_ref);
    let char_map = Charmap::new(&font_ref);
    let glyph_id = char_map.map(ch)?;
    let advance = glyph_metrics.advance_width(glyph_id)?;
    Some(advance * (font_size / upem as f32))
}

fn metrics_of(
    query: &mut Query,
    ch: char,
    font_size: Size,
    variations: &[FontVariation],
) -> Option<(f32, Option<f32>, Option<f32>)> {
    let font = find_font_for(query, ch)?;
    let font_ref = skrifa::FontRef::from_index(font.blob.as_ref(), font.index).ok()?;
    let location = font_ref.axes().location(
        variations
            .iter()
            .map(|v| (skrifa::Tag::from_be_bytes(v.tag.to_bytes()), v.value)),
    );
    let location_ref = LocationRef::from(&location);
    let metrics = Metrics::new(&font_ref, font_size, location_ref);
    // Line spacing as Parley's LineHeight::NORMAL lays out a line: ascent + descent + leading
    let spacing = metrics.ascent - metrics.descent + metrics.leading;
    Some((spacing, metrics.x_height, metrics.cap_height))
}

struct Measured {
    line_spacing: Option<f32>,
    x_height: Option<f32>,
    cap_height: Option<f32>,
    zero_advance: Option<f32>,
    ic_advance: Option<f32>,
}

fn measure(query: &mut Query, font_size: f32, variations: &[FontVariation]) -> Measured {
    let zero_advance = advance_of(query, '0', font_size, variations);
    let ic_advance = advance_of(query, '\u{6C34}', font_size, variations);
    let (line_spacing, x_height, cap_height) =
        match metrics_of(query, ' ', Size::new(font_size), variations) {
            Some((spacing, x_height, cap_height)) => (Some(spacing), x_height, cap_height),
            None => (None, None, None),
        };
    Measured {
        line_spacing: line_spacing.filter(|s| *s > 0.0),
        x_height,
        cap_height,
        zero_advance,
        ic_advance,
    }
}

/// acrender: font metrics for acss (`ex`, `ch`, `cap`, `ic`); the font is described by acss's
/// computed font values. `ch` / `ic` advances are scaled like Parley's shaped glyph advances, so
/// those lengths match the width of the laid-out text.
pub(crate) fn acss_font_metrics(
    font_ctx: &Mutex<FontContext>,
    face: &acss::FontFace,
    font_size: f32,
) -> Option<acss::FontMetrics> {
    use crate::acss_to_parley::parley::{FontStyle, FontWeight, FontWidth, Tag};
    use parley::fontique::Attributes;

    let mut font_ctx = font_ctx.lock().ok()?;
    let font_ctx = &mut *font_ctx;
    let mut query = font_ctx.collection.query(&mut font_ctx.source_cache);
    // the same family mapping as text layout's, so `ex` / `ch` measure the font text uses
    let families = face
        .family
        .0
        .iter()
        .map(crate::acss_to_parley::query_font_family);
    query.set_families(families);
    query.set_attributes(Attributes {
        width: FontWidth::from_percentage(face.width / 100.0),
        weight: FontWeight::new(face.weight),
        style: match face.style {
            acss::ComputedFontStyle::Normal => FontStyle::Normal,
            acss::ComputedFontStyle::Italic => FontStyle::Italic,
            acss::ComputedFontStyle::Oblique(angle) => {
                FontStyle::Oblique(Some(angle.unwrap_or(14.0)))
            }
        },
    });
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
    let measured = measure(&mut query, font_size, &variations);
    Some(acss::FontMetrics {
        line_spacing: measured.line_spacing,
        x_height: measured.x_height.filter(|xh| *xh != 0.0),
        zero_advance: measured.zero_advance,
        cap_height: measured.cap_height,
        ic_width: measured.ic_advance,
    })
}

/// acrender: the height of the primary font of `layout` (the font of its first glyph run) and its
/// `normal` line spacing, as Blink's `FontMetrics` rounds them: ascent, descent and line gap each
/// to whole device pixels (CSS px)
pub(crate) fn rounded_font_lines<B: parley::Brush>(
    layout: &parley::Layout<B>,
    font_size: f32,
    scale: f32,
) -> Option<(f32, f32)> {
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
    let height = metrics.ascent.round() + (-metrics.descent).round();
    let spacing = height + metrics.leading.max(0.0).round();
    (height > 0.0).then(|| (height / scale, spacing / scale))
}
