//! acrender: paths out of acss computed values: SVG path data (`d`, `path()`) and the CSS basic
//! shapes (`clip-path`), for the painter and the SVG tree.

use acde_scene::peniko::Fill;
use acss::ComputedStyle;
use acss::values::angle::ComputedAngle;
use acss::values::calc::ComputedLp;
use acss::values::decoration::CornerOf;
use acss::values::shape::{
    Anchor, CommandOf, ComputedBasicShape, ControlOf, Corners, EndPointOf, Extent, FillRule,
    LineOf, RadiusOf, ShapeOf,
};
use acss::values::svg::{PathCommand, Segment};
use acss::values::transform::ComputedPositionPair;
use kurbo::{Affine, Arc, BezPath, Point, Rect, SvgArc, Vec2};
use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, SQRT_2, TAU};

/// Adds `arc`, from the point the path is at, a curve for each eighth of a turn: these are within
/// 1 / 200 000 of the radius (an icon is drawn at any size), and an arc in parts is the whole one
pub(crate) fn add_arc(path: &mut BezPath, arc: &Arc) {
    let count = (arc.sweep_angle.abs() / FRAC_PI_4 - 1e-6).ceil().max(1.0);
    let step = arc.sweep_angle / count;
    let handle = (step / 4.0).tan() * 4.0 / 3.0;
    let place = Affine::translate(arc.center.to_vec2())
        * Affine::rotate(arc.x_rotation)
        * Affine::scale_non_uniform(arc.radii.x, arc.radii.y);
    let on = |angle: f64| Vec2::from_angle(angle);
    for part in 0..count as usize {
        let start = arc.start_angle + step * part as f64;
        let (a, b) = (on(start), on(start + step));
        let (from, to) = (a + a.turn_90() * handle, b - b.turn_90() * handle);
        path.curve_to(
            place * from.to_point(),
            place * to.to_point(),
            place * b.to_point(),
        );
    }
}

use crate::css_values::{self, position_px};

fn lp_px(lp: &ComputedLp, basis: f64, zoom: f64) -> f64 {
    f64::from(css_values::resolve(lp, basis as f32, zoom as f32))
}

/// The rule `shape` says what is inside it by
pub fn fill_rule(shape: &ComputedBasicShape) -> Fill {
    match shape {
        ShapeOf::Polygon(FillRule::Evenodd, ..)
        | ShapeOf::Path(FillRule::Evenodd, _)
        | ShapeOf::Shape(FillRule::Evenodd, ..) => Fill::EvenOdd,
        _ => Fill::NonZero,
    }
}

/// The path of a CSS basic shape in the reference box `reference`, the shape's lengths times `zoom`;
/// empty when the shape encloses nothing
pub fn basic_shape(
    style: &ComputedStyle,
    shape: &ComputedBasicShape,
    reference: Rect,
    zoom: f64,
) -> BezPath {
    let center = Point::new(reference.width() / 2.0, reference.height() / 2.0);
    basic_shape_from(style, shape, reference, zoom, center)
}

