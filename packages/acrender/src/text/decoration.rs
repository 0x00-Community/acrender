use acde_scene::PaintScene;
use acdom::acss::ComputedStyle;
use acdom::acss::properties::keywords::{BoxDecorationBreak, Direction, TextDecorationStyle};
use acdom::acss::values::AbsoluteColor;
use acdom::acss::values::calc::ComputedLp;
use acdom::acss::values::decoration::{ComputedThickness, DecorationLine, ThicknessOf};
use acdom::acss::values::display::Display;
use acdom::acss::values::length::ComputedMargin;
use acdom::acss::values::text::{ComputedTextDecorationInset, TextDecorationInsetOf};
use acdom::maps::HashMap;
use acdom::node::TextLayout;
use acdom::{BaseDocument, NodeId};
use kurbo::{Affine, BezPath, Cap, Circle, Rect, Shape, Stroke};
use parley::PositionedLayoutItem;
use peniko::Fill;

use super::ink::{self, InkCache, InkRun};
use super::snap_to_device;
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
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ResolvedDecoration {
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
    /// acrender: the side of vertical lines whose boxes stand on their middles that an underline is on
    pub(super) underline_side: Option<LineSide>,
    /// `text-decoration-inset`. Resolved per line.
    pub(super) inset: ComputedTextDecorationInset,
    /// Whether each line has both insets (`box-decoration-break: clone`)
    pub(super) cloned: bool,
    /// Whether the start of the box is on the right
    pub(super) rtl: bool,
}

/// acrender: the side of a vertical line, which is under the text at the left and over it at the right
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum LineSide {
    Left,
    Right,
    /// Right for Japanese and Korean, left for others
    OfLanguage,
}

impl LineSide {
    fn is_over(self, language: Option<&str>) -> bool {
        match self {
            LineSide::Left => false,
            LineSide::Right => true,
            LineSide::OfLanguage => {
                let language = language.and_then(|language| language.split('-').next());
                language.is_some_and(|own| {
                    own.eq_ignore_ascii_case("ja") || own.eq_ignore_ascii_case("ko")
                })
            }
        }
    }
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
    /// acrender: whether it is the node as the first line of its block has it
    pub(super) first_line: bool,
    /// This node's (inherited) glyph colour, used for the glyphs of runs whose
    /// innermost node is this one: `-webkit-text-fill-color`, which is `color` unless set
    /// (its initial `currentcolor`).
    pub(super) text_color: Color,
    /// The decoration this node introduces as a decorating box, if any.
    pub(super) decoration: Option<ResolvedDecoration>,
    /// acrender: of the nearest inline element from this one out that has a box of its own, how far
    /// that is over its text (`Node::over_text`), and whether this is the inline root or in it
    pub(super) around: Option<(NodeId, f32)>,
    pub(super) in_lines: bool,
}

