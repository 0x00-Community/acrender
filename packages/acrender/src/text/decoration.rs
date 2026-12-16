use acde_scene::PaintScene;
use acdom::acss::properties::keywords::TextDecorationStyle;
use acdom::acss::values::calc::ComputedLp;
use acdom::acss::values::decoration::{ComputedThickness, DecorationLine, ThicknessOf};
use acdom::acss::values::display::Display;
use acdom::acss::values::length::ComputedMargin;
use acdom::acss::values::text::{ComputedTextDecorationInset, TextDecorationInsetOf};
use acdom::{BaseDocument, NodeId};
use kurbo::{Affine, BezPath, Cap, Circle, Rect, Stroke};
use peniko::Fill;

use super::{WinAscentCache, win_ascent};
use crate::color::Color;
use crate::render::MOST_DASHES;
use crate::values;

/// Mirrors Blink's `SelectBestDashGap`: choose the gap length (as close as possible to
/// `gap_length`) that fits a whole number of `dash_length` dashes across `stroke_length`,
/// so dashes are evenly distributed and a dash lands at each end of the line.
fn select_best_dash_gap(stroke_length: f64, dash_length: f64, gap_length: f64) -> f64 {
    let available_length = stroke_length + gap_length;
    let min_num_dashes = (available_length / (dash_length + gap_length)).floor();
    let max_num_dashes = min_num_dashes + 1.0;
    let min_num_gaps = min_num_dashes - 1.0;
    let max_num_gaps = max_num_dashes - 1.0;
    if min_num_gaps < 1.0 {
        return gap_length;
    }
    let min_gap = (stroke_length - min_num_dashes * dash_length) / min_num_gaps;
    let max_gap = (stroke_length - max_num_dashes * dash_length) / max_num_gaps;
    if max_gap <= 0.0 || (min_gap - gap_length).abs() < (max_gap - gap_length).abs() {
        min_gap
    } else {
        max_gap
    }
}

/// A text decoration resolved from a single "decorating box" (an element that
/// sets `text-decoration-line`), ready to be drawn over a glyph run. Because the
/// `text-decoration-*` properties do not inherit, decorations are propagated from
/// ancestors rather than inherited, so a run may be covered by several of these.
///
/// Only the run-independent (style-derived) values are stored here so an instance
/// can be cached on the ancestor stack and reused across every run within the same
/// decorating box. The `text-decoration-inset` and `text-underline-offset` values
/// depend on the run's advance/font-size and are resolved lazily when drawing.
#[derive(Clone)]
pub(super) struct ResolvedDecoration {
    /// The lines drawn: [`UNDERLINE`] | [`OVERLINE`] | [`LINE_THROUGH`]
    pub(super) line: u8,
    pub(super) style: TextDecorationStyle,
    pub(super) color: Color,
    pub(super) thickness: ComputedThickness,
    /// The decorating box's effective zoom (acss lengths are unzoomed)
    pub(super) zoom: f32,
    /// `text-underline-offset`; `None` for `auto`. Resolved per run.
    pub(super) underline_offset: Option<ComputedLp>,
    /// Whether `text-underline-position: under` is in effect.
    pub(super) underline_under: bool,
    /// Whether `text-underline-position: from-font` is in effect.
    pub(super) underline_from_font: bool,
    /// `text-decoration-inset`. Resolved per run.
    pub(super) inset: ComputedTextDecorationInset,
}

/// acss's `text-decoration-line` bits (`underline overline line-through blink`)
const UNDERLINE: u8 = 1;
const OVERLINE: u8 = 2;
const LINE_THROUGH: u8 = 4;

/// An element on the current ancestor path (inline root -> run node), caching the
/// values resolved from its computed style so descending into the same node across
/// consecutive runs doesn't re-resolve them.
pub(super) struct DecorationStackEntry {
    pub(super) node_id: NodeId,
    /// This node's (inherited) glyph colour, used for the glyphs of runs whose
    /// innermost node is this one: `-webkit-text-fill-color`, which is `color` unless set
    /// (its initial `currentcolor`).
    pub(super) text_color: Color,
    /// The decoration this node introduces as a decorating box, if any.
    pub(super) decoration: Option<ResolvedDecoration>,
}