/// The path of `shape` as [`basic_shape`] has it, with the center of a circle or ellipse that says none at
/// `start` in the reference box
pub(crate) fn basic_shape_from(
    style: &ComputedStyle,
    shape: &ComputedBasicShape,
    reference: Rect,
    zoom: f64,
    start: Point,
) -> BezPath {
    let (w, h) = (reference.width(), reference.height());
    let (ox, oy) = (reference.x0, reference.y0);
    let lp = |lp: &ComputedLp, basis: f64| lp_px(lp, basis, zoom);
    let center = |position: Option<&ComputedPositionPair>| match position {
        None => start,
        Some(at) => Point::new(
            position_px(style, &at.x, w, zoom),
            position_px(style, &at.y, h, zoom),
        ),
    };
    let round = |rect: Rect, corners: &Corners<ComputedLp>| {
        let radii = corners.as_ref().map(|corners| {
            let radius =
                |c: &CornerOf<ComputedLp>| Vec2::new(lp(&c.horizontal, w), lp(&c.vertical, h));
            corners.each_ref().map(radius)
        });
        rounded_rect(rect, radii.unwrap_or_default())
    };

    match shape {
        ShapeOf::Circle(radius, position) => {
            let at = center(position.as_ref());
            let r = match radius {
                Some(RadiusOf::Length(r)) => lp(r, either_way(w, h)),
                Some(RadiusOf::Extent(extent)) => circle_radius(*extent, at, w, h),
                None => circle_radius(Extent::ClosestSide, at, w, h),
            };
            ellipse(reference.origin() + at.to_vec2(), r, r)
        }
        ShapeOf::Ellipse(radii, position) => {
            let at = center(position.as_ref());
            // one radius (an extent) is both semi-axes
            let (rx, ry) = match radii {
                Some((rx, ry)) => (Some(rx), Some(ry.as_ref().unwrap_or(rx))),
                None => (None, None),
            };
            let semi_axis = |radius: Option<&RadiusOf<ComputedLp>>, along: f64, basis: f64| {
                let (near, far) = sides(along, basis);
                match radius {
                    Some(RadiusOf::Length(r)) => lp(r, basis),
                    None | Some(RadiusOf::Extent(Extent::ClosestSide)) => near,
                    Some(RadiusOf::Extent(Extent::FarthestSide)) => far,
                    // the way to a corner is as long for either (as Chrome and WPT have it)
                    Some(RadiusOf::Extent(corner)) => circle_radius(*corner, at, w, h),
                }
            };
            let (rx, ry) = (semi_axis(rx, at.x, w), semi_axis(ry, at.y, h));
            ellipse(reference.origin() + at.to_vec2(), rx, ry)
        }
        ShapeOf::Polygon(_fill, radius, points) => {
            let points = (points.iter()).map(|(x, y)| Point::new(ox + lp(x, w), oy + lp(y, h)));
            if let Some(radius) = radius {
                return rounded_polygon(&points.collect::<Vec<_>>(), lp(radius, either_way(w, h)));
            }
            let mut path = BezPath::new();
            for (i, point) in points.enumerate() {
                if i == 0 {
                    path.move_to(point);
                } else {
                    path.line_to(point);
                }
            }
            if !path.is_empty() {
                path.close_path();
            }
            path
        }
        // acss computes `xywh()` and `rect()` as `inset()` (top, right, bottom, left)
        ShapeOf::Inset([top, right, bottom, left], corners) => {
            let x0 = ox + lp(left, w);
            let y0 = oy + lp(top, h);
            let x1 = ox + w - lp(right, w);
            let y1 = oy + h - lp(bottom, h);
            round(Rect::new(x0, y0, x1, y1), corners)
        }
        ShapeOf::Xywh([x, y, width, height], corners) => {
            let x0 = ox + lp(x, w);
            let y0 = oy + lp(y, h);
            round(
                Rect::new(x0, y0, x0 + lp(width, w), y0 + lp(height, h)),
                corners,
            )
        }
        ShapeOf::Rect(sides, corners) => {
            let side = |side: &Option<ComputedLp>, basis: f64, auto: f64| {
                side.as_ref().map_or(auto, |l| lp(l, basis))
            };
            let x0 = ox + side(&sides[3], w, 0.0);
            let y0 = oy + side(&sides[0], h, 0.0);
            let x1 = ox + side(&sides[1], w, w);
            let y1 = oy + side(&sides[2], h, h);
            round(Rect::new(x0, y0, x1, y1), corners)
        }
        // path() numbers are px: zoomed (as Chrome 158 clips with them)
        ShapeOf::Path(_fill, commands) => svg_path(commands)
            .map(|p| Affine::translate((ox, oy)) * Affine::scale(zoom) * p.path)
            .unwrap_or_default(),
        ShapeOf::Shape(_fill, from, commands) => {
            let point = |p: &ComputedPositionPair| {
                Point::new(
                    position_px(style, &p.x, w, zoom),
                    position_px(style, &p.y, h, zoom),
                )
            };
            let mut p = shape_to_bezpath(
                point(from),
                commands,
                w,
                h,
                &|l, basis| lp(l, basis),
                &point,
            );
            p.apply_affine(Affine::translate((ox, oy)));
            p
        }
    }
}