/// Resolve the cached style values for a single node into a [`DecorationStackEntry`].
pub(super) fn resolve_decoration_entry(
    doc: &BaseDocument,
    brush: acdom::node::TextBrush,
) -> DecorationStackEntry {
    let acdom::node::TextBrush {
        id: node_id,
        first_line,
    } = brush;
    let Some(style) = doc.text_style(brush) else {
        return DecorationStackEntry {
            node_id,
            first_line,
            text_color: Color::BLACK,
            decoration: None,
            around: None,
            in_lines: false,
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

    // Decorations propagate through the box tree, and a `display: contents` element
    // generates no box, so its decorations have no effect on descendants.
    let is_contents = matches!(g.display(), Display::Contents);
    // `text-decoration-color: currentColor` (the initial value) resolves against
    // the decorating box's own colour, not the descendant run's; acrender: its glyph
    // colour (`-webkit-text-fill-color`), as Chrome 158 paints it
    let decoration = (!is_contents)
        .then(|| resolved_decoration(style, &fill))
        .flatten();

    DecorationStackEntry {
        node_id,
        first_line,
        text_color,
        decoration,
        around: None,
        in_lines: false,
    }
}

/// The decoration that `style` gives, in `current` where it has no colour of its own
pub(crate) fn resolved_decoration(
    style: &ComputedStyle,
    current: &AbsoluteColor,
) -> Option<ResolvedDecoration> {
    let g = &style.groups;
    // spelling-error / grammar-error (and blink) draw no line
    let line = match g.text_decoration_line() {
        DecorationLine::Lines(bits) => bits & (UNDERLINE | OVERLINE | LINE_THROUGH),
        DecorationLine::SpellingError | DecorationLine::GrammarError => 0,
    };
    (line != 0).then(|| {
        let color = values::color_against(g.text_decoration_color(), current);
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
            underline_side: acdom::node::stands_on_middles(style).then_some(match position.side {
                Some(true) => LineSide::Right,
                Some(false) => LineSide::Left,
                None => LineSide::OfLanguage,
            }),
            inset: g.text_decoration_inset().clone(),
            cloned: *g.box_decoration_break() == BoxDecorationBreak::Clone,
            rtl: *g.direction() == Direction::Rtl,
        }
    })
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
    pub(super) font_size: f32,
    pub(super) css_font_size: f64,
}

/// acrender: how far apart (device px) runs are that are next to each other all the same
const BESIDE: f64 = 0.5;

/// A decoration accumulated across the runs of a single line for one decorating box.
///
/// The `text-decoration-*` properties describe the whole box, so we gather the horizontal
/// extent it covers on the line and the font geometry to draw with, then paint a single line
/// spanning the box rather than one segment per run.
pub(super) struct LineDecoration {
    pub(super) node_id: NodeId,
    /// acrender: whether it is of the box as `::first-line` has it
    pub(super) first_line: bool,
    /// acrender: how far the relatively positioned spans of the runs it is drawn under move them
    /// (device px)
    pub(super) shift: kurbo::Vec2,
    pub(super) deco: ResolvedDecoration,
    /// acrender: the stretches of the line with its text, next to each other or apart: as in Chrome no
    /// line goes on under the padding and the margins of elements in it, or under pictures and other boxes
    pub(super) covered: Vec<(f64, f64)>,
    /// Geometry from a run whose innermost node is the decorating box itself.
    pub(super) own: Option<DecorationRunGeometry>,
    /// Geometry from the first run the box covers (fallback when it has no own text on
    /// this line, e.g. it only wraps differently-sized descendants).
    pub(super) first: Option<DecorationRunGeometry>,
    /// acrender: the stretches under highlighted text, and the colour that has there
    pub(super) selected: Vec<(f64, f64, Color)>,
    /// acrender: its runs that lines are left out around (by their place in the line's list)
    pub(super) runs: Vec<usize>,
}

impl LineDecoration {
    /// acrender: takes in the stretch from `x0` to `x1`, which a run or a room of the line is on
    pub(super) fn cover(&mut self, x0: f64, x1: f64) {
        match self.covered.last_mut() {
            Some(last) if x0 >= last.0 && x0 <= last.1 + BESIDE => last.1 = last.1.max(x1),
            _ => self.covered.push((x0, x1)),
        }
    }

    /// acrender: the stretches it is drawn on, in order, none of them next to another
    fn stretches(&self) -> Vec<(f64, f64)> {
        let mut sorted = self.covered.clone();
        sorted.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut stretches: Vec<(f64, f64)> = Vec::new();
        for (x0, x1) in sorted {
            match stretches.last_mut() {
                Some(last) if x0 <= last.1 + BESIDE => last.1 = last.1.max(x1),
                _ => stretches.push((x0, x1)),
            }
        }
        stretches
    }

    /// acrender: the stretches of the line in each colour: its own, and those of selected text
    fn parts(&self, color: Color) -> Vec<(Color, Vec<(f64, f64)>)> {
        let all = vec![(f64::NEG_INFINITY, f64::INFINITY)];
        if self.selected.is_empty() {
            return vec![(color, all)];
        }
        let mut selected: Vec<_> = self.selected.iter().map(|&(x0, x1, _)| (x0, x1)).collect();
        selected.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut parts = vec![(color, ink::without(&all, &selected))];
        parts.extend(
            self.selected
                .iter()
                .map(|&(x0, x1, color)| (color, vec![(x0, x1)])),
        );
        parts
    }
}

/// acrender: the lines of the text that a decorating box draws under, and how wide it is on all of them
/// together (device px)
pub(super) struct Across {
    first: usize,
    last: usize,
    width: f64,
}

impl Across {
    /// Those of the text of `node`, the inline root of `text` or a box in it or around it
    pub(super) fn of(doc: &BaseDocument, text: &TextLayout, node: NodeId) -> Self {
        let rtl = text.layout.is_rtl();
        let mut found: Option<Self> = None;
        let mut known: HashMap<NodeId, bool> = HashMap::default();
        for (index, line) in text.layout.lines().enumerate() {
            let strip = acdom::node::hanging_white_space(&line, rtl);
            let mut ends: Option<(f32, f32)> = None;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let id = run.style().brush.id;
                let is_under = *known.entry(id).or_insert_with(|| {
                    let boxes = std::iter::successors(doc.get_node(id), |at| at.decorated_around());
                    boxes.into_iter().any(|at| at.id == node)
                });
                let whole = (run.offset(), run.offset() + run.advance());
                if is_under && let Some((x0, x1)) = without_hanging(doc, id, whole, strip) {
                    ends = Some(ends.map_or((x0, x1), |(a, b)| (a.min(x0), b.max(x1))));
                }
            }
            let Some((x0, x1)) = ends else {
                continue;
            };
            let found = found.get_or_insert(Self {
                first: index,
                last: index,
                width: 0.0,
            });
            found.last = index;
            found.width += f64::from(x1 - x0);
        }
        found.unwrap_or(Self {
            first: 0,
            last: 0,
            width: 0.0,
        })
    }
}