/// Resolve the cached style values for a single node into a [`DecorationStackEntry`].
pub(super) fn resolve_decoration_entry(
    doc: &BaseDocument,
    node_id: NodeId,
) -> DecorationStackEntry {
    let Some(style) = doc.get_node(node_id).and_then(|node| node.style()) else {
        return DecorationStackEntry {
            node_id,
            text_color: Color::BLACK,
            decoration: None,
        };
    };

    let g = &style.groups;
    let fill = g._webkit_text_fill_color().resolve(style.color());
    let text_color = values::srgb(&fill);
    // acrender: light text on what prints as a white background is darkened (print economy)
    let text_color = if values::prints_economy(doc, style) {
        crate::color::text_for_white_background(text_color)
    } else {
        text_color
    };

    // spelling-error / grammar-error (and blink) draw no line
    let line = match g.text_decoration_line() {
        DecorationLine::Lines(bits) => bits & (UNDERLINE | OVERLINE | LINE_THROUGH),
        DecorationLine::SpellingError | DecorationLine::GrammarError => 0,
    };
    // Decorations propagate through the box tree, and a `display: contents` element
    // generates no box, so its decorations have no effect on descendants.
    let is_contents = matches!(g.display(), Display::Contents);
    let decoration = (!is_contents && line != 0).then(|| {
        // `text-decoration-color: currentColor` (the initial value) resolves against
        // the decorating box's own colour, not the descendant run's; acrender: its glyph
        // colour (`-webkit-text-fill-color`), as Chrome 158 paints it
        let color = values::color_against(g.text_decoration_color(), &fill);
        let position = g.text_underline_position();

        ResolvedDecoration {
            line,
            style: *g.text_decoration_style(),
            color,
            thickness: g.text_decoration_thickness().clone(),
            zoom: style.effective_zoom(),
            underline_offset: match g.text_underline_offset() {
                ComputedMargin::Lp(lp) => Some(lp.clone()),
                ComputedMargin::Auto => None,
            },
            underline_under: position.line == Some(true),
            underline_from_font: position.line == Some(false),
            inset: g.text_decoration_inset().clone(),
        }
    });

    DecorationStackEntry {
        node_id,
        text_color,
        decoration,
    }
}

/// The run-dependent geometry used to position and size a decoration, captured from a
/// single glyph run. Firefox draws a decoration once for the whole decorating box using
/// the box's own font, so we prefer the values from a run whose innermost node *is* the
/// decorating box (its own text), falling back to the first run it covers.
#[derive(Clone)]
pub(super) struct DecorationRunGeometry {
    /// The baseline the decoration is positioned from (the run's own, `vertical-align`
    /// shifted, baseline).
    pub(super) baseline: f32,
    pub(super) ascent: f32,
    pub(super) descent: f32,
    pub(super) underline_offset: f32,
    pub(super) underline_size: f32,
    pub(super) strikethrough_size: f32,
    pub(super) font: parley::FontData,
    pub(super) font_size: f32,
    pub(super) css_font_size: f64,
}

/// A decoration accumulated across the runs of a single line for one decorating box.
///
/// The `text-decoration-*` properties describe the whole box, so we gather the horizontal
/// extent it covers on the line (`min_x`/`max_x`) and the font geometry to draw with, then
/// paint a single line spanning the box rather than one segment per run.
pub(super) struct LineDecoration {
    pub(super) node_id: NodeId,
    /// acrender: how far the relatively positioned spans of the runs it is drawn under move them
    /// (device px)
    pub(super) shift: kurbo::Vec2,
    pub(super) deco: ResolvedDecoration,
    pub(super) min_x: f64,
    pub(super) max_x: f64,
    /// Geometry from a run whose innermost node is the decorating box itself.
    pub(super) own: Option<DecorationRunGeometry>,
    /// Geometry from the first run the box covers (fallback when it has no own text on
    /// this line, e.g. it only wraps differently-sized descendants).
    pub(super) first: Option<DecorationRunGeometry>,
}