/// The part of a picture `width` by `height` CSS px large that `object-view-box` has the element
/// show as if it were all of it; `None` for all of it, as when the part has no area
pub fn object_view_box(style: &ComputedStyle, width: f64, height: f64) -> Option<Rect> {
    let shape = style.groups.object_view_box().0.as_deref()?;
    let along = |length: &ComputedLp, basis: f64| -> f64 {
        css_values::resolve(length, basis as f32, 1.0).into()
    };
    let (x, y) = (
        |l: &ComputedLp| along(l, width),
        |l: &ComputedLp| along(l, height),
    );
    let part = match shape {
        ShapeOf::Inset([top, right, bottom, left], _) => {
            Rect::new(x(left), y(top), width - x(right), height - y(bottom))
        }
        ShapeOf::Xywh([left, top, across, down], _) => {
            Rect::from_origin_size((x(left), y(top)), (x(across), y(down)))
        }
        ShapeOf::Rect([top, right, bottom, left], _) => Rect::new(
            left.as_ref().map_or(0.0, x),
            top.as_ref().map_or(0.0, y),
            right.as_ref().map_or(width, x),
            bottom.as_ref().map_or(height, y),
        ),
        _ => return None,
    };
    (part.is_finite() && part.width() > 0.0 && part.height() > 0.0).then_some(part)
}

/// The polygon through `points` with an arc of `radius` at each corner, less where the sides that meet
/// there are too short: an arc takes no more than half of each (CSS Shapes 2, `polygon()`)
fn rounded_polygon(points: &[Point], radius: f64) -> BezPath {
    let mut path = BezPath::new();
    let mut corners = points.to_vec();
    corners.dedup();
    while corners.len() > 1 && corners.first() == corners.last() {
        corners.pop();
    }
    let count = corners.len();
    for (index, &corner) in corners.iter().enumerate() {
        let before = corners[(index + count - 1) % count] - corner;
        let after = corners[(index + 1) % count] - corner;
        // half the turn left between the two sides
        let half = before.cross(after).abs().atan2(before.dot(after)) / 2.0;
        let reach = (radius / half.tan()).min(before.hypot().min(after.hypot()) / 2.0);
        // (nothing to round where a side goes on straight or back)
        let is_sharp = !(reach > 1e-9 && half > 1e-9);
        let (from, to) = match is_sharp {
            true => (corner, corner),
            false => (
                corner + before.normalize() * reach,
                corner + after.normalize() * reach,
            ),
        };
        match index {
            0 => path.move_to(from),
            _ => path.line_to(from),
        }
        if !is_sharp {
            let radius = reach * half.tan();
            let middle =
                corner + (before.normalize() + after.normalize()).normalize() * reach.hypot(radius);
            let start = from - middle;
            let turned = start.cross(to - middle).atan2(start.dot(to - middle));
            let radii = Vec2::splat(radius);
            add_arc(
                &mut path,
                &Arc::new(middle, radii, start.atan2(), turned, 0.0),
            );
        }
    }
    if count > 0 {
        path.close_path();
    }
    path
}

/// What a percentage is of, in a box of `w` by `h`, for a length that is neither horizontal nor
/// vertical (as in SVG)
fn either_way(w: f64, h: f64) -> f64 {
    w.hypot(h) / SQRT_2
}

/// How far a circle about `at`, a point in a box of `w` by `h`, reaches for `extent`
fn circle_radius(extent: Extent, at: Point, w: f64, h: f64) -> f64 {
    let (near_x, far_x) = sides(at.x, w);
    let (near_y, far_y) = sides(at.y, h);
    match extent {
        Extent::ClosestSide => near_x.min(near_y),
        Extent::FarthestSide => far_x.max(far_y),
        Extent::ClosestCorner => near_x.hypot(near_y),
        Extent::FarthestCorner => far_x.hypot(far_y),
    }
}

/// How far the nearer and the farther end of a side of `size` are from the point at `at`
fn sides(at: f64, size: f64) -> (f64, f64) {
    let (start, end) = (at.abs(), (size - at).abs());
    (start.min(end), start.max(end))
}