/// acrender: the part of a run of the text of `node`, from `x0` to `x1`, that lines are drawn under: not the
/// white space (`strip`) the line ends with, unless it is kept
pub(super) fn without_hanging(
    doc: &BaseDocument,
    node: NodeId,
    (x0, x1): (f32, f32),
    strip: Option<(f32, f32)>,
) -> Option<(f32, f32)> {
    let keeps = (doc.get_node(node)).is_some_and(|node| node.preserves_white_space());
    match keeps {
        true => Some((x0, x1)),
        false => acdom::node::outside_hanging(x0, x1, strip),
    }
}

impl ResolvedDecoration {
    /// acrender: how much shorter the line is at its left and its right end on the line `index`, where it
    /// is `width` wide (device px), as in Chrome 159: the insets are at the start of the first line of the
    /// box and at the end of the last one, and percentages are of all its lines
    fn insets(
        &self,
        index: usize,
        width: f64,
        scale: f64,
        across: impl FnOnce() -> Option<Across>,
    ) -> [f64; 2] {
        let none = |inset: &ComputedLp| {
            [0.0, 100.0].map(|all| values::resolve(inset, all, self.zoom)) == [0.0; 2]
        };
        let sides = match &self.inset {
            TextDecorationInsetOf::Auto => [None; 2],
            TextDecorationInsetOf::Sides(start, end) if none(start) && none(end) => {
                return [0.0; 2];
            }
            TextDecorationInsetOf::Sides(start, end) => [Some(start), Some(end)],
        };
        let across = (!self.cloned).then(across).flatten().unwrap_or(Across {
            first: index,
            last: index,
            width,
        });
        let of = |side: usize, at: usize| match sides[side] {
            _ if at != index => 0.0,
            Some(inset) => {
                let all = (across.width / scale) as f32;
                values::resolve(inset, all, self.zoom) as f64 * scale
            }
            None => scale,
        };
        let [start, end] = [of(0, across.first), of(1, across.last)];
        match self.rtl {
            true => [end, start],
            false => [start, end],
        }
    }
}

