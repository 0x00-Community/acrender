use acde_scene::PaintScene;
use acdom::CollapsedEdge;
use acdom::node::SpecialElementData;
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
use acdom::acss::properties::PhysicalSide;
use acdom::acss::properties::keywords::{BorderStyle, OutlineStyle};
use acdom::acss::values::outline::{AutoOr, ComputedOutlineOffset};

/// acrender: the dark and light shades of an `inset`, `outset`, `groove` or `ridge` border in
/// `color`, as Chrome 159 picks them: Blink's `Color::Dark` and `Color::Light` of it, or, for a
/// colour no brighter than rgb(32, 32, 32) (whose dark shade would hardly show), its light shade
/// and that one's light shade
fn bevel_shades(color: Color) -> (Color, Color) {
    let darkest = crate::color::luminance(Color::from_rgb8(32, 32, 32));
    if crate::color::luminance(color) <= darkest {
        let light = blink_light(color);
        return (light, blink_light(light));
    }
    (blink_dark(color), blink_light(color))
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
fn dashed_ratios(thickness: f64, scale: f64) -> (f64, f64) {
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

/// acrender: the gap between the dashes of a dashed straight piece of a table border `length`
/// long, as Chrome picks it: dashes keep their length, a dash at each end, and of the two counts of
/// dashes around the natural one the gap closest to `gap` wins (the larger count on a tie); `None`
/// when not even one gap fits, the piece being drawn solid
fn chrome_dash_gap(length: f64, dash: f64, gap: f64) -> Option<f64> {
    let fewer = ((length + gap) / (dash + gap)).floor();
    let more = fewer + 1.0;
    let gap_for = |count: f64| (count > 1.0).then(|| (length - count * dash) / (count - 1.0));
    match (gap_for(fewer), gap_for(more).filter(|gap| *gap > 0.0)) {
        (Some(a), Some(b)) if (a - gap).abs() < (b - gap).abs() => Some(a),
        (_, Some(b)) => Some(b),
        (a, None) => a,
    }
}

/// acrender: where the centres of the dots of a dotted straight edge `length` long fall along
/// it (dots as wide as the edge is thick): one in each corner and the rest spread evenly
/// between them, about two dots apart, or a single dot in the middle of a short edge. Only
/// those from `lo` to `hi` along it, so that what shows of a very long edge is all that costs;
/// none when more than [`MOST_DASHES`] show, the edge being drawn solid as in Chrome
fn dot_offsets(length: f64, thickness: f64, (lo, hi): (f64, f64)) -> Option<Vec<f64>> {
    let radius = thickness / 2.0;
    let span = length - thickness;
    if span <= 0.0 {
        let middle = length / 2.0;
        return Some(match (lo..=hi).contains(&middle) {
            true => vec![middle],
            false => Vec::new(),
        });
    }
    let gaps = (span / (2.0 * thickness)).round().max(1.0);
    let spacing = span / gaps;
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
fn sample_points_along_path(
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

/// acrender: whether a cell edge of a collapsed border covers the corners at its start and at its
/// end, given the edges `before` and `after` it on the same line: a corner goes to the stronger
/// edge, to the one before it on a tie (as Chrome paints them)
fn owns_corners(
    edge: &CollapsedEdge,
    before: Option<CollapsedEdge>,
    after: Option<CollapsedEdge>,
) -> (bool, bool) {
    let strength = edge.strength();
    let strength_of = |other: Option<CollapsedEdge>| other.map(|other| other.strength());
    (
        strength_of(before).is_none_or(|before| strength > before),
        strength_of(after).is_none_or(|after| strength >= after),
    )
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
    /// The shape of the piece `width` (CSS px) thick drawn in `style`, in device px: dashes
    /// (`chrome_dash_gap`) or dots fitted from end to end, or for `double` two lines with a gap
    /// between them, the gap a third of the border rounded to whole CSS px and the lines sharing
    /// the rest, as in Chrome (solid when that leaves no gap); any other style is solid. Dashes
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
            BorderStyle::Dashed => {
                let (dash_ratio, gap_ratio) = dashed_ratios(thickness, scale);
                let dash = dash_ratio * thickness;
                let Some(gap) = chrome_dash_gap(length, dash, gap_ratio * thickness) else {
                    path.extend(rect(start, end, near, far).path_elements(0.1));
                    return path;
                };
                let first = ((lo - start - dash) / (dash + gap)).floor().max(0.0);
                let mut along = start + first * (dash + gap);
                // acrender: too many dashes show to make, and Chrome draws none
                if (hi.min(end) - along) / (dash + gap) > MOST_DASHES {
                    return path;
                }
                while along < end - 0.01 && along <= hi {
                    let to = (along + dash).min(end);
                    path.extend(rect(along, to, near, far).path_elements(0.1));
                    along = to + gap;
                }
            }
            BorderStyle::Dotted => match dot_offsets(length, thickness, (lo - start, hi - start)) {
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
            BorderStyle::Double if (width / 3.0).round() > 0.0 => {
                let band = (width - (width / 3.0).round()) / 2.0 * scale;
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
        // acrender: sides that differ are painted side by side as Blink does (box_border.rs)
        if self.frame.has_round_corners() && self.paint_box_border(scene, &self.box_border()) {
            return;
        }
        let style = &*self.style;
        let g = &style.groups;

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
        let all_solid = *g.border_top_style() == BorderStyle::Solid
            && *g.border_right_style() == BorderStyle::Solid
            && *g.border_bottom_style() == BorderStyle::Solid
            && *g.border_left_style() == BorderStyle::Solid;
        if all_solid {
            let color = values::color(style, g.border_top_color());
            let same_color = [
                g.border_right_color(),
                g.border_bottom_color(),
                g.border_left_color(),
            ]
            .iter()
            .all(|c| values::color(style, c) == color);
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
                        scene.stroke(&stroke, self.transform, color, None, &rr);
                        return;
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

        for &edge in &[Edge::Top, Edge::Right, Edge::Bottom, Edge::Left] {
            let (color, edge_style) = match edge {
                Edge::Top => (g.border_top_color(), *g.border_top_style()),
                Edge::Right => (g.border_right_color(), *g.border_right_style()),
                Edge::Bottom => (g.border_bottom_color(), *g.border_bottom_style()),
                Edge::Left => (g.border_left_color(), *g.border_left_style()),
            };
            let color = values::color(style, color);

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
    fn box_border(&self) -> BoxBorder {
        let style = &*self.style;
        let g = &style.groups;
        let side = |edge: Edge, style_of: BorderStyle, color| {
            BorderEdge::new(style_of, values::color(style, color), self.edge_width(edge))
        };
        BoxBorder::new([
            side(Edge::Top, *g.border_top_style(), g.border_top_color()),
            side(Edge::Right, *g.border_right_style(), g.border_right_color()),
            side(
                Edge::Bottom,
                *g.border_bottom_style(),
                g.border_bottom_color(),
            ),
            side(Edge::Left, *g.border_left_style(), g.border_left_color()),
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
        // the row's track; one along a column spans the column's track and reaches over the
        // corners to the middle of the widest borders across it there. Solid borders are drawn
        // run by run. Dashed, dotted and double ones are drawn cell edge by cell edge, as in
        // Chrome: each covers the corner at either end unless the edge beyond it on the line is
        // stronger (or as strong, at its start), and fits its pattern from end to end. Stronger
        // borders are drawn over weaker ones, one fill per colour in turn.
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
        // the last row; where equally strong `inset`, `outset`, `groove` or `ridge` edges both
        // cover a corner (`owns_corners`), the later one shows there
        let bevelled = |edge: &CollapsedEdge| {
            matches!(
                edge.style,
                BorderStyle::Inset | BorderStyle::Outset | BorderStyle::Groove | BorderStyle::Ridge
            )
        };
        let per_row = 2 * (column_count + 1);
        let vertical_order = |row: usize, line: usize| 1 + row * per_row + 2 * line;
        let horizontal_order = |line: usize, column: usize| 2 + line * per_row + 2 * column;
        let styled = |edge: &CollapsedEdge| {
            matches!(
                edge.style,
                BorderStyle::Dashed | BorderStyle::Dotted | BorderStyle::Double
            ) || bevelled(edge)
        };

        let across_rows = |row_line: usize, column_line: usize| -> f64 {
            [
                column_line.checked_sub(1),
                Some(column_line).filter(|c| *c < column_count),
            ]
            .into_iter()
            .flatten()
            .filter_map(|column| collapsed.horizontal_edge(row_line, column))
            .map(|edge| f64::from(edge.width) / 2.0)
            .fold(0.0, f64::max)
        };
        for run in collapsed.vertical_runs() {
            let line = run.line as usize;
            let Some(x) = column_line(line) else {
                continue;
            };
            if !styled(&run.edge) {
                let (Some(y0), Some(y1)) =
                    (row_line(run.start as usize), row_line(run.end as usize))
                else {
                    continue;
                };
                let piece = BorderPiece {
                    horizontal: false,
                    start: y0.min(y1),
                    end: y0.max(y1),
                    at: x,
                };
                add(run.edge, piece, 0);
                continue;
            }
            for row in run.start as usize..run.end as usize {
                let (Some(y0), Some(y1)) = (row_line(row), row_line(row + 1)) else {
                    continue;
                };
                let before = row
                    .checked_sub(1)
                    .and_then(|r| collapsed.vertical_edge(line, r));
                let after = collapsed.vertical_edge(line, row + 1);
                let (own0, own1) = owns_corners(&run.edge, before, after);
                let (reach0, reach1) = (across_rows(row, line), across_rows(row + 1, line));
                let piece = BorderPiece {
                    horizontal: false,
                    start: if own0 { y0 - reach0 } else { y0 + reach0 },
                    end: if own1 { y1 + reach1 } else { y1 - reach1 },
                    at: x,
                };
                let order = match bevelled(&run.edge) {
                    true => vertical_order(row, line),
                    false => 0,
                };
                add(run.edge, piece, order);
            }
        }
        let corner = |row_line: usize, column_line: usize| -> f64 {
            [
                row_line.checked_sub(1),
                Some(row_line).filter(|r| *r < row_count),
            ]
            .into_iter()
            .flatten()
            .map(|row| f64::from(collapsed.vertical_width(column_line, row)) / 2.0)
            .fold(0.0, f64::max)
        };
        for run in collapsed.horizontal_runs() {
            let Some(y) = row_line(run.line as usize) else {
                continue;
            };
            let line = run.line as usize;
            if !styled(&run.edge) {
                let (start, end) = (run.start as usize, run.end as usize);
                let (Some(a), Some(b)) = (column_line(start), column_line(end)) else {
                    continue;
                };
                let (a, b) = ((a, corner(line, start)), (b, corner(line, end)));
                let ((x0, reach0), (x1, reach1)) = if a.0 <= b.0 { (a, b) } else { (b, a) };
                let piece = BorderPiece {
                    horizontal: true,
                    start: x0 - reach0,
                    end: x1 + reach1,
                    at: y,
                };
                add(run.edge, piece, 0);
                continue;
            }
            for column in run.start as usize..run.end as usize {
                let (Some(a), Some(b)) = (column_line(column), column_line(column + 1)) else {
                    continue;
                };
                let before = column
                    .checked_sub(1)
                    .and_then(|c| collapsed.horizontal_edge(line, c));
                let after = collapsed.horizontal_edge(line, column + 1);
                let (own0, own1) = owns_corners(&run.edge, before, after);
                let (reach0, reach1) = (corner(line, column), corner(line, column + 1));
                // acrender: in the direction the columns run (right to left with `rtl`)
                let sign = if b >= a { 1.0 } else { -1.0 };
                let start = if own0 {
                    a - sign * reach0
                } else {
                    a + sign * reach0
                };
                let end = if own1 {
                    b + sign * reach1
                } else {
                    b - sign * reach1
                };
                let piece = BorderPiece {
                    horizontal: true,
                    start: start.min(end),
                    end: start.max(end),
                    at: y,
                };
                let order = match bevelled(&run.edge) {
                    true => horizontal_order(line, column),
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

    /// ❌ dotted - Defines a dotted border
    /// ❌ dashed - Defines a dashed border
    /// ✅ solid - Defines a solid border
    /// ❌ double - Defines a double border
    /// ❌ groove - Defines a 3D grooved border. The effect depends on the border-color value
    /// ❌ ridge - Defines a 3D ridged border. The effect depends on the border-color value
    /// ❌ inset - Defines a 3D inset border. The effect depends on the border-color value
    /// ❌ outset - Defines a 3D outset border. The effect depends on the border-color value
    /// ✅ none - Defines no border
    /// ✅ hidden - Defines a hidden border
    ///
    /// acrender: `alpha` fades it: the element's opacity when it is drawn outside its opacity
    /// layer (a backdrop filter's, which covers the border box only), else 1
    pub(crate) fn draw_outline(&self, scene: &mut impl PaintScene, alpha: f32) {
        let g = &self.style.groups;
        let color = self.outline_color();

        let style = match *g.outline_style() {
            OutlineStyle::Auto => {
                let (pieces, radii) = ([self.frame.border_box], &self.frame.border_radii);
                return self.draw_focus_ring(scene, (color, alpha), &pieces, radii);
            }
            OutlineStyle::None => BorderStyle::None,
            OutlineStyle::Dotted => BorderStyle::Dotted,
            OutlineStyle::Dashed => BorderStyle::Dashed,
            OutlineStyle::Solid => BorderStyle::Solid,
            OutlineStyle::Double => BorderStyle::Double,
            OutlineStyle::Groove => BorderStyle::Groove,
            OutlineStyle::Ridge => BorderStyle::Ridge,
            OutlineStyle::Inset => BorderStyle::Inset,
            OutlineStyle::Outset => BorderStyle::Outset,
        };

        let color = color.multiply_alpha(alpha);
        // acrender: stroke the outline's centre line, honouring `outline-offset` (upstream always drew
        // it just outside the border box, so a negative offset inside a clipping ancestor vanished)
        // and drawing `dashed`/`dotted` as such (upstream: solid). Corners follow border-radius
        // grown by the offset, like Firefox.
        if matches!(style, BorderStyle::None | BorderStyle::Hidden)
            || self.frame.outline_width <= 0.0
        {
            return;
        }
        let width = self.frame.outline_width;
        // `outline-offset: inset` puts the outline just inside the border box
        let offset = match *g.outline_offset() {
            ComputedOutlineOffset::Px(px) => values::zoomed(&self.style, px) as f64 * self.scale,
            ComputedOutlineOffset::Inset => -width,
        };
        let grow = offset + width / 2.0;
        let radii = &self.frame.border_radii;
        let corner = |r: Vec2| {
            if r.x.max(r.y) > 0.0 {
                ((r.x + r.y) / 2.0 + grow).max(0.0)
            } else {
                0.0
            }
        };
        // acrender: corner shapes other than round follow the element's corners (CSS Borders 4)
        let outer = self.frame.border_box.inflate(grow, grow);
        let centerline = match self.frame.has_round_corners() {
            true => outer
                .to_rounded_rect((
                    corner(radii.top_left),
                    corner(radii.top_right),
                    corner(radii.bottom_right),
                    corner(radii.bottom_left),
                ))
                .to_path(0.1),
            false => {
                let grown = |r: Vec2| Vec2::new(corner(r), corner(r));
                let radii = crate::kurbo_css::NonUniformRoundedRectRadii {
                    top_left: grown(radii.top_left),
                    top_right: grown(radii.top_right),
                    bottom_right: grown(radii.bottom_right),
                    bottom_left: grown(radii.bottom_left),
                };
                crate::kurbo_css::CssBox::new(outer, Insets::ZERO, Insets::ZERO, 0.0, radii)
                    .with_corner_shapes(self.frame.corner_shapes)
                    .border_box_path()
            }
        };
        let (dash, gap) = match style {
            BorderStyle::Dashed => dashed_ratios(width, self.scale),
            BorderStyle::Dotted => (1.0, 1.0),
            _ => {
                let stroke = Stroke::new(width).with_join(Join::Miter);
                scene.stroke(&stroke, self.transform, color, None, &centerline);
                return;
            }
        };
        // a whole number of dash periods around the perimeter, so the pattern closes cleanly
        let perimeter = centerline.perimeter(0.1);
        let period0 = (dash + gap) * width;
        let period = perimeter / (perimeter / period0).round().max(1.0);
        let stroke = Stroke::new(width).with_caps(Cap::Butt).with_dashes(
            0.0,
            [period * dash / (dash + gap), period * gap / (dash + gap)],
        );
        scene.stroke(&stroke, self.transform, color, None, &centerline);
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
        if g.outline_width().0 <= 0.0 {
            return;
        }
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
                            false => focus_ring::baked_radii(contour, &corners),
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