/// Clockwise from three o'clock (SVG 2 §10.3); empty without two radii
pub(crate) fn ellipse(center: Point, rx: f64, ry: f64) -> BezPath {
    let mut path = BezPath::new();
    if rx > 0.0 && ry > 0.0 {
        path.move_to(center + Vec2::new(rx, 0.0));
        add_arc(&mut path, &Arc::new(center, (rx, ry), 0.0, TAU, 0.0));
        path.close_path();
    }
    path
}

/// Clockwise from the end of the top left corner, as SVG 2 §10.2 draws it (dashes start there);
/// empty when `rect` has no area. `radii` are from the top left corner on: those that do not fit all
/// shrink as `border-radius` does, and a corner with only one is square.
pub(crate) fn rounded_rect(rect: Rect, radii: [Vec2; 4]) -> BezPath {
    let mut path = BezPath::new();
    let Rect { x0, y0, x1, y1 } = rect;
    if !(x1 > x0 && y1 > y0) {
        return path;
    }
    let [a, b, c, d] = radii.map(|r| match r.x > 0.0 && r.y > 0.0 {
        true => r,
        false => Vec2::ZERO,
    });
    let fits = [
        (rect.width(), a.x + b.x),
        (rect.height(), b.y + c.y),
        (rect.width(), c.x + d.x),
        (rect.height(), d.y + a.y),
    ]
    .into_iter()
    .filter(|(side, wanted)| wanted > side)
    .map(|(side, wanted)| side / wanted)
    .fold(1.0, f64::min);
    let [a, b, c, d] = [a, b, c, d].map(|r| r * fits);
    let corners = [
        ((x1 - b.x, y0), (x1 - b.x, y0 + b.y), b),
        ((x1, y1 - c.y), (x1 - c.x, y1 - c.y), c),
        ((x0 + d.x, y1), (x0 + d.x, y1 - d.y), d),
        ((x0, y0 + a.y), (x0 + a.x, y0 + a.y), a),
    ];
    path.move_to((x0 + a.x, y0));
    for (turn, (start, center, radii)) in corners.into_iter().enumerate() {
        // the start is where the path is when it began with a square top left corner
        if radii != Vec2::ZERO || turn < 3 {
            path.line_to(start);
        }
        if radii != Vec2::ZERO {
            let from = FRAC_PI_2 * (turn as f64 - 1.0);
            add_arc(&mut path, &Arc::new(center, radii, from, FRAC_PI_2, 0.0));
        }
    }
    path.close_path();
    path
}

/// SVG path data as drawn, and where each command ends: how many of `path`'s elements it and the
/// commands before it make (an arc makes several), for the vertices markers go on
pub struct SvgPath {
    pub path: BezPath,
    pub ends: Vec<usize>,
}

/// The control point of the last curve, for the smooth commands: only one of the same degree is
/// reflected
#[derive(Clone, Copy)]
enum LastControl {
    None,
    Quad(Point),
    Cubic(Point),
}

/// The path segments `d`, `path()` and `shape()` build
struct PathBuilder {
    bez: BezPath,
    cur: Point,
    subpath_start: Point,
    /// the last command closed the subpath: the next segment starts another one at its start, which
    /// a `BezPath` needs spelled out
    closed: bool,
    last_control: LastControl,
}

impl PathBuilder {
    fn new() -> Self {
        Self {
            bez: BezPath::new(),
            cur: Point::ZERO,
            subpath_start: Point::ZERO,
            closed: false,
            last_control: LastControl::None,
        }
    }

    fn close(&mut self) {
        if !self.closed {
            self.bez.close_path();
        }
        self.cur = self.subpath_start;
        self.closed = true;
        self.last_control = LastControl::None;
    }

    fn reopen(&mut self) {
        if std::mem::take(&mut self.closed) {
            self.bez.move_to(self.subpath_start);
        }
    }

    fn move_to(&mut self, p: Point) {
        self.closed = false;
        self.bez.move_to(p);
        self.cur = p;
        self.subpath_start = p;
        self.last_control = LastControl::None;
    }