/// Resolve the CSS `text-decoration-thickness` to a device-pixel size.
///
/// - Percentages are resolved against the font size,
/// - `from-font` uses the metrics from Parley,
/// - `auto` uses a thickness of `font-size / 10`.
///
/// acrender: what the line is placed by, and what it is painted with: floored to a whole number of
/// device pixels (minimum 1), which a length is from the start, but a wave drawn by the font's
/// thickness is as thick as that.
fn decoration_size(
    thickness: &ComputedThickness,
    style: TextDecorationStyle,
    zoom: f32,
    metric_size: f32,
    css_font_size: f64,
    scale: f64,
) -> (f64, f64) {
    let thickness = match thickness {
        ThicknessOf::Length(lp) => {
            let length = values::resolve(lp, css_font_size as f32, zoom) as f64 * scale;
            // a hair of rounding error is no less of a pixel
            (length + 1e-3).floor().max(1.0)
        }
        ThicknessOf::FromFont => metric_size as f64,
        ThicknessOf::Auto => css_font_size / 10.0 * scale,
    };
    let painted = match style {
        TextDecorationStyle::Wavy => thickness,
        _ => thickness.floor(),
    };
    (thickness, painted.max(1.0))
}

/// acrender: draws the `stretches` of a decoration line (see [`draw_pattern`]): dots, dashes and
/// waves are made for the whole of it and clipped, so they are where they are without the gaps
#[allow(clippy::too_many_arguments)]
fn draw_decoration_line(
    scene: &mut impl PaintScene,
    transform: Affine,
    (start, end): (f64, f64),
    (top, size): (f64, f64),
    stretches: &[(f64, f64)],
    brush: &acde_scene::Paint,
    double_dir: f64,
    deco_style: TextDecorationStyle,
    screen: &crate::render::Screen<'_>,
) {
    let whole = matches!(stretches, [(x0, x1)] if *x0 <= start && *x1 >= end);
    let clips = match deco_style {
        TextDecorationStyle::Solid | TextDecorationStyle::Double => false,
        // a wave ends in the middle of a period
        TextDecorationStyle::Wavy => true,
        _ => !whole,
    };
    if clips {
        let mut clip = BezPath::new();
        let tall = 6.0 * size + 6.0;
        for &(x0, x1) in stretches {
            let (x0, x1) = (x0.max(start), x1.min(end));
            if x1 > x0 {
                clip.extend(Rect::new(x0, top - tall, x1, top + tall).to_path(0.1));
            }
        }
        scene.push_clip_layer(Fill::NonZero, transform, &clip);
    }
    draw_pattern(
        scene,
        transform,
        start,
        end - start,
        top,
        size,
        stretches,
        brush,
        double_dir,
        deco_style,
        screen,
    );
    if clips {
        scene.pop_layer();
    }
}