/// Resolve the CSS `text-decoration-thickness` to a device-pixel size.
///
/// - Percentages are resolved against the font size,
/// - `from-font` uses the metrics from Parley,
/// - `auto` uses a thickness of `font-size / 10` (minimum: 1px).
///
/// The result is floored to a whole number of device pixels (minimum 1), matching
/// browsers, which snap decoration thickness to whole pixels.
fn decoration_size(
    thickness: &ComputedThickness,
    zoom: f32,
    metric_size: f32,
    css_font_size: f64,
    scale: f64,
) -> f32 {
    (match thickness {
        ThicknessOf::Length(lp) => values::resolve(lp, css_font_size as f32, zoom) as f64 * scale,
        ThicknessOf::FromFont => metric_size as f64,
        ThicknessOf::Auto => (css_font_size / 10.0).max(1.0) * scale,
    })
    .floor()
    .max(1.0) as f32
}

/// Draws a single decoration line of the given `text-decoration-style` spanning
/// `[x0, x0 + width]`. `baseline` is the line's baseline and `offset` positions the line
/// relative to it (`y = baseline - offset + size / 2`, growing downward). Geometry is built
/// explicitly (rather than relying on backend dash support) so it renders consistently
/// across renderers.
///
/// `double_dir` points away from the text (`+1` = down, `-1` = up) and is used to place the
/// second line of a `double` decoration.
#[allow(clippy::too_many_arguments)]
fn draw_decoration_line(
    scene: &mut impl PaintScene,
    transform: Affine,
    scale: f64,
    x0: f64,
    width: f64,
    baseline: f32,
    offset: f32,
    size: f32,
    brush: &acde_scene::Paint,
    double_dir: f64,
    deco_style: TextDecorationStyle,
    inset_start: f64,
    inset_end: f64,
    screen: &crate::render::Screen<'_>,
) {
    // Inset the line from the box's start/end edges (assumes LTR: start is the left edge).
    // Negative insets extend the line past the text.
    let x = x0 + inset_start;
    let w = width - inset_start - inset_end;
    if w <= 0.0 {
        return;
    }
    let y = (baseline - offset + size / 2.0) as f64;
    let size = size as f64;
    let butt_stroke = Stroke::new(size).with_caps(Cap::Butt);
    // acrender: dots, dashes and waves are made only from `lo` to `hi`, where they show
    let (lo, hi) = match deco_style {
        TextDecorationStyle::Dotted | TextDecorationStyle::Dashed | TextDecorationStyle::Wavy => {
            let line = Rect::new(x, y - 3.0 * size, x + w, y + 3.0 * size);
            let visible = screen.part(transform, line, 4.0 * size + 1.0);
            match (visible.y0..=visible.y1).contains(&y) {
                true => (visible.x0, visible.x1),
                false => return,
            }
        }
        _ => (x, x + w),
    };

    match deco_style {
        // `solid`
        TextDecorationStyle::Solid => {
            let line = kurbo::Line::new((x, y), (x + w, y));
            scene.stroke(&butt_stroke, transform, brush, None, &line);
        }
        // Two lines, each `size` thick, separated by a 1px (CSS) gap. This
        // matches Chrome, where the second line is offset by `thickness + 1px`
        // and sits further from the text (below for underline, above for
        // overline).
        TextDecorationStyle::Double => {
            let one_css_px = scale;
            for cy in [y, y + double_dir * (size + one_css_px)] {
                let line = kurbo::Line::new((x, cy), (x + w, cy));
                scene.stroke(&butt_stroke, transform, brush, None, &line);
            }
        }
        // Round dots (diameter = line thickness) spaced one dot apart.
        TextDecorationStyle::Dotted => {
            let radius = size / 2.0;
            let step = 2.0 * size;
            let first = ((lo - x - 2.0 * radius) / step).ceil().max(0.0);
            let mut cx = x + radius + first * step;
            // acrender: too many dots show, and Chrome draws a dotted line solid
            if ((x + w - radius).min(hi + radius) - cx) / step > MOST_DASHES {
                let line = kurbo::Line::new((x, y), (x + w, y));
                scene.stroke(&butt_stroke, transform, brush, None, &line);
                return;
            }
            while cx <= x + w - radius && cx <= hi + radius {
                let dot = Circle::new((cx, y), radius);
                scene.fill(Fill::NonZero, transform, brush, None, &dot);
                cx += step;
            }
        }
        // Dashes as filled rectangles. Dash/gap lengths are relative to the
        // thickness (matching Blink): thinner lines use proportionally longer
        // dashes and gaps so they don't read as dotted or solid.
        TextDecorationStyle::Dashed => {
            let (dash_ratio, gap_ratio) = if size >= 3.0 { (2.0, 1.0) } else { (3.0, 2.0) };
            let dash = size * dash_ratio;
            let nominal_gap = size * gap_ratio;
            // Nudge the gap so a whole number of dashes fits the run evenly.
            let gap = if w > 2.0 * dash {
                select_best_dash_gap(w, dash, nominal_gap)
            } else {
                nominal_gap
            };
            let first = ((lo - x - dash) / (dash + gap)).floor().max(0.0);
            let mut dx = x + first * (dash + gap);
            // acrender: too many dashes show, and Chrome draws a dashed line not at all
            if ((x + w).min(hi) - dx) / (dash + gap) > MOST_DASHES {
                return;
            }
            while dx < x + w && dx <= hi {
                let end = (dx + dash).min(x + w);
                let rect = Rect::new(dx, y - size / 2.0, end, y + size / 2.0);
                scene.fill(Fill::NonZero, transform, brush, None, &rect);
                dx += dash + gap;
            }
        }
        // A squiggle built from alternating quadratic Béziers.
        TextDecorationStyle::Wavy => {
            let amplitude = size;
            let half_wave = (2.0 * size).max(1.0);
            // acrender: from the first whole wave that reaches `lo`, so it keeps its phase
            let first = ((lo - x) / (2.0 * half_wave)).floor().max(0.0) * 2.0;
            let mut px = x + first * half_wave;
            // acrender: too many waves show to make: the band they fill, as squeezed waves do
            // (Chrome tiles one wave instead, so never gives up on them)
            if ((x + w).min(hi + half_wave) - px) / half_wave > MOST_DASHES {
                let band = Rect::new(
                    px.max(x),
                    y - amplitude - size / 2.0,
                    x + w,
                    y + amplitude + size / 2.0,
                );
                scene.fill(Fill::NonZero, transform, brush, None, &band);
                return;
            }
            let mut path = BezPath::new();
            path.move_to((px, y));
            let mut up = true;
            while px < x + w && px <= hi + half_wave {
                let nx = (px + half_wave).min(x + w);
                // A quad Bézier reaches half the control-point offset at its
                // midpoint, so use `2 * amplitude` to hit the target peak.
                let ctrl_y = if up {
                    y - 2.0 * amplitude
                } else {
                    y + 2.0 * amplitude
                };
                path.quad_to(((px + nx) / 2.0, ctrl_y), (nx, y));
                px = nx;
                up = !up;
            }
            let stroke = Stroke::new(size).with_caps(Cap::Round);
            scene.stroke(&stroke, transform, brush, None, &path);
        }
    }
}