    fn line_to(&mut self, p: Point) {
        self.reopen();
        self.bez.line_to(p);
        self.cur = p;
        self.last_control = LastControl::None;
    }

    fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) {
        self.reopen();
        self.bez.curve_to(c1, c2, p);
        self.last_control = LastControl::Cubic(c2);
        self.cur = p;
    }

    fn quad_to(&mut self, c1: Point, p: Point) {
        self.reopen();
        self.bez.quad_to(c1, p);
        self.last_control = LastControl::Quad(c1);
        self.cur = p;
    }

    fn mirrored(&self, control: Point) -> Point {
        Point::new(2.0 * self.cur.x - control.x, 2.0 * self.cur.y - control.y)
    }

    /// The first control point of a smooth cubic: the last cubic's second one mirrored about the
    /// current point, else the current point
    fn smooth_cubic(&self) -> Point {
        match self.last_control {
            LastControl::Cubic(c) => self.mirrored(c),
            _ => self.cur,
        }
    }

    /// The control point of a smooth quadratic, as [`Self::smooth_cubic`]
    fn smooth_quad(&self) -> Point {
        match self.last_control {
            LastControl::Quad(c) => self.mirrored(c),
            _ => self.cur,
        }
    }

    /// An elliptical arc; `sweep` (clockwise) and `x_rotation` (radians) as kurbo's [`SvgArc`]
    /// takes them. One with a zero radius is a line, and one that goes nowhere nothing (SVG 2 §9.5.1)
    fn arc_to(&mut self, p: Point, radii: Vec2, x_rotation: f64, large_arc: bool, sweep: bool) {
        let svg_arc = SvgArc {
            from: self.cur,
            to: p,
            radii,
            x_rotation,
            large_arc,
            sweep,
        };
        if p == self.cur {
            self.last_control = LastControl::None;
            return;
        }
        let Some(arc) = Arc::from_svg_arc(&svg_arc) else {
            return self.line_to(p);
        };
        self.reopen();
        let first = self.bez.elements().len();
        add_arc(&mut self.bez, &arc);
        // the arc is computed from its centre: end it exactly where it was asked to
        let last = self.bez.elements().len();
        if last > first
            && let Some(kurbo::PathEl::CurveTo(_, _, end)) = self.bez.elements_mut().last_mut()
        {
            *end = p;
        }
        self.last_control = LastControl::None;
        self.cur = p;
    }
}

/// SVG path data in its own coordinates; `None` when there are no commands
pub fn svg_path(commands: &[PathCommand]) -> Option<SvgPath> {
    if commands.is_empty() {
        return None;
    }
    let mut b = PathBuilder::new();
    let mut ends = Vec::with_capacity(commands.len());
    for command in commands {
        let origin = if command.relative {
            b.cur.to_vec2()
        } else {
            Vec2::ZERO
        };
        let at = |x: f32, y: f32| Point::new(x as f64, y as f64) + origin;
        match command.segment {
            Segment::Close => b.close(),
            Segment::Move { x, y } => b.move_to(at(x, y)),
            Segment::Line { x, y } => b.line_to(at(x, y)),
            Segment::Horizontal { x } => b.line_to(Point::new(x as f64 + origin.x, b.cur.y)),
            Segment::Vertical { y } => b.line_to(Point::new(b.cur.x, y as f64 + origin.y)),
            Segment::Curve {
                x1,
                y1,
                x2,
                y2,
                x,
                y,
            } => b.cubic_to(at(x1, y1), at(x2, y2), at(x, y)),
            Segment::Smooth { x2, y2, x, y } => {
                b.cubic_to(b.smooth_cubic(), at(x2, y2), at(x, y));
            }
            Segment::Quad { x1, y1, x, y } => b.quad_to(at(x1, y1), at(x, y)),
            Segment::SmoothQuad { x, y } => b.quad_to(b.smooth_quad(), at(x, y)),
            Segment::Arc {
                rx,
                ry,
                rotation,
                large,
                sweep,
                x,
                y,
            } => b.arc_to(
                at(x, y),
                Vec2::new(rx as f64, ry as f64),
                (rotation as f64).to_radians(),
                large,
                sweep,
            ),
        }
        ends.push(b.bez.elements().len());
    }
    Some(SvgPath { path: b.bez, ends })
}