/// Draws a single decoration line of the given `text-decoration-style` spanning
/// `[x, x + w]`, its upper edge at `top`; acrender: only its `stretches` (in order). Geometry is built
/// explicitly (rather than relying on backend dash support) so it renders consistently
/// across renderers.
///
/// `double_dir` points away from the text (`+1` = down, `-1` = up) and is used to place the
/// second line of a `double` decoration.
#[allow(clippy::too_many_arguments)]
fn draw_pattern(
    scene: &mut impl PaintScene,
    transform: Affine,
    x: f64,
    w: f64,
    top: f64,
    size: f64,
    stretches: &[(f64, f64)],
    brush: &acde_scene::Paint,
    double_dir: f64,
    deco_style: TextDecorationStyle,
    screen: &crate::render::Screen<'_>,
) {
    if w <= 0.0 {
        return;
    }
    let y = top + size / 2.0;
    let butt_stroke = Stroke::new(size).with_caps(Cap::Butt);
    // acrender: dots, dashes and waves are made only from `lo` to `hi`, where they show
    let (lo, hi) = match deco_style {
        TextDecorationStyle::Dotted | TextDecorationStyle::Dashed | TextDecorationStyle::Wavy => {
            let line = Rect::new(x, y - 3.0 * size, x + w, y + 3.0 * size);
            let visible = screen.part(transform, line, 4.0 * size + 3.0);
            match (visible.y0..=visible.y1).contains(&y) {
                true => (visible.x0, visible.x1),
                false => return,
            }
        }
        _ => (x, x + w),
    };

    // acrender: a straight line is its stretches (the others are made whole, see above)
    let pieces = || {
        let inside = |&(x0, x1): &(f64, f64)| (x0.max(x), x1.min(x + w));
        stretches.iter().map(inside).filter(|(x0, x1)| x1 > x0)
    };
    match deco_style {
        // `solid`
        TextDecorationStyle::Solid => {
            for (x0, x1) in pieces() {
                let line = kurbo::Line::new((x0, y), (x1, y));
                scene.stroke(&butt_stroke, transform, brush, None, &line);
            }
        }
        // Two lines, each `size` thick, separated by a gap of a device pixel. This
        // matches Chrome, where the second line is offset by `thickness + 1`
        // and sits further from the text (below for underline, above for
        // overline).
        TextDecorationStyle::Double => {
            for cy in [y, y + double_dir * (size + 1.0)] {
                for (x0, x1) in pieces() {
                    let line = kurbo::Line::new((x0, cy), (x1, cy));
                    scene.stroke(&butt_stroke, transform, brush, None, &line);
                }
            }
        }
        // Round dots (diameter = line thickness) spaced about one dot apart, the last at the end.
        TextDecorationStyle::Dotted => {
            let radius = size / 2.0;
            let gap = match w > 2.0 * size {
                true => select_best_dash_gap(w, size, size),
                false => size,
            };
            let step = size + gap;
            let first = ((lo - x - 2.0 * radius) / step).ceil().max(0.0);
            let mut cx = x + radius + first * step;
            // acrender: too many dots show, and Chrome draws a dotted line solid
            if ((x + w - radius).min(hi + radius) - cx) / step > MOST_DASHES {
                let line = kurbo::Line::new((x, y), (x + w, y));
                scene.stroke(&butt_stroke, transform, brush, None, &line);
                return;
            }
            while cx <= x + w - radius + 0.01 && cx <= hi + radius {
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
        // acrender: Chrome's wave: a cubic Bézier a period, down first
        TextDecorationStyle::Wavy => {
            let wave = Wave::of(size);
            let axis = wave.axis(top, double_dir);
            // from the wave `lo` is in, so it keeps its phase
            let mut px = x + ((lo - x) / wave.period).floor().max(0.0) * wave.period;
            // too many waves show to make: the band they fill, as squeezed waves do
            // (Chrome tiles one wave instead, so never gives up on them)
            if ((x + w).min(hi) - px) / wave.period > MOST_DASHES {
                let band = Rect::new(px, axis - wave.reach, x + w, axis + wave.reach);
                scene.fill(Fill::NonZero, transform, brush, None, &band);
                return;
            }
            let mut path = BezPath::new();
            path.move_to((px, axis));
            while px < x + w && px <= hi {
                let middle = px + wave.period / 2.0;
                let next = px + wave.period;
                path.curve_to(
                    (middle, axis + wave.control),
                    (middle, axis - wave.control),
                    (next, axis),
                );
                px = next;
            }
            scene.stroke(&butt_stroke, transform, brush, None, &path);
        }
    }
}

/// acrender: the wave of a `wavy` line `size` device pixels thick, as Chrome 159 makes it
struct Wave {
    period: f64,
    /// How far its control points are from its axis
    control: f64,
    /// How far it reaches from its axis, its thickness included
    reach: f64,
    size: f64,
}

impl Wave {
    fn of(size: f64) -> Self {
        let control = 3.0 * size + 1.5;
        Self {
            period: 4.0 * size + 3.0,
            control,
            // the peak of the curve, 1 / (2 * sqrt(3)) of the way to its control points
            reach: control * 0.288_675 + size / 2.0,
            size,
        }
    }

    /// Where its axis is for a line whose upper edge is at `top`: on it for a line through the
    /// text (`away` is 0), as far from it as the second line of a `double` one otherwise
    fn axis(&self, top: f64, away: f64) -> f64 {
        top + 0.5 + away * (self.size + 1.0)
    }
}

/// acrender: the lines of one decorating box on a line of text, where they are
pub(super) struct Lines<'a> {
    /// What moves them: the relatively positioned spans of the runs they are drawn under
    pub(super) shift: kurbo::Vec2,
    style: TextDecorationStyle,
    /// The stretches they are drawn on, in order, and the ends of the text there
    covered: Vec<(f64, f64)>,
    ends: (f64, f64),
    strokes: Vec<OneLine>,
    /// The stretches in each colour: that of the box, and those of selected text
    parts: Vec<(Color, Vec<(f64, f64)>)>,
    screen: &'a crate::render::Screen<'a>,
}

/// One of them: under the text, over it or through it
struct OneLine {
    through: bool,
    /// Its upper edge
    y: f64,
    size: f64,
    away: f64,
    /// What is left out around the glyphs that cross it
    gaps: Vec<(f64, f64)>,
}

impl OneLine {
    /// Where the second line of a `double` one is from the first: that through the text has it below
    fn double_dir(&self) -> f64 {
        if self.away < 0.0 { -1.0 } else { 1.0 }
    }

    /// From where to where a line of `style` is whose upper edge is at `top`
    fn band(&self, style: TextDecorationStyle, top: f64) -> (f64, f64) {
        let second = self.size + 1.0;
        match style {
            TextDecorationStyle::Double if self.double_dir() < 0.0 => {
                (top - second, top + self.size)
            }
            TextDecorationStyle::Double => (top, top + second + self.size),
            TextDecorationStyle::Wavy => {
                let wave = Wave::of(self.size);
                let axis = wave.axis(top, self.away);
                (axis - wave.reach, axis + wave.reach)
            }
            _ => (top, top + self.size),
        }
    }
}

impl Lines<'_> {
    /// Draws those that are (or are not) through the text, or all; `over` is the shadow of the text there:
    /// its colour, and from where to where that is
    pub(super) fn paint(
        &self,
        scene: &mut impl PaintScene,
        transform: Affine,
        through: Option<bool>,
        over: Option<(Color, (f64, f64))>,
    ) {
        let shadow = over.map(|(color, (x0, x1))| {
            // (the ends of the lines may be past those of the text)
            let x0 = if x0 <= self.ends.0 + BESIDE {
                f64::NEG_INFINITY
            } else {
                x0
            };
            let x1 = if x1 >= self.ends.1 - BESIDE {
                f64::INFINITY
            } else {
                x1
            };
            [(color, vec![(x0, x1)])]
        });
        let parts = shadow
            .as_ref()
            .map_or(&self.parts[..], |shadow| &shadow[..]);
        for line in &self.strokes {
            if through.is_some_and(|through| through != line.through) {
                continue;
            }
            let top = snap_to_device(transform, [0.0, line.y, 0.0, 0.0])[1];
            let away = match self.style {
                TextDecorationStyle::Wavy => line.away,
                _ => line.double_dir(),
            };
            for (color, stretches) in parts {
                let stretches = ink::without(stretches, &line.gaps);
                for &(x0, x1) in &self.covered {
                    let from = stretches.partition_point(|stretch| stretch.1 <= x0);
                    let to = stretches.partition_point(|stretch| stretch.0 < x1);
                    draw_decoration_line(
                        scene,
                        transform,
                        (x0, x1),
                        (top, line.size),
                        &stretches[from..to.max(from)],
                        &acde_scene::Paint::from(*color),
                        away,
                        self.style,
                        self.screen,
                    );
                }
            }
        }
    }

    /// What they take of the line between two places
    pub(super) fn bounds(&self, (x0, x1): (f64, f64)) -> Rect {
        let ends = (self.covered.first().zip(self.covered.last()))
            .map_or((x0, x1), |(first, last)| (first.0.min(x0), last.1.max(x1)));
        let bands = (self.strokes.iter()).map(|line| line.band(self.style, line.y));
        let (top, bottom) = bands.fold((f64::INFINITY, f64::NEG_INFINITY), |all, band| {
            (all.0.min(band.0), all.1.max(band.1))
        });
        match top <= bottom {
            true => Rect::new(ends.0, top - 1.0, ends.1, bottom + 1.0),
            false => Rect::new(x0, 0.0, x0, 0.0),
        }
    }
}

