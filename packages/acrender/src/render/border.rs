use acde_scene::PaintScene;
use acdom::node::SpecialElementData;
use acdom::{CollapsedEdge, CollapsedRun};
use kurbo::{BezPath, Cap, Circle, Insets, Join, PathEl, Point, Rect, Shape as _, Stroke, Vec2};
use peniko::{Color, Fill};
use smallvec::SmallVec;

use super::box_border::{BorderEdge, BoxBorder};
use crate::{
    color::{blink_dark, blink_light},
    kurbo_css::Edge,
    render::{ElementCx, MOST_DASHES},
    values,
};
use acdom::acss::ComputedStyle;
use acdom::acss::properties::PhysicalSide;
use acdom::acss::properties::keywords::BorderStyle;
use acdom::acss::values::color::ComputedColor;
use acdom::acss::values::display::{Display, Inside, Internal};
use acdom::acss::values::outline::{AutoOr, ComputedOutlineOffset};

/// acrender: the dark and light shades of an `inset`, `outset`, `groove` or `ridge` border in
/// `color`, as Chrome 159 picks them: Blink's `Color::Dark` and `Color::Light` of it, or, for a
/// colour no brighter than rgb(32, 32, 32) (whose dark shade would hardly show), its light shade
/// and that one's light shade; one brighter than rgb(235, 235, 235) is its own light shade
fn bevel_shades(color: Color) -> (Color, Color) {
    let darkest = crate::color::luminance(Color::from_rgb8(32, 32, 32));
    if crate::color::luminance(color) <= darkest {
        let light = blink_light(color);
        return (light, blink_light(light));
    }
    let brightest = crate::color::luminance(Color::from_rgb8(235, 235, 235));
    if crate::color::luminance(color) > brightest {
        return (blink_dark(color), color);
    }
    (blink_dark(color), blink_light(color))
}

/// acrender: the colour of a side of a box's border that is `color` in the style: Chrome shades the
/// sides that look raised or sunk of a border in the text's colour from #eee, but for tables and
/// their cells
fn side_color(style: &ComputedStyle, line: BorderStyle, color: &ComputedColor) -> Color {
    let shaded = matches!(
        line,
        BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge
    );
    let in_table = matches!(
        *style.groups.display(),
        Display::Pair {
            inside: Inside::Table,
            ..
        } | Display::Internal(Internal::TableCell)
    );
    match (shaded && !in_table, color) {
        (true, ComputedColor::CurrentColor) => Color::from_rgb8(0xee, 0xee, 0xee),
        _ => values::color(style, color),
    }
}

/// The colour of a single edge of an `inset`/`outset` border: an `outset` border is raised, its
/// top and left edges in the light shade and its bottom and right ones in the dark shade
/// (`inset` is the reverse), as Chrome's `CalculateBorderStyleColor`
pub(super) fn beveled_edge_color(color: Color, edge: Edge, inset: bool) -> Color {
    let top_or_left = matches!(edge, Edge::Top | Edge::Left);
    let (dark, light) = bevel_shades(color);
    match top_or_left == inset {
        true => dark,
        false => light,
    }
}

/// The (outer half, inner half) colours of a single edge of a `groove`/`ridge`
/// border.
///
/// A `groove` looks carved into the page: its outer half is shaded like `inset`
/// and its inner half like `outset`. `ridge` is the reverse (raised).
pub(super) fn grooved_edge_colors(color: Color, edge: Edge, ridge: bool) -> (Color, Color) {
    let outer = beveled_edge_color(color, edge, !ridge);
    let inner = beveled_edge_color(color, edge, ridge);
    (outer, inner)
}

/// acrender: the share of a `groove`/`ridge` edge `width` device pixels wide taken by its outer
/// half: Chrome splits the edge on a whole device pixel, the middle rounded towards the bottom
/// right (`(y1 + y2 + 1) / 2`), so a top or left edge's outer half is the larger
pub(super) fn groove_split(width: f64, edge: Edge) -> f64 {
    let pixels = width.round();
    if pixels <= 0.0 {
        return 0.5;
    }
    let outer = match edge {
        Edge::Top | Edge::Left => (pixels / 2.0).ceil(),
        Edge::Bottom | Edge::Right => (pixels / 2.0).floor(),
    };
    outer / pixels
}

/// The `(dash, gap)` lengths of a dashed border, as multiples of the border
/// thickness.
///
/// Matches Chrome: borders that are at least 3px use a 2:1 dash-to-gap ratio,
/// while thinner borders use longer dashes and gaps (3:2) so they still read as
/// dashes rather than dots or a solid line. `thickness` and `scale` are in device
/// pixels; the 3px threshold is applied in CSS pixels.
pub(super) fn dashed_ratios(thickness: f64, scale: f64) -> (f64, f64) {
    if thickness >= 3.0 * scale {
        (2.0, 1.0)
    } else {
        (3.0, 2.0)
    }
}

/// acrender: the dash and gap lengths of a dashed straight edge `length` long (device px), the
/// dash-to-gap ratio kept but scaled so that the edge starts and ends with a dash (covering its
/// corners), as in Chrome
fn fitted_dashes(length: f64, thickness: f64, scale: f64) -> (f64, f64) {
    let (dash_ratio, gap_ratio) = dashed_ratios(thickness, scale);
    let dash0 = dash_ratio * thickness;
    let gap0 = gap_ratio * thickness;
    // acrender: `count` dashes with `count - 1` gaps between them
    let count = ((length + gap0) / (dash0 + gap0)).round().max(1.0);
    let r = dash_ratio / gap_ratio;
    let gap = length / (count * r + count - 1.0);
    (r * gap, gap)
}

/// acrender: the thickest line (device px) whose dots Chrome draws as squares
const THICKEST_SQUARE_DOTS: f64 = 3.0;

/// acrender: the lengths of the dashes and of the gaps between them of a straight piece `length` long
/// of a table border or of a rule in a gap, as Chrome picks them: a dash at each end, and in a piece
/// too short for its two dashes and the gap all three shrunk alike; `None` when two dashes leave no
/// gap, the piece being drawn solid
fn piece_dashes(length: f64, dash: f64, gap: f64) -> Option<(f64, f64)> {
    let two = 2.0 * dash + gap;
    if length <= 2.0 * dash {
        return None;
    }
    match length <= two {
        true => Some((dash * length / two, gap * length / two)),
        false => Some((dash, best_gap(length, dash, gap))),
    }
}

/// acrender: the gap between dashes that keep their length, for a piece with room for two and `gap`: of
/// the two counts of dashes around the natural one that with the gap closest to it (the larger count
/// on a tie)
fn best_gap(length: f64, dash: f64, gap: f64) -> f64 {
    let fewer = ((length + gap) / (dash + gap)).floor().max(2.0);
    let gap_for = |count: f64| (length - count * dash) / (count - 1.0);
    let (a, b) = (gap_for(fewer), gap_for(fewer + 1.0));
    match b <= 0.0 || (a - gap).abs() < (b - gap).abs() {
        true => a,
        false => b,
    }
}