/// Convert a `shape()` (starting at `from`) to a kurbo BezPath in the reference box's
/// coordinates; `lp` resolves a length-percentage against a basis, `point` a position
fn shape_to_bezpath(
    from: Point,
    commands: &[CommandOf<ComputedLp, ComputedPositionPair, ComputedAngle>],
    w: f64,
    h: f64,
    lp: &dyn Fn(&ComputedLp, f64) -> f64,
    point: &dyn Fn(&ComputedPositionPair) -> Point,
) -> BezPath {
    let mut b = PathBuilder::new();
    b.move_to(from);
    let end = |end: &EndPointOf<ComputedLp, ComputedPositionPair>, cur: Point| match end {
        EndPointOf::To(p) => point(p),
        EndPointOf::By(x, y) => Point::new(cur.x + lp(x, w), cur.y + lp(y, h)),
    };
    // A control point; relative ones are from the command's start, its end or the reference box
    // origin (when not given: the start for a `by` end point, the origin for a `to` one)
    let control = |control: &ControlOf<ComputedLp, ComputedPositionPair>,
                   by: bool,
                   cur: Point,
                   end: Point| match control {
        ControlOf::Position(p) => point(p),
        ControlOf::Relative(x, y, anchor) => {
            let base = match anchor.unwrap_or(if by { Anchor::Start } else { Anchor::Origin }) {
                Anchor::Start => cur,
                Anchor::End => end,
                Anchor::Origin => Point::ZERO,
            };
            Point::new(base.x + lp(x, w), base.y + lp(y, h))
        }
    };
    let line = |line: &LineOf<ComputedLp>, cur: f64, basis: f64| match line {
        LineOf::To(l) => lp(l, basis),
        LineOf::By(l) => cur + lp(l, basis),
        LineOf::ToKeyword(k) => match *k {
            "left" | "top" | "x-start" | "y-start" => 0.0,
            "center" => basis / 2.0,
            _ => basis,
        },
    };
    for command in commands {
        let cur = b.cur;
        match command {
            CommandOf::Close => b.close(),
            CommandOf::Move(e) => b.move_to(end(e, cur)),
            CommandOf::Line(e) => b.line_to(end(e, cur)),
            CommandOf::HLine(l) => b.line_to(Point::new(line(l, cur.x, w), cur.y)),
            CommandOf::VLine(l) => b.line_to(Point::new(cur.x, line(l, cur.y, h))),
            CommandOf::Curve(e, c1, c2) => {
                let by = matches!(e, EndPointOf::By(..));
                let p = end(e, cur);
                let c1 = control(c1, by, cur, p);
                match c2 {
                    Some(c2) => b.cubic_to(c1, control(c2, by, cur, p), p),
                    None => b.quad_to(c1, p),
                }
            }
            CommandOf::Smooth(e, c2) => {
                let by = matches!(e, EndPointOf::By(..));
                let p = end(e, cur);
                match c2 {
                    Some(c2) => b.cubic_to(b.smooth_cubic(), control(c2, by, cur, p), p),
                    None => b.quad_to(b.smooth_quad(), p),
                }
            }
            CommandOf::Arc {
                end: e,
                rx,
                ry,
                cw,
                large,
                rotate,
            } => {
                let p = end(e, cur);
                let radii = match ry {
                    Some(ry) => Vec2::new(lp(rx, w), lp(ry, h)),
                    None => Vec2::splat(lp(rx, either_way(w, h))),
                };
                let rotate = rotate.as_ref().map_or(0.0, css_values::degrees);
                // `cw` is the SVG sweep flag 1 (clockwise in y-down space, kurbo's sweep)
                b.arc_to(p, radii, rotate.to_radians(), *large, *cw)
            }
        }
    }
    b.bez
}

#[cfg(test)]
mod tests {
    use super::*;
    use kurbo::{ParamCurve as _, Shape as _};
    use std::f64::consts::PI;