/// Paint the decorations accumulated for one line, one line per decorating box.
#[allow(clippy::too_many_arguments)]
pub(super) fn flush_line_decorations(
    scene: &mut impl PaintScene,
    transform: Affine,
    scale: f64,
    deco_boxes: &[LineDecoration],
    win_ascent_ratios: &mut WinAscentCache,
    inline_root_id: NodeId,
    line_baseline: f32,
    masked: bool,
    screen: &crate::render::Screen<'_>,
) {
    // Draw innermost boxes first so ancestors' decorations paint on top, matching the
    // per-run drawing order this replaced (`stack.iter().rev()`).
    for acc in deco_boxes.iter().rev() {
        let transform = transform * Affine::translate(acc.shift);
        let deco = &acc.deco;
        // Prefer the decorating box's own font; fall back to the first run it covers.
        let geom = match (&acc.own, &acc.first) {
            (Some(own), _) => own.clone(),
            (None, Some(first)) => {
                let mut geom = first.clone();
                // A descendant run's baseline may be shifted by `vertical-align`, but the
                // decoration is positioned from the decorating box's own baseline. For the
                // inline root that is the line's baseline.
                if acc.node_id == inline_root_id {
                    geom.baseline = line_baseline;
                }
                geom
            }
            (None, None) => continue,
        };
        let geom = &geom;
        let width = acc.max_x - acc.min_x;
        if width <= 0.0 {
            continue;
        }
        let brush = acde_scene::Paint::from(if masked { Color::BLACK } else { deco.color });

        // `text-decoration-inset` shortens (or, when negative, extends) the line from the
        // inline-start/end edges. Percentages resolve against the decoration line length
        // (the box's total advance on this line); `auto` is no inset.
        let (inset_start, inset_end) = match &deco.inset {
            TextDecorationInsetOf::Sides(start, end) => {
                // The extent is in device pixels; convert to CSS pixels so the resolved
                // result can be scaled back.
                let line_length = (width / scale) as f32;
                (
                    values::resolve(start, line_length, deco.zoom) as f64 * scale,
                    values::resolve(end, line_length, deco.zoom) as f64 * scale,
                )
            }
            TextDecorationInsetOf::Auto => (0.0, 0.0),
        };

        if deco.line & UNDERLINE != 0 {
            let size = decoration_size(
                &deco.thickness,
                deco.zoom,
                geom.underline_size,
                geom.css_font_size,
                scale,
            );

            // `text-underline-offset` moves the underline away from the text. `auto` keeps
            // the font's suggested position; otherwise it resolves against the font size
            // (percentages relative to 1em).
            let extra_underline_offset = deco
                .underline_offset
                .as_ref()
                .map(|lp| values::resolve(lp, geom.css_font_size as f32, deco.zoom) as f64 * scale)
                .unwrap_or(0.0);

            // `text-underline-position: under` places the underline below the glyph box
            // (below descenders) rather than at the font's suggested position near the
            // alphabetic baseline. We anchor the top of the line at the descent so it clears
            // descending glyphs like "gqy".
            // An explicit offset under `auto` is taken from the alphabetic
            // baseline, as CSS and Chrome have it, not from the auto gap.
            let base_offset = if deco.underline_under {
                -geom.descent
            } else if deco.underline_offset.is_some() && !deco.underline_from_font {
                0.0
            } else {
                geom.underline_offset
            };
            let offset = base_offset - extra_underline_offset as f32;

            // A `double` underline extends downward, away from the text.
            draw_decoration_line(
                scene,
                transform,
                scale,
                acc.min_x,
                width,
                geom.baseline,
                offset,
                size,
                &brush,
                1.0,
                deco.style,
                inset_start,
                inset_end,
                screen,
            );
        }
        if deco.line & OVERLINE != 0 {
            // Fonts don't provide a dedicated overline metric, so reuse the underline
            // thickness. The line sits at the top of the "em box": its lower edge rests on
            // the ascent so it clears the glyphs, and it extends upward from there.
            //
            // Browsers use the OS/2 `usWinAscent` for this edge, which is taller than the
            // hhea-based ascent Parley reports; using the smaller value would draw the
            // overline too low. Fall back to Parley's ascent for fonts without a usable
            // OS/2 table.
            let size = decoration_size(
                &deco.thickness,
                deco.zoom,
                geom.underline_size,
                geom.css_font_size,
                scale,
            );
            let ascent =
                win_ascent(win_ascent_ratios, &geom.font, geom.font_size).unwrap_or(geom.ascent);
            let offset = ascent + size;

            // A `double` overline extends upward, away from the text.
            draw_decoration_line(
                scene,
                transform,
                scale,
                acc.min_x,
                width,
                geom.baseline,
                offset,
                size,
                &brush,
                -1.0,
                deco.style,
                inset_start,
                inset_end,
                screen,
            );
        }
        if deco.line & LINE_THROUGH != 0 {
            let size = decoration_size(
                &deco.thickness,
                deco.zoom,
                geom.strikethrough_size,
                geom.css_font_size,
                scale,
            );

            // Centre the line-through a third of the ascent above the baseline, matching
            // Chrome (which places it `2/3 * ascent` below the text-top). Parley's
            // `strikethrough_offset` (the font's `yStrikeoutPosition`) sits lower and would
            // draw the line too close to the baseline.
            let ascent =
                win_ascent(win_ascent_ratios, &geom.font, geom.font_size).unwrap_or(geom.ascent);
            let offset = ascent / 3.0 + size / 2.0;

            draw_decoration_line(
                scene,
                transform,
                scale,
                acc.min_x,
                width,
                geom.baseline,
                offset,
                size,
                &brush,
                1.0,
                deco.style,
                inset_start,
                inset_end,
                screen,
            );
        }
    }
}