/// acrender: where the centres of the dots of a dotted straight edge `length` long fall along
/// it (dots as wide as the edge is thick): one in each corner and the rest spread evenly
/// between them, about two dots apart, or a single dot in the middle of a short edge. Only
/// those from `lo` to `hi` along it, so that what shows of a very long edge is all that costs;
/// none when more than [`MOST_DASHES`] show, the edge being drawn solid as in Chrome
fn dot_offsets(length: f64, thickness: f64, (lo, hi): (f64, f64)) -> Option<Vec<f64>> {
    let span = length - thickness;
    if span <= 0.0 {
        let middle = length / 2.0;
        return Some(match (lo..=hi).contains(&middle) {
            true => vec![middle],
            false => Vec::new(),
        });
    }
    let gaps = (span / (2.0 * thickness)).round().max(1.0);
    spread_dots(length, thickness, span / gaps, (lo, hi))
}

/// acrender: how much closer (device px) than evenly Chrome has the dots of a line, so that rounding
/// never leaves the last of them out
const CLOSER_DOTS: f64 = 0.01;

/// acrender: the centres from `lo` to `hi` of dots `spacing` apart, as many as `length` has room for
fn spread_dots(
    length: f64,
    thickness: f64,
    spacing: f64,
    (lo, hi): (f64, f64),
) -> Option<Vec<f64>> {
    let radius = thickness / 2.0;
    let gaps = ((length - thickness) / spacing).round();
    let spacing = spacing - CLOSER_DOTS;
    let first = ((lo - radius) / spacing).ceil().max(0.0);
    let last = ((hi - radius) / spacing).floor().min(gaps);
    if first.is_nan() || last.is_nan() || first > last {
        return Some(Vec::new());
    }
    if last - first >= MOST_DASHES {
        return None;
    }
    Some(
        (first as usize..=last as usize)
            .map(|i| radius + i as f64 * spacing)
            .collect(),
    )
}