    #[test]
    fn the_corners_of_a_polygon_are_rounded_as_far_as_its_sides_let_them() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0)].map(Point::from);
        let area = |radius: f64| rounded_polygon(&square, radius).area();
        let cut = |radius: f64| 100.0 - (4.0 - PI) * radius * radius;
        for (asked, got) in [(0.0, 0.0), (2.0, 2.0), (5.0, 5.0), (50.0, 5.0)] {
            assert!((area(asked) - cut(got)).abs() < 1e-3, "{asked}");
        }
        // the other way round, with a point twice and one on a side
        let turned = [
            (0.0, 10.0),
            (10.0, 10.0),
            (10.0, 10.0),
            (10.0, 0.0),
            (5.0, 0.0),
            (0.0, 0.0),
        ];
        let turned = rounded_polygon(&turned.map(Point::from), 2.0).area();
        assert!((turned + cut(2.0)).abs() < 1e-3, "{turned}");
        assert!(rounded_polygon(&[], 2.0).is_empty());
        assert!(rounded_polygon(&square[..1], 2.0).is_finite());
        assert!(rounded_polygon(&square[..2], 2.0).is_finite());
    }

    #[test]
    fn an_arc_is_round_at_any_size_and_the_same_in_parts() {
        let arc = |start: f64, sweep: f64| Arc::new((3.0, 4.0), (200.0, 200.0), start, sweep, 0.0);
        let (mut whole, mut halves) = (BezPath::new(), BezPath::new());
        whole.move_to((203.0, 4.0));
        halves.move_to((203.0, 4.0));
        add_arc(&mut whole, &arc(0.0, 2.0 * PI));
        add_arc(&mut halves, &arc(0.0, PI));
        add_arc(&mut halves, &arc(PI, PI));
        for (a, b) in whole.segments().zip(halves.segments()) {
            assert!((a.end() - b.end()).hypot() < 1e-9);
            for t in 0..=10 {
                let radius = (a.eval(f64::from(t) / 10.0) - Point::new(3.0, 4.0)).hypot();
                assert!((radius - 200.0).abs() < 1e-3, "{radius}");
            }
        }
        assert_eq!(whole.segments().count(), halves.segments().count());
    }

    #[test]
    fn a_circle_reaches_the_sides_and_corners_of_its_box() {
        let reach = |at: (f64, f64)| {
            [
                Extent::ClosestSide,
                Extent::FarthestSide,
                Extent::ClosestCorner,
                Extent::FarthestCorner,
            ]
            .map(|extent| circle_radius(extent, at.into(), 100.0, 50.0))
        };
        assert_eq!(
            reach((30.0, 10.0)),
            [10.0, 70.0, 1000f64.sqrt(), 6500f64.sqrt()]
        );
        // a side is as far as it is from a centre outside the box too
        assert_eq!(reach((-10.0, 25.0))[..2], [10.0, 110.0]);
    }

    #[test]
    fn corners_that_do_not_fit_shrink_together() {
        let rect = Rect::new(0.0, 0.0, 100.0, 50.0);
        let round = |radii: [(f64, f64); 4]| rounded_rect(rect, radii.map(Vec2::from));
        let square = |r: f64| (1.0 - PI / 4.0) * r * r;
        let near = |path: BezPath, area: f64| {
            assert!((path.area() - area).abs() < 0.01, "{} {area}", path.area());
            assert_eq!(path.bounding_box(), rect);
        };
        near(round([(0.0, 0.0); 4]), 5000.0);
        near(round([(10.0, 10.0); 4]), 5000.0 - 4.0 * square(10.0));
        // the left side has room for half of what is asked: every corner is halved
        near(
            round([(50.0, 50.0), (20.0, 20.0), (0.0, 0.0), (50.0, 50.0)]),
            5000.0 - 2.0 * square(25.0) - square(10.0),
        );
        near(
            round([(10.0, 0.0), (0.0, 10.0), (10.0, 10.0), (0.0, 0.0)]),
            5000.0 - square(10.0),
        );
        assert!(rounded_rect(Rect::new(5.0, 0.0, 5.0, 9.0), [Vec2::ZERO; 4]).is_empty());
    }
}