/// acrender: where the lines of the decorations gathered for a line of text are, for each decorating box
#[allow(clippy::too_many_arguments)]
pub(super) fn lines_of<'a>(
    transform: Affine,
    scale: f64,
    deco_boxes: &[LineDecoration],
    doc: &BaseDocument,
    text: Option<&TextLayout>,
    (index, line_baseline): (usize, f32),
    masked: bool,
    screen: &'a crate::render::Screen<'a>,
    (inks, ink_cache): (&[InkRun<'_>], &mut InkCache),
) -> Vec<Lines<'a>> {
    let mut all = Vec::with_capacity(deco_boxes.len());
    for acc in deco_boxes {
        let transform = transform * Affine::translate(acc.shift);
        let deco = &acc.deco;
        let mut lines = Lines {
            shift: acc.shift,
            style: deco.style,
            covered: Vec::new(),
            ends: (0.0, 0.0),
            strokes: Vec::new(),
            parts: Vec::new(),
            screen,
        };
        // Prefer the decorating box's own font; fall back to the first run it covers.
        let geom = match (&acc.own, &acc.first) {
            (Some(own), _) => own.clone(),
            (None, Some(first)) => {
                let mut geom = first.clone();
                // A descendant run's baseline may be shifted by `vertical-align`, but the
                // decoration is positioned from the decorating box's own baseline. For the
                // inline root and the blocks around it that is the line's baseline.
                if doc
                    .get_node(acc.node_id)
                    .is_none_or(|node| !node.is_non_atomic_inline())
                {
                    geom.baseline = line_baseline;
                }
                geom
            }
            (None, None) => {
                all.push(lines);
                continue;
            }
        };
        let geom = &geom;
        let covered = acc.stretches();
        let (Some(first), Some(last)) = (covered.first(), covered.last()) else {
            all.push(lines);
            continue;
        };
        let (min_x, max_x) = (first.0, last.1);
        let width = max_x - min_x;
        if width <= 0.0 {
            all.push(lines);
            continue;
        }
        let color = if masked { Color::BLACK } else { deco.color };
        lines.parts = acc.parts(color);
        lines.ends = (min_x, max_x);

        // `text-decoration-inset` shortens the line, or extends it past the text where it is negative
        let [left, right] = deco.insets(index, width, scale, || {
            text.filter(|_| !acc.first_line)
                .map(|text| Across::of(doc, text, acc.node_id))
        });
        let (start, end) = (min_x + left, max_x - right);
        lines.covered = (covered.iter())
            .map(|&(x0, x1)| {
                (
                    if x0 == min_x { start } else { x0.max(start) },
                    if x1 == max_x { end } else { x1.min(end) },
                )
            })
            .filter(|(x0, x1)| x1 > x0)
            .collect();

        // One line of it, `below` the baseline (its upper edge, in whole device pixels);
        // under- and overlines are left out around the glyphs that cross them
        let mut draw = |below: f64, size: f64, away: f64, through: bool| {
            let mut line = OneLine {
                through,
                y: geom.baseline as f64 + below,
                size,
                away,
                gaps: Vec::new(),
            };
            if !through && !acc.runs.is_empty() {
                let top = snap_to_device(transform, [0.0, line.y, 0.0, 0.0])[1];
                let band = line.band(deco.style, top);
                let reach = size.min(MOST_REACH * scale);
                for &run in &acc.runs {
                    inks[run].crossings(ink_cache, band, reach, &mut line.gaps);
                }
                line.gaps.sort_by(|a, b| a.0.total_cmp(&b.0));
            }
            lines.strokes.push(line);
        };

        // acrender: in a vertical line whose boxes stand on their middles, lines beside the text are at the
        // edges of the em box there, a pixel off it, and an overline is on the other side than the
        // underline (Chrome 159)
        let side = deco.underline_side.map(|side| {
            let node = doc.get_node(acc.node_id);
            side.is_over(node.and_then(|node| node.language()))
        });
        let ascent = f64::from(geom.ascent).round();
        let height = ascent + f64::from(geom.descent).round();
        let em = f64::from(geom.font_size);
        let beside = |over: bool, extra: f64, size: f64| match over {
            true => ((height - em) / 2.0 - extra.round()).floor() - 1.0 - ascent - size,
            false => ((height + em) / 2.0 + extra.round()).floor() + 1.0 - ascent,
        };
        if deco.line & UNDERLINE != 0 {
            let (thickness, size) = decoration_size(
                &deco.thickness,
                deco.style,
                deco.zoom,
                geom.underline_size,
                geom.css_font_size,
                scale,
            );

            // `text-underline-offset` moves the underline away from the text; it resolves
            // against the font size (percentages relative to 1em).
            let extra = deco
                .underline_offset
                .as_ref()
                .map(|lp| values::resolve(lp, geom.css_font_size as f32, deco.zoom) as f64 * scale);

            // acrender: where Chrome 159 puts it: half its thickness under the alphabetic
            // baseline, exactly at a given offset from it, below the descent (`under`) or where
            // the font has it (`from-font`)
            let below = if let Some(over) = side {
                beside(over, extra.unwrap_or(0.0), size)
            } else if deco.underline_under {
                (geom.descent as f64).round() + 1.0 + extra.unwrap_or(0.0).round()
            } else if deco.underline_from_font {
                (extra.unwrap_or(0.0) - geom.underline_offset as f64).round()
            } else if let Some(extra) = extra {
                extra.round()
            } else {
                (thickness / 2.0).ceil().max(1.0)
            };

            // A `double` underline extends downward, away from the text.
            let away = if side == Some(true) { -1.0 } else { 1.0 };
            draw(below, size, away, false);
        }
        if deco.line & OVERLINE != 0 {
            // Fonts don't provide a dedicated overline metric, so reuse the underline
            // thickness. The lower edge of the line rests on the ascent so it clears the glyphs,
            // and it extends upward from there.
            let (_, size) = decoration_size(
                &deco.thickness,
                deco.style,
                deco.zoom,
                geom.underline_size,
                geom.css_font_size,
                scale,
            );
            // A `double` overline extends upward, away from the text.
            match side {
                None => draw(-ascent - size, size, -1.0, false),
                Some(true) => draw(beside(false, 0.0, size), size, 1.0, false),
                Some(false) => draw(-(height % 2.0) - ascent - size, size, -1.0, false),
            }
        }
        if deco.line & LINE_THROUGH != 0 {
            let (thickness, size) = decoration_size(
                &deco.thickness,
                deco.style,
                deco.zoom,
                geom.strikethrough_size,
                geom.css_font_size,
                scale,
            );

            // Centre the line-through a third of the ascent above the baseline, matching
            // Chrome (which places it `2/3 * ascent` below the text-top). Parley's
            // `strikethrough_offset` (the font's `yStrikeoutPosition`) sits lower and would
            // draw the line too close to the baseline.
            let above = ascent / 3.0 + thickness / 2.0;

            // acrender: to the nearest pixel, the lower of two (Chrome 159)
            draw(-(above - 0.5).ceil(), size, 0.0, true);
        }
        all.push(lines);
    }
    all
}

/// acrender: the most a line stops short of a glyph, in CSS pixels (its thickness otherwise)
const MOST_REACH: f64 = 13.0;