/// Return `count` points spaced `spacing` apart (by arc length) along `path`,
/// starting at its beginning. Used to place dots along a rounded border.
/// acrender: only those in `visible`, so that what shows of a very long border is all that
/// costs (the stretches of the path outside it are skipped whole). Callers draw the path solid
/// instead when `count` is over [`MOST_DASHES`], as Chrome does
pub(super) fn sample_points_along_path(
    path: &BezPath,
    spacing: f64,
    count: usize,
    visible: Rect,
) -> Vec<Point> {
    // Flatten to a polyline so we can walk it by arc length.
    let mut poly: Vec<Point> = Vec::new();
    kurbo::flatten(path.iter(), 0.1, |el| match el {
        PathEl::MoveTo(p) | PathEl::LineTo(p) => poly.push(p),
        PathEl::ClosePath => {
            if let Some(&first) = poly.first() {
                poly.push(first);
            }
        }
        _ => {}
    });

    let mut points = Vec::new();
    if poly.len() < 2 {
        return points;
    }

    // acrender: the dots of each stretch of the polyline: those whose distance along the path
    // falls in it (beyond its end, in the last one); a stretch outside `visible` is skipped
    let mut next = 0;
    let mut seg_start = 0.0;
    let last = poly.len() - 2;
    for seg in 0..=last {
        let (a, b) = (poly[seg], poly[seg + 1]);
        let seg_len = (b - a).hypot();
        let seg_end = seg_start + seg_len;
        let end = match seg == last {
            true => count,
            false => ((seg_end / spacing).floor() as usize + 1).min(count),
        };
        let end = end.max(next);
        let stretch = Rect::from_points(a, b);
        let overlaps = stretch.x1 >= visible.x0
            && stretch.x0 <= visible.x1
            && stretch.y1 >= visible.y0
            && stretch.y0 <= visible.y1;
        if !overlaps {
            next = end;
        } else {
            for i in next..end {
                let target = i as f64 * spacing;
                let t = if seg_len > 0.0 {
                    ((target - seg_start) / seg_len).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                let point = a.lerp(b, t);
                if visible.contains(point) {
                    points.push(point);
                }
            }
            next = end;
        }
        seg_start = seg_end;
    }
    points
}

/// acrender: the position of grid line `line` (0 to `count`) of a table's tracks, `first` being the
/// index of its first explicit track: the start of track `line`, or the end of the last track. With
/// `reversed` the tracks run from right to left, so a track starts at its larger position.
fn grid_line(
    tracks: &[taffy::Line<f32>],
    first: usize,
    count: usize,
    reversed: bool,
    line: usize,
) -> Option<f64> {
    let (track, at_end) = match line < count {
        true => (tracks.get(first + line)?, false),
        false => (tracks.get(first + count.checked_sub(1)?)?, true),
    };
    let (start, end) = match reversed {
        true => (track.end, track.start),
        false => (track.start, track.end),
    };
    Some(f64::from(if at_end { end } else { start }))
}

/// acrender: the edges of a collapsed border that meet at a corner of the grid, in the axes of its table
struct Corner {
    above: Option<CollapsedEdge>,
    below: Option<CollapsedEdge>,
    left: Option<CollapsedEdge>,
    right: Option<CollapsedEdge>,
}

impl Corner {
    /// Whether `edge` covers the corner: the strongest one does, and all of a box that are equally strong
    fn is_of(&self, edge: &Option<CollapsedEdge>) -> bool {
        let edges = [&self.above, &self.below, &self.left, &self.right];
        edge.as_ref()
            .is_some_and(|edge| edges.into_iter().flatten().all(|other| edge.covers(other)))
    }

    /// Whether two edges cover it
    fn is_shared(&self) -> bool {
        let edges = [&self.above, &self.below, &self.left, &self.right];
        edges.into_iter().filter(|edge| self.is_of(edge)).count() > 1
    }

    fn is_of_above(&self) -> bool {
        self.is_of(&self.above)
    }

    fn is_of_left(&self) -> bool {
        self.is_of(&self.left)
    }

    fn is_of_right(&self) -> bool {
        self.is_of(&self.right)
    }

    fn is_of_below(&self) -> bool {
        self.is_of(&self.below)
    }

    /// Half the widths of the widest edge across the columns there and of the widest along them
    fn reach(&self) -> (f64, f64) {
        let half = |a: &Option<CollapsedEdge>, b: &Option<CollapsedEdge>| {
            let width = |edge: &Option<CollapsedEdge>| edge.map_or(0.0, |edge| edge.width);
            f64::from(width(a).max(width(b))) / 2.0
        };
        (
            half(&self.above, &self.below),
            half(&self.left, &self.right),
        )
    }
}

/// acrender: the stretches of `run` that are drawn at once: it goes on where it `is_whole`
fn stretches(
    run: &CollapsedRun,
    is_whole: impl Fn(usize) -> bool,
) -> impl Iterator<Item = (usize, usize)> {
    let end = run.end as usize;
    let mut next = run.start as usize;
    std::iter::from_fn(move || {
        let start = next;
        if start >= end {
            return None;
        }
        next = (start + 1..end).find(|&at| !is_whole(at)).unwrap_or(end);
        Some((start, next))
    })
}

/// acrender: a straight piece of a collapsed table border, or a rule between columns (CSS px,
/// relative to the box): along
/// the x axis (`horizontal`) or the y axis from `start` to `end`, centred across it on `at`
pub(super) struct BorderPiece {
    pub(super) horizontal: bool,
    pub(super) start: f64,
    pub(super) end: f64,
    pub(super) at: f64,
}

impl BorderPiece {
    /// The piece `width` thick with its sides on whole device pixels, as Chrome has the borders of tables:
    /// those thinner than the widest one on their line are in the middle of it
    fn on_pixels(self, width: f64, scale: f64) -> Self {
        let on_pixel = |at: f64| (at * scale).round() / scale;
        Self {
            horizontal: self.horizontal,
            start: on_pixel(self.start),
            end: on_pixel(self.end),
            at: on_pixel(self.at - width / 2.0) + width / 2.0,
        }
    }

    /// The piece, one of a table whose rows are beside each other, where it is in the page: from the left,
    /// or from the right of a box as wide as `from_right` says
    fn turned(self, from_right: Option<f64>) -> Self {
        let mirrored = |x: f64| from_right.map_or(x, |width| width - x);
        let (start, end) = match self.horizontal {
            true => (self.start, self.end),
            false => (mirrored(self.start), mirrored(self.end)),
        };
        Self {
            horizontal: !self.horizontal,
            start: start.min(end),
            end: start.max(end),
            at: match self.horizontal {
                true => mirrored(self.at),
                false => self.at,
            },
        }
    }

    /// The shape of the piece `width` (CSS px) thick drawn in `style`, in device px: dashes
    /// (`piece_dashes`) or dots fitted from end to end, or for `double` two lines at its edges,
    /// as in Chrome (solid when they leave no gap); any other style is solid. Dashes
    /// and dots are made only where they reach into `visible` (`ElementCx::visible_part`)
    pub(super) fn path(
        &self,
        style: BorderStyle,
        width: f64,
        scale: f64,
        visible: Rect,
    ) -> BezPath {
        let (start, end, at, thickness) = (
            self.start * scale,
            self.end * scale,
            self.at * scale,
            width * scale,
        );
        let length = end - start;
        let rect = |a0: f64, a1: f64, c0: f64, c1: f64| match self.horizontal {
            true => Rect::new(a0, c0, a1, c1),
            false => Rect::new(c0, a0, c1, a1),
        };
        let (near, far) = (at - thickness / 2.0, at + thickness / 2.0);
        // acrender: the stretch along the piece that can show, and whether it shows across
        let visible = visible.inflate(thickness, thickness);
        let (lo, hi, across) = match self.horizontal {
            true => (visible.x0, visible.x1, (visible.y0, visible.y1)),
            false => (visible.y0, visible.y1, (visible.x0, visible.x1)),
        };
        let shows = far >= across.0 && near <= across.1;
        let mut path = BezPath::new();
        match style {
            BorderStyle::Dashed | BorderStyle::Dotted if !shows => {}
            // acrender: thin dots are squares, laid out as dashes are
            BorderStyle::Dashed | BorderStyle::Dotted
                if style == BorderStyle::Dashed || thickness <= THICKEST_SQUARE_DOTS =>
            {
                let (dash_ratio, gap_ratio) = match style {
                    BorderStyle::Dashed => dashed_ratios(thickness, scale),
                    _ => (1.0, 1.0),
                };
                let dash = dash_ratio * thickness;
                let Some((dash, gap)) = piece_dashes(length, dash, gap_ratio * thickness) else {
                    path.extend(rect(start, end, near, far).path_elements(0.1));
                    return path;
                };
                // acrender: squares are put on whole pixels, or most of them would be blurred
                let placed = |along: f64| match style {
                    BorderStyle::Dotted => (along + 0.01).floor(),
                    _ => along,
                };
                let first = ((lo - start - dash) / (dash + gap)).floor().max(0.0);
                let mut along = start + first * (dash + gap);
                // acrender: too many dashes show to make, and Chrome draws none
                if (hi.min(end) - along) / (dash + gap) > MOST_DASHES {
                    return path;
                }
                while along < end - 0.01 && along <= hi {
                    let to = (along + dash).min(end);
                    let (from, to) = (placed(along), placed(to));
                    path.extend(rect(from, to, near, far).path_elements(0.1));
                    along += dash + gap;
                }
            }
            // acrender: with no room for two dots one is at the start, and with just that they touch
            // and are drawn as one
            BorderStyle::Dotted if length < 2.0 * thickness + 0.01 => {
                let to = match length < 2.0 * thickness - 0.01 {
                    true => start + thickness,
                    false => end,
                };
                let dots = rect(start, to, near, far);
                path.extend(dots.to_rounded_rect(thickness / 2.0).path_elements(0.1));
            }
            BorderStyle::Dotted => match spread_dots(
                length,
                thickness,
                thickness + best_gap(length, thickness, thickness),
                (lo - start, hi - start),
            ) {
                Some(offsets) => {
                    for offset in offsets {
                        let center = match self.horizontal {
                            true => Point::new(start + offset, at),
                            false => Point::new(at, start + offset),
                        };
                        path.extend(Circle::new(center, thickness / 2.0).path_elements(0.1));
                    }
                }
                None => path.extend(rect(start, end, near, far).path_elements(0.1)),
            },
            // acrender: each line is a third of the thickness, in whole device pixels, unless that leaves
            // nothing between them
            BorderStyle::Double if thickness - 2.0 * (thickness / 3.0).round().max(1.0) > 0.0 => {
                let band = (thickness / 3.0).round().max(1.0);
                path.extend(rect(start, end, near, near + band).path_elements(0.1));
                path.extend(rect(start, end, far - band, far).path_elements(0.1));
            }
            _ => path.extend(rect(start, end, near, far).path_elements(0.1)),
        }
        path
    }
}

impl BorderPiece {
    /// The outer and inner halves of the piece `width` (CSS px) thick drawn as a `groove` or
    /// `ridge`, in device px: the outer one on its top or left, split on a whole device pixel as
    /// Chrome draws a top or left box side (`groove_split`)
    pub(super) fn halves(&self, width: f64, scale: f64) -> (BezPath, BezPath) {
        let (start, end, at, thickness) = (
            self.start * scale,
            self.end * scale,
            self.at * scale,
            width * scale,
        );
        let near = at - thickness / 2.0;
        let split = near + thickness * groove_split(thickness, Edge::Top);
        let rect = |c0: f64, c1: f64| match self.horizontal {
            true => Rect::new(start, c0, end, c1),
            false => Rect::new(c0, start, c1, end),
        };
        let mut outer = BezPath::new();
        outer.extend(rect(near, split).path_elements(0.1));
        let mut inner = BezPath::new();
        inner.extend(rect(split, near + thickness).path_elements(0.1));
        (outer, inner)
    }
}

impl ElementCx<'_, '_> {
    /// Draw all borders for a node
    pub(crate) fn draw_border(&self, scene: &mut impl PaintScene) {
        // acrender: with collapsed borders the table paints the borders resolved on each edge
        // (`draw_table_borders`), its own and its cells' included
        let collapsed_table = matches!(
            &self.element.special_data,
            SpecialElementData::TableRoot(table) if table.collapsed.is_some()
        );
        if collapsed_table || self.node.is_collapsed_table_cell() {
            return;
        }
        // acrender: a fieldset's border is not painted behind its rendered legend
        let Some(gap) = self.legend_gap else {
            return self.draw_border_unclipped(scene);
        };
        let mut outside = self.frame.border_box.inflate(1.0, 1.0).to_path(0.1);
        outside.extend(gap.to_path(0.1));
        scene.push_clip_layer(Fill::EvenOdd, self.transform, &outside);
        self.draw_border_unclipped(scene);
        scene.pop_layer();
    }

    fn draw_border_unclipped(&self, scene: &mut impl PaintScene) {
        if self.draw_border_image(scene) {
            return;
        }
        let (style, g) = (&*self.style, &self.style.groups);
        self.draw_sides(
            scene,
            [
                (*g.border_top_style(), g.border_top_color()),
                (*g.border_right_style(), g.border_right_color()),
                (*g.border_bottom_style(), g.border_bottom_color()),
                (*g.border_left_style(), g.border_left_color()),
            ]
            .map(|(line, color)| (line, side_color(style, line, color))),
        );
    }

    /// The border of the frame, its sides (top, right, bottom, left) in these styles and colours
    pub(super) fn draw_sides(&self, scene: &mut impl PaintScene, sides: [(BorderStyle, Color); 4]) {
        // acrender: a side too thin for the lines or halves of its style is solid
        let edges = [Edge::Top, Edge::Right, Edge::Bottom, Edge::Left];
        let mut sides = sides;
        for (side, edge) in sides.iter_mut().zip(edges) {
            side.0 = BorderEdge::drawn_style(side.0, self.edge_width(edge));
        }
        // acrender: sides that differ are painted side by side as Blink does (box_border.rs)
        if self.frame.has_round_corners() && self.paint_box_border(scene, &self.border_of(sides)) {
            return;
        }

        // Fast path: a uniform-width, single-color solid border whose corners are
        // all circular arcs (equal x and y radius — sharp rectangles, ordinary
        // rounded rectangles and circles all qualify) can be drawn as a single
        // stroke along its center-line instead of a fill per edge. Besides being
        // faster, this works around Vello seam artifacts at the quarter-arc joins
        // when a thin circular/elliptical border is drawn as the
        // border-box/padding-box annulus.
        //
        // A full ellipse (`border-radius: 50%` on a non-square box) has the same
        // seam problem but no rounded-rect representation, so it is stroked as an
        // ellipse.
        let color = sides[0].1;
        if sides.iter().all(|side| side.0 == BorderStyle::Solid) {
            let same_color = sides.iter().all(|side| side.1 == color);
            let bw = self.frame.border_width;
            let uniform_width = bw.x0 == bw.y0 && bw.x0 == bw.x1 && bw.x0 == bw.y1 && bw.x0 > 0.0;
            // acrender: the stroked shortcuts draw elliptical corners only; other shapes take the per-edge fill
            if same_color
                && uniform_width
                && color.components[3] > 0.0
                && self.frame.has_round_corners()
            {
                let bb = self.frame.border_box;
                let pb = self.frame.padding_box;
                let width = (bb.width() - pb.width()) / 2.0;
                // Miter join keeps sharp corners square. It has no effect on rounded
                // corners, whose arcs meet the straight edges tangentially.
                let stroke = Stroke::new(width).with_join(Join::Miter);

                if self.frame.is_uniform_corner_border() {
                    let radii = self.frame.border_radii;
                    // The stroke matches the CSS border shape only when each corner is
                    // sharp or its radius is at least the border width (outer radius
                    // `r`, inner radius `r - width`, concentric). For 0 < r < width CSS
                    // draws a rounded outer edge against a sharp inner corner, which a
                    // stroke can't represent — leave those to the per-edge fill.
                    let is_exact = |r: Vec2| r.x == 0.0 || r.x >= width;
                    let stroke_is_exact = is_exact(radii.top_left)
                        && is_exact(radii.top_right)
                        && is_exact(radii.bottom_right)
                        && is_exact(radii.bottom_left);
                    if stroke_is_exact {
                        let half_width = width / 2.0;
                        // Center-line rect, and corner radii shrunk to match.
                        let centerline_box = bb - Insets::uniform(half_width);
                        let centerline_radius = |r: Vec2| (r.x - half_width).max(0.0);
                        let radii = kurbo::RoundedRectRadii::new(
                            centerline_radius(radii.top_left),
                            centerline_radius(radii.top_right),
                            centerline_radius(radii.bottom_right),
                            centerline_radius(radii.bottom_left),
                        );
                        let rr = kurbo::RoundedRect::from_rect(centerline_box, radii);
                        // acrender: (kurbo has no corner take more than half of a side)
                        if rr.radii() == radii {
                            scene.stroke(&stroke, self.transform, color, None, &rr);
                            return;
                        }
                    }
                } else if self.frame.is_elliptical_border() {
                    // Center-line radii, straight from the boxes.
                    let rx = (bb.width() + pb.width()) / 4.0;
                    let ry = (bb.height() + pb.height()) / 4.0;
                    let e = kurbo::Ellipse::new(bb.center(), (rx, ry), 0.0);
                    scene.stroke(&stroke, self.transform, color, None, &e);
                    return;
                }
            }
        }

        // (colour, path) pairs to be filled. Several entries may share a colour;
        // they are grouped before filling so that adjacent same-coloured regions
        // are drawn together, avoiding anti-aliasing seams between them.
        //
        // At most 8 entries: 4 edges, each of which can contribute 2 (the outer
        // and inner halves of a `groove`/`ridge`).
        let mut borders: SmallVec<[(Color, BezPath); 8]> = SmallVec::new();

        for (edge, (edge_style, color)) in edges.into_iter().zip(sides) {
            if color.components[3] <= 0.0 || self.edge_width(edge) <= 0.0 {
                continue;
            }

            match edge_style {
                // `none`/`hidden` produce a zero-width border during layout, but
                // guard against drawing them anyway.
                BorderStyle::None | BorderStyle::Hidden => {}

                // Dashed and dotted edges are drawn immediately as their own
                // (clipped) shapes rather than being batched with the solid edges.
                BorderStyle::Dotted => {
                    let clip = self.frame.border_edge_shape(edge);
                    self.draw_dotted_border_edge(scene, edge, color, Some(&clip))
                }
                BorderStyle::Dashed => {
                    let clip = self.frame.border_edge_shape(edge);
                    self.draw_dashed_border_edge(scene, edge, color, Some(&clip))
                }

                // A double border is two solid lines separated by a gap, splitting
                // the border width into three equal parts (outer line / gap / inner
                // line). Both lines share a color, so both rings are placed into a
                // single path.
                BorderStyle::Double => {
                    // Needs at least 3px (one device pixel per line and per gap) to
                    // render as two lines; thinner borders fall back to a solid
                    // fill, matching browser behaviour.
                    let path = if self.edge_width(edge) < 3.0 * self.scale {
                        self.frame.border_edge_shape(edge)
                    } else {
                        let mut path = self
                            .frame
                            .border_slice(0.0, 1.0 / 3.0)
                            .border_edge_shape(edge);
                        path.extend(
                            &self
                                .frame
                                .border_slice(2.0 / 3.0, 1.0)
                                .border_edge_shape(edge),
                        );
                        path
                    };
                    borders.push((color, path));
                }

                // `inset`/`outset` are solid, but each edge is shaded lighter or
                // darker to give a bevelled (3D) appearance.
                BorderStyle::Inset | BorderStyle::Outset => {
                    let inset = edge_style == BorderStyle::Inset;
                    let shade = beveled_edge_color(color, edge, inset);
                    borders.push((shade, self.frame.border_edge_shape(edge)));
                }

                // `groove`/`ridge` split each edge into an outer and an inner half,
                // each shaded as if it were `inset`/`outset`, producing a carved or
                // raised ridge.
                BorderStyle::Groove | BorderStyle::Ridge => {
                    let ridge = edge_style == BorderStyle::Ridge;
                    let (outer, inner) = grooved_edge_colors(color, edge, ridge);
                    let split = groove_split(self.edge_width(edge), edge);
                    borders.push((
                        outer,
                        self.frame.border_slice(0.0, split).border_edge_shape(edge),
                    ));
                    borders.push((
                        inner,
                        self.frame.border_slice(split, 1.0).border_edge_shape(edge),
                    ));
                }

                // Solid fills the whole edge region with the border colour.
                BorderStyle::Solid => {
                    borders.push((color, self.frame.border_edge_shape(edge)));
                }
            }
        }

        if borders.is_empty() {
            return;
        }

        // Group together identical colors by sorting, then fill each group as a
        // single path.
        borders.sort_unstable_by(|a, b| {
            a.0.components
                .partial_cmp(&b.0.components)
                .unwrap_or(std::cmp::Ordering::Equal)
        });

        let mut start = 0;
        while start < borders.len() {
            let color = borders[start].0;
            let mut path = std::mem::take(&mut borders[start].1);
            let mut next = start + 1;
            while next < borders.len() && borders[next].0 == color {
                path.extend(&borders[next].1);
                next += 1;
            }
            scene.fill(Fill::NonZero, self.transform, color, None, &path);
            start = next;
        }
    }

    /// acrender: the four sides of the box's border, as Blink's `BoxBorderPainter` takes them
    pub(super) fn box_border(&self) -> BoxBorder {
        let (style, g) = (&*self.style, &self.style.groups);
        let sides = [
            (*g.border_top_style(), g.border_top_color()),
            (*g.border_right_style(), g.border_right_color()),
            (*g.border_bottom_style(), g.border_bottom_color()),
            (*g.border_left_style(), g.border_left_color()),
        ];
        self.border_of(sides.map(|(line, color)| (line, side_color(style, line, color))))
    }

    /// The border of the frame, its sides (top, right, bottom, left) in these styles and colours
    fn border_of(&self, [top, right, bottom, left]: [(BorderStyle, Color); 4]) -> BoxBorder {
        let side = |edge: Edge, (line, color)| BorderEdge::new(line, color, self.edge_width(edge));
        BoxBorder::new([
            side(Edge::Top, top),
            side(Edge::Right, right),
            side(Edge::Bottom, bottom),
            side(Edge::Left, left),
        ])
    }

    /// The border width (in device pixels) of a single edge.
    fn edge_width(&self, edge: Edge) -> f64 {
        match edge {
            Edge::Top => self.frame.border_width.y0,
            Edge::Bottom => self.frame.border_width.y1,
            Edge::Left => self.frame.border_width.x0,
            Edge::Right => self.frame.border_width.x1,
        }
    }

    /// Draw a single `dashed` border edge.
    ///
    /// The dashes are produced by stroking the centre line of the border with a
    /// dash pattern (butt caps give them flat, square ends). acrender: they are
    /// clipped to `clip` when there is one: the edge's region (mitred corners, any
    /// border-radius), or where Blink cuts the side (render/box_border.rs).
    pub(super) fn draw_dashed_border_edge(
        &self,
        scene: &mut impl PaintScene,
        edge: Edge,
        color: Color,
        clip: Option<&BezPath>,
    ) {
        let thickness = self.edge_width(edge);
        if thickness <= 0.0 {
            return;
        }

        let (dash_ratio, gap_ratio) = dashed_ratios(thickness, self.scale);

        // Work out the centre line to stroke and the dash/gap lengths along it.
        let (centerline, dash, gap) = if self.frame.has_border_radius() {
            // Rounded corners: stroke the rounded centre line running through the
            // whole perimeter. Every edge uses the same centre line and pattern, so
            // dashes stay continuous and aligned as they wrap around each corner.
            // Dash and gap keep their ratio, sized so a whole number of periods fit
            // exactly around the perimeter (kurbo merges the dash across the seam).
            let mut centerline = self.frame.border_slice(0.0, 0.5).padding_box_path();
            centerline.close_path();
            let perimeter = centerline.perimeter(0.1);
            if perimeter <= 0.0 {
                return;
            }
            let period0 = (dash_ratio + gap_ratio) * thickness;
            let count = (perimeter / period0).round().max(1.0);
            let period = perimeter / count;
            let dash = period * dash_ratio / (dash_ratio + gap_ratio);
            (centerline, dash, period - dash)
        } else {
            // Square corners: stroke a straight line through the middle of the edge,
            // corner to corner. Dash and gap keep their ratio but are scaled so the
            // edge both starts and ends with a dash (covering the corners).
            let bb = self.frame.border_box;
            let half = thickness / 2.0;
            let (start, end, length) = match edge {
                Edge::Top => (
                    Point::new(bb.x0, bb.y0 + half),
                    Point::new(bb.x1, bb.y0 + half),
                    bb.width(),
                ),
                Edge::Bottom => (
                    Point::new(bb.x0, bb.y1 - half),
                    Point::new(bb.x1, bb.y1 - half),
                    bb.width(),
                ),
                Edge::Left => (
                    Point::new(bb.x0 + half, bb.y0),
                    Point::new(bb.x0 + half, bb.y1),
                    bb.height(),
                ),
                Edge::Right => (
                    Point::new(bb.x1 - half, bb.y0),
                    Point::new(bb.x1 - half, bb.y1),
                    bb.height(),
                ),
            };
            if length <= 0.0 {
                return;
            }
            let (dash, gap) = fitted_dashes(length, thickness, self.scale);
            // acrender: too many dashes show where the edge does, and Chrome draws none (a
            // squeezing transform; libacde would draw the edge solid, as a canvas line)
            let visible = self.visible_part(bb, thickness);
            let (lo, hi) = match edge {
                Edge::Top | Edge::Bottom => (start.x.max(visible.x0), end.x.min(visible.x1)),
                Edge::Left | Edge::Right => (start.y.max(visible.y0), end.y.min(visible.y1)),
            };
            if (hi - lo) / (dash + gap) > MOST_DASHES {
                return;
            }

            let mut line = BezPath::new();
            line.move_to(start);
            line.line_to(end);
            (line, dash, gap)
        };

        let stroke = Stroke::new(thickness)
            .with_caps(Cap::Butt)
            .with_dashes(0.0, [dash, gap]);
        // acrender: the caller clips the dashes where Blink does
        if let Some(clip) = clip {
            scene.push_clip_layer(Fill::NonZero, self.transform, clip);
        }
        scene.stroke(&stroke, self.transform, color, None, &centerline);
        if clip.is_some() {
            scene.pop_layer();
        }
    }

    /// Draw a single `dotted` border edge.
    ///
    /// Dots are filled circles (diameter == border thickness). Unlike dashes they
    /// can't be produced by stroking, because kurbo doesn't emit zero-length dashes
    /// (so a round-capped dash pattern would render nothing); drawing them
    /// explicitly also lets us anchor a dot in each square corner. acrender: they
    /// are clipped to `clip` when there is one, as dashes are.
    /// acrender: the part of the element's space (device px) that shows, grown by `margin`
    /// (see [`super::Screen::part`])
    pub(super) fn visible_part(&self, bounds: Rect, margin: f64) -> Rect {
        self.screen().part(self.transform, bounds, margin)
    }

    pub(super) fn draw_dotted_border_edge(
        &self,
        scene: &mut impl PaintScene,
        edge: Edge,
        color: Color,
        clip: Option<&BezPath>,
    ) {
        let thickness = self.edge_width(edge);
        if thickness <= 0.0 {
            return;
        }
        let radius = thickness / 2.0;
        // acrender: the dots whose centres fall here (a dot's width beyond the viewport)
        let visible = self.visible_part(self.frame.border_box, thickness + 1.0);

        let mut path = BezPath::new();
        if self.frame.has_border_radius() {
            // Rounded corners: dots spaced evenly around the rounded centre line so
            // the ring wraps seamlessly around the corners.
            let mut centerline = self.frame.border_slice(0.0, 0.5).padding_box_path();
            centerline.close_path();
            let perimeter = centerline.perimeter(0.1);
            if perimeter <= 0.0 {
                return;
            }
            let count = (perimeter / (2.0 * thickness)).round().max(1.0);
            let spacing = perimeter / count;
            if count > MOST_DASHES {
                // acrender: too many dots all round, and Chrome draws the ring solid
                let solid = Stroke::new(thickness);
                path = kurbo::stroke(centerline.iter(), &solid, &Default::default(), 0.1);
            } else {
                for center in
                    sample_points_along_path(&centerline, spacing, count as usize, visible)
                {
                    path.extend(Circle::new(center, radius).path_elements(0.1));
                }
            }
        } else {
            // Square corners: a dot is anchored in each corner (both ends of the
            // edge, inset by the radius so it sits snugly in the corner) and the
            // rest are spread evenly between them.
            let bb = self.frame.border_box;
            let length = match edge {
                Edge::Top | Edge::Bottom => bb.width(),
                Edge::Left | Edge::Right => bb.height(),
            };
            if length <= 0.0 {
                return;
            }
            let dot_center = |along: f64| -> Point {
                match edge {
                    Edge::Top => Point::new(bb.x0 + along, bb.y0 + radius),
                    Edge::Bottom => Point::new(bb.x0 + along, bb.y1 - radius),
                    Edge::Left => Point::new(bb.x0 + radius, bb.y0 + along),
                    Edge::Right => Point::new(bb.x1 - radius, bb.y0 + along),
                }
            };

            let (lo, hi) = match edge {
                Edge::Top | Edge::Bottom => (visible.x0 - bb.x0, visible.x1 - bb.x0),
                Edge::Left | Edge::Right => (visible.y0 - bb.y0, visible.y1 - bb.y0),
            };
            let across = dot_center(0.0);
            let shows = match edge {
                Edge::Top | Edge::Bottom => (visible.y0..=visible.y1).contains(&across.y),
                Edge::Left | Edge::Right => (visible.x0..=visible.x1).contains(&across.x),
            };
            if shows {
                match dot_offsets(length, thickness, (lo, hi)) {
                    Some(offsets) => {
                        for along in offsets {
                            path.extend(Circle::new(dot_center(along), radius).path_elements(0.1));
                        }
                    }
                    // acrender: too many dots show, and Chrome draws the edge solid
                    None => {
                        let side = match edge {
                            Edge::Top => Rect::new(bb.x0, bb.y0, bb.x1, bb.y0 + thickness),
                            Edge::Bottom => Rect::new(bb.x0, bb.y1 - thickness, bb.x1, bb.y1),
                            Edge::Left => Rect::new(bb.x0, bb.y0, bb.x0 + thickness, bb.y1),
                            Edge::Right => Rect::new(bb.x1 - thickness, bb.y0, bb.x1, bb.y1),
                        };
                        path.extend(side.path_elements(0.1));
                    }
                }
            }
        }

        // acrender: the caller clips the dots where Blink does
        if let Some(clip) = clip {
            scene.push_clip_layer(Fill::NonZero, self.transform, clip);
        }
        scene.fill(Fill::NonZero, self.transform, color, None, &path);
        if clip.is_some() {
            scene.pop_layer();
        }
    }

    pub(crate) fn draw_table_borders(&self, scene: &mut impl PaintScene) {
        let SpecialElementData::TableRoot(table) = &self.element.special_data else {
            return;
        };
        let Some(collapsed) = &table.collapsed else {
            return;
        };
        let Some(grid_info) = &*table.computed_grid_info.borrow() else {
            return;
        };

        // acrender: the collapsed borders (`TableContext::collapsed`), each centred on its grid
        // line: a cell and the table hold half of those around them. A border across a row spans
        // the row's track; one along a column spans the column's track, and either reaches over the
        // corners at its ends that are its own (`Corner`) and stops short of the others. Solid borders
        // are drawn run by run, but for the corners that one with gaps in it has. Dashed, dotted and
        // double ones are drawn cell edge by cell edge, as in Chrome, each with its pattern from end
        // to end. Stronger borders are drawn over weaker ones, one fill per colour in turn.
        let (row_count, column_count) = collapsed.size();
        if row_count == 0 || column_count == 0 {
            return;
        }
        let columns = &grid_info.columns;
        let column_line = |line: usize| {
            grid_line(
                &columns.positions,
                columns.negative_implicit_tracks as usize,
                column_count,
                collapsed.rtl,
                line,
            )
        };
        let rows = &grid_info.rows;
        let captions = self.context.dom.table_captions(self.node.id);
        let below = captions.map_or(0.0, |captions| f64::from(captions.top));
        let row_line = |line: usize| {
            let line = grid_line(
                &rows.positions,
                rows.negative_implicit_tracks as usize,
                row_count,
                false,
                line,
            );
            line.map(|y| y + below)
        };

        let scale = self.scale;
        let visible = self.visible_part(self.frame.border_box, 0.0);
        let axes = self.node.writing_mode();
        let is_turned = axes.swaps_axes();
        let width = self.frame.border_box.width() / scale;
        let from_right = (!axes.is_vertical_lr()).then_some(width);
        // acrender: (strength, paint order among equally strong edges, colour, shape)
        let mut segments: Vec<((f32, u8), usize, Color, BezPath)> = Vec::new();
        let mut add = |edge: CollapsedEdge, piece: BorderPiece, order: usize| {
            let Some((node, side)) = edge.source.filter(|_| edge.is_visible()) else {
                return;
            };
            if piece.end <= piece.start {
                return;
            }
            let Some(style) = self.context.dom.get_node(node).and_then(|n| n.style()) else {
                return;
            };
            let g = &style.groups;
            let color = match side {
                PhysicalSide::Top => g.border_top_color(),
                PhysicalSide::Right => g.border_right_color(),
                PhysicalSide::Bottom => g.border_bottom_color(),
                _ => g.border_left_color(),
            };
            let color = values::color(style, color);
            if color == Color::TRANSPARENT {
                return;
            }
            let width = f64::from(edge.width);
            // acrender: in the collapsing model `inset` is drawn as `ridge` and `outset` as
            // `groove` (CSS 2.1 17.6.2.1), each piece shaded as the top or left side of a box
            let piece = match is_turned {
                true => piece.turned(from_right),
                false => piece,
            };
            let piece = piece.on_pixels(width, scale);
            let ridge = match edge.style {
                BorderStyle::Ridge | BorderStyle::Inset => true,
                BorderStyle::Groove | BorderStyle::Outset => false,
                _ => {
                    let path = piece.path(edge.style, width, scale, visible);
                    segments.push((edge.strength(), order, color, path));
                    return;
                }
            };
            let side = match piece.horizontal {
                true => Edge::Top,
                false => Edge::Left,
            };
            let (outer_color, inner_color) = grooved_edge_colors(color, side, ridge);
            let (outer, inner) = piece.halves(width, scale);
            segments.push((edge.strength(), order, outer_color, outer));
            segments.push((edge.strength(), order, inner_color, inner));
        };
        // acrender: Chrome paints the edges of a collapsed table row by row, each cell's left edge
        // and then its top one, the table's right edge last in the row and its bottom edges after
        // the last row; where two edges of one box both cover a corner, the later one shows there. The
        // order of the others is no matter, and leaves those of a colour together
        let per_row = 2 * (column_count + 1);
        let vertical_order = |row: usize, line: usize| 1 + row * per_row + 2 * line;
        let horizontal_order = |line: usize, column: usize| 2 + line * per_row + 2 * column;
        let styled = |edge: &CollapsedEdge| {
            !matches!(
                edge.style,
                BorderStyle::None | BorderStyle::Hidden | BorderStyle::Solid
            )
        };

        let corner = |row_line: usize, column_line: usize| {
            let (above, before) = (row_line.checked_sub(1), column_line.checked_sub(1));
            let before = before.and_then(|column| collapsed.horizontal_edge(row_line, column));
            let after = collapsed.horizontal_edge(row_line, column_line);
            let (left, right) = match collapsed.rtl {
                true => (after, before),
                false => (before, after),
            };
            Corner {
                above: above.and_then(|row| collapsed.vertical_edge(column_line, row)),
                below: collapsed.vertical_edge(column_line, row_line),
                left,
                right,
            }
        };
        let (vertical, horizontal) = (collapsed.vertical_runs(), collapsed.horizontal_runs());
        let has_gaps = (vertical.iter().chain(horizontal)).any(|run| styled(&run.edge));
        for run in vertical {
            let line = run.line as usize;
            let Some(x) = column_line(line) else {
                continue;
            };
            let is_whole =
                |row: usize| !styled(&run.edge) && (!has_gaps || corner(row, line).is_of_above());
            for (start, end) in stretches(run, is_whole) {
                let (Some(y0), Some(y1)) = (row_line(start), row_line(end)) else {
                    continue;
                };
                let (from, to) = (corner(start, line), corner(end, line));
                let is_shared = from.is_shared() || to.is_shared();
                let ((_, reach0), (_, reach1)) = (from.reach(), to.reach());
                let piece = BorderPiece {
                    horizontal: false,
                    start: match from.is_of_below() {
                        true => y0 - reach0,
                        false => y0 + reach0,
                    },
                    end: match to.is_of_above() {
                        true => y1 + reach1,
                        false => y1 - reach1,
                    },
                    at: x,
                };
                let order = match is_shared {
                    true => vertical_order(start, line),
                    false => 0,
                };
                add(run.edge, piece, order);
            }
        }
        for run in horizontal {
            let line = run.line as usize;
            let Some(y) = row_line(line) else {
                continue;
            };
            let is_whole = |column: usize| {
                !styled(&run.edge) && (!has_gaps || corner(line, column).is_of_left())
            };
            for (start, end) in stretches(run, is_whole) {
                let (Some(a), Some(b)) = (column_line(start), column_line(end)) else {
                    continue;
                };
                let (from, to) = (corner(line, start), corner(line, end));
                let is_shared = from.is_shared() || to.is_shared();
                let ((reach0, _), (reach1, _)) = (from.reach(), to.reach());
                let (from, to) = match collapsed.rtl {
                    true => ((b, reach1, to), (a, reach0, from)),
                    false => ((a, reach0, from), (b, reach1, to)),
                };
                let piece = BorderPiece {
                    horizontal: true,
                    start: match from.2.is_of_right() {
                        true => from.0 - from.1,
                        false => from.0 + from.1,
                    },
                    end: match to.2.is_of_left() {
                        true => to.0 + to.1,
                        false => to.0 - to.1,
                    },
                    at: y,
                };
                let order = match is_shared {
                    true => horizontal_order(line, start),
                    false => 0,
                };
                add(run.edge, piece, order);
            }
        }
        segments.sort_by(|a, b| {
            (a.0.0.total_cmp(&b.0.0))
                .then(a.0.1.cmp(&b.0.1))
                .then(a.1.cmp(&b.1))
        });
        let mut fill = |color: Color, path: BezPath| {
            scene.fill(Fill::NonZero, self.transform, color, None, &path);
        };
        let mut current: Option<(Color, BezPath)> = None;
        for (_, _, color, piece) in segments {
            match &mut current {
                Some((c, path)) if *c == color => path.extend(piece),
                _ => {
                    if let Some((c, path)) = current.take() {
                        fill(c, path);
                    }
                    current = Some((color, piece));
                }
            }
        }
        if let Some((color, path)) = current {
            fill(color, path);
        }
    }

    /// The outline's colour: `outline-color: auto` (acss's initial value) is the text colour (as
    /// Stylo's initial currentcolor; Chrome 159 rings a focus ring in it too)
    pub(crate) fn outline_color(&self) -> Color {
        match self.style.groups.outline_color() {
            AutoOr::Auto => values::current_color(&self.style),
            AutoOr::Color(color) => values::color(&self.style, color),
        }
    }

    /// acrender: `outline-style: auto`, a focus ring, as Blink paints it (`PaintFocusRing`) round
    /// `pieces` (border boxes in this box's space: its own, or the line pieces of an inline
    /// element) with corner radii `radii` (the border's, device px): a ring as wide as two thirds
    /// of 3px (zoomed, in whole device pixels) centred on the boundary of the pieces (snapped to
    /// device pixels) grown by `outline-offset` (in whole device pixels, a pixel less inside a
    /// border at least a pixel wide), in `color`, over a ring of the same width a third further
    /// out, white (rgb(16, 16, 16) in a dark colour scheme); corners 3px, or the border's radii
    /// grown by the offset and at least that. `outline-width` does not change it. Pieces that
    /// touch are ringed as one (`focus_ring::region_contours`). `alpha` fades both rings, as
    /// `draw_outline`'s
    pub(crate) fn draw_focus_ring(
        &self,
        scene: &mut impl PaintScene,
        (color, alpha): (Color, f32),
        pieces: &[Rect],
        radii: &crate::kurbo_css::NonUniformRoundedRectRadii,
    ) {
        use super::focus_ring;
        let g = &self.style.groups;
        // Blink's zoom is the device pixels of a CSS px; `AdjustBorderWidthByZoom` makes a width
        // whole device pixels, at least one
        let zoom = values::zoomed(&self.style, 1.0) as f64 * self.scale;
        let by_zoom = |width: f64| (width * zoom).floor().max(1.0);
        let stroke = if zoom >= 1.0 { by_zoom(3.0) } else { 3.0 };
        let (ring, inner) = (stroke / 3.0 * 2.0, stroke / 3.0);
        // the offset in whole device pixels (`OutlineOffsetInt`), less a pixel inside a border
        // (the thinnest of the element's four, whether or not a piece has that side)
        let offset = match *g.outline_offset() {
            ComputedOutlineOffset::Px(px) => {
                (values::zoomed(&self.style, px) as f64 * self.scale).trunc()
            }
            ComputedOutlineOffset::Inset => {
                -(values::zoomed(&self.style, g.outline_width().0) as f64 * self.scale)
            }
        };
        let side = |w: f32, s: &BorderStyle| match s {
            BorderStyle::None | BorderStyle::Hidden => 0.0,
            _ => values::zoomed(&self.style, w) as f64 * self.scale,
        };
        let thinnest = side(g.border_top_width().0, g.border_top_style())
            .min(side(g.border_right_width().0, g.border_right_style()))
            .min(side(g.border_bottom_width().0, g.border_bottom_style()))
            .min(side(g.border_left_width().0, g.border_left_style()));
        let inside = by_zoom(1.0);
        let ring_offset = match thinnest >= inside {
            true => offset - inside,
            false => offset,
        };
        // the pieces on whole device pixels (`ToPixelSnappedRect`); none empty
        let pieces: SmallVec<[Rect; 4]> = pieces
            .iter()
            .map(|b| {
                let [x0, y0, x1, y1] =
                    crate::text::snap_to_device(self.transform, [b.x0, b.y0, b.x1, b.y1]);
                Rect::new(x0, y0, x1, y1)
            })
            .filter(|r| r.width() > 0.0 && r.height() > 0.0)
            .collect();
        if pieces.is_empty() {
            return;
        }
        // corners: 3px, or the border's radii grown by the offset (not lessened for the border),
        // at least that
        let least = by_zoom(3.0);
        let rounded = [
            radii.top_left,
            radii.top_right,
            radii.bottom_right,
            radii.bottom_left,
        ]
        .iter()
        .any(|r| r.x > 0.0 || r.y > 0.0);
        let corner = |r: Vec2| match rounded {
            true => {
                let grow = |v: f64| match v > 0.0 {
                    true => (v + offset).max(0.0),
                    false => 0.0,
                };
                Vec2::new(grow(r.x).max(least), grow(r.y).max(least))
            }
            false => Vec2::new(least, least),
        };
        let corners = crate::kurbo_css::NonUniformRoundedRectRadii {
            top_left: corner(radii.top_left),
            top_right: corner(radii.top_right),
            bottom_right: corner(radii.bottom_right),
            bottom_left: corner(radii.bottom_left),
        };
        let uniform = [corners.top_right, corners.bottom_right, corners.bottom_left]
            .iter()
            .all(|&r| r == corners.top_left)
            && corners.top_left.x == corners.top_left.y;
        // each piece grown by `by`, but never past its middle (`AdjustedOutlineOffset`), in whole
        // pixels as Blink's integer rects
        let grown = |piece: &Rect, by: f64| {
            let (half_w, half_h) = (
                (piece.width() / 2.0).trunc(),
                (piece.height() / 2.0).trunc(),
            );
            let (dx, dy) = (by.max(-half_w), by.max(-half_h));
            Rect::new(piece.x0 - dx, piece.y0 - dy, piece.x1 + dx, piece.y1 + dy)
        };
        let outer = match self.dark_scheme() {
            true => Color::from_rgb8(16, 16, 16),
            false => Color::WHITE,
        }
        .multiply_alpha(alpha);
        let color = color.multiply_alpha(alpha);
        let stroke = Stroke::new(ring);
        for (by, paint) in [(ring_offset + inner.ceil(), outer), (ring_offset, color)] {
            let rects: SmallVec<[Rect; 4]> = pieces.iter().map(|p| grown(p, by)).collect();
            let contours = focus_ring::region_contours(&rects);
            let mut path = BezPath::new();
            match contours.as_slice() {
                // one box: a rounded rect (`DrawFocusRingRect`)
                [corners_of] if corners_of.len() == 4 => {
                    let (a, b) = (corners_of[0], corners_of[2]);
                    path = crate::kurbo_css::CssBox::new(
                        Rect::from_points(a, b),
                        Insets::ZERO,
                        Insets::ZERO,
                        0.0,
                        corners,
                    )
                    .border_box_path();
                    // (the box's path is left open, as a fill needs no close; a stroke round it
                    // does)
                    path.close_path();
                }
                contours => {
                    for contour in contours {
                        path.extend(match uniform {
                            true => focus_ring::corner_effect(contour, corners.top_left.x),
                            false => focus_ring::baked_radii(contour, &corners, &corners),
                        });
                    }
                }
            }
            if !path.elements().is_empty() {
                scene.stroke(&stroke, self.transform, paint, None, &path);
            }
        }
    }
}
