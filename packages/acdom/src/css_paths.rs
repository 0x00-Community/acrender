//! acrender: paths out of acss computed values: SVG path data (`d`, `path()`) and the CSS basic
//! shapes (`clip-path`), for the painter and the SVG tree.

use acss::ComputedStyle;
use acss::values::angle::ComputedAngle;
use acss::values::calc::ComputedLp;
use acss::values::shape::{
    Anchor, CommandOf, ComputedBasicShape, ControlOf, EndPointOf, Extent, FillRule, LineOf,
    RadiusOf, ShapeOf,
};
use acss::values::svg::{PathCommand, Segment};
use acss::values::transform::ComputedPositionPair;
use kurbo::{Affine, BezPath, Circle, Ellipse, Point, Rect, Shape, SvgArc, Vec2};
use std::f64::consts::FRAC_PI_4;

/// Adds `arc`, from the point the path is at, a curve for each eighth of a turn: these are within
/// 1 / 200 000 of the radius (an icon is drawn at any size), and an arc in parts is the whole one
pub(crate) fn add_arc(path: &mut BezPath, arc: &kurbo::Arc) {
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

/// Whether `shape` fills by the even-odd rule (else nonzero)
pub fn is_even_odd(shape: &ComputedBasicShape) -> bool {
    matches!(
        shape,
        ShapeOf::Polygon(FillRule::Evenodd, ..)
            | ShapeOf::Path(FillRule::Evenodd, _)
            | ShapeOf::Shape(FillRule::Evenodd, ..)
    )
}

/// The path of a CSS basic shape in the reference box `reference`, the shape's lengths times `zoom`
pub fn basic_shape(
    style: &ComputedStyle,
    shape: &ComputedBasicShape,
    reference: Rect,
    zoom: f64,
) -> Option<BezPath> {
    let (w, h) = (reference.width(), reference.height());
    let (ox, oy) = (reference.x0, reference.y0);
    let lp = |lp: &ComputedLp, basis: f64| lp_px(lp, basis, zoom);
    let center = |position: Option<&ComputedPositionPair>| match position {
        None => (ox + w / 2.0, oy + h / 2.0),
        Some(at) => (
            ox + position_px(style, &at.x, w, zoom),
            oy + position_px(style, &at.y, h, zoom),
        ),
    };

    match shape {
        ShapeOf::Circle(radius, position) => {
            let (cx, cy) = center(position.as_ref());
            let r = shape_radius(zoom, radius.as_ref(), w, h, cx - ox, cy - oy);
            Some(Circle::new(Point::new(cx, cy), r).into_path(0.1))
        }
        ShapeOf::Ellipse(radii, position) => {
            let (cx, cy) = center(position.as_ref());
            // one radius (an extent) is both semi-axes
            let (rx, ry) = match radii {
                Some((rx, ry)) => (Some(rx), Some(ry.as_ref().unwrap_or(rx))),
                None => (None, None),
            };
            let rx = shape_radius(zoom, rx, w, h, cx - ox, cy - oy);
            let ry = shape_radius(zoom, ry, h, w, cy - oy, cx - ox);
            Some(Ellipse::new(Point::new(cx, cy), (rx, ry), 0.0).into_path(0.1))
        }
        ShapeOf::Polygon(_fill, _round, points) => {
            if points.is_empty() {
                return None;
            }
            let mut path = BezPath::new();
            for (i, (x, y)) in points.iter().enumerate() {
                let point = Point::new(ox + lp(x, w), oy + lp(y, h));
                if i == 0 {
                    path.move_to(point);
                } else {
                    path.line_to(point);
                }
            }
            path.close_path();
            Some(path)
        }
        // acss computes `xywh()` and `rect()` as `inset()` (top, right, bottom, left)
        ShapeOf::Inset([top, right, bottom, left], _round) => {
            let x0 = ox + lp(left, w);
            let y0 = oy + lp(top, h);
            let x1 = ox + w - lp(right, w);
            let y1 = oy + h - lp(bottom, h);

            if x1 <= x0 || y1 <= y0 {
                return None;
            }

            // TODO: Support border-radius on inset()
            Some(Rect::new(x0, y0, x1, y1).into_path(0.1))
        }
        ShapeOf::Xywh([x, y, width, height], _round) => {
            let x0 = ox + lp(x, w);
            let y0 = oy + lp(y, h);
            let x1 = x0 + lp(width, w);
            let y1 = y0 + lp(height, h);
            if x1 <= x0 || y1 <= y0 {
                return None;
            }
            Some(Rect::new(x0, y0, x1, y1).into_path(0.1))
        }
        ShapeOf::Rect(sides, _round) => {
            let side = |side: &Option<ComputedLp>, basis: f64, auto: f64| {
                side.as_ref().map_or(auto, |l| lp(l, basis))
            };
            let x0 = ox + side(&sides[3], w, 0.0);
            let y0 = oy + side(&sides[0], h, 0.0);
            let x1 = ox + side(&sides[1], w, w);
            let y1 = oy + side(&sides[2], h, h);
            if x1 <= x0 || y1 <= y0 {
                return None;
            }
            Some(Rect::new(x0, y0, x1, y1).into_path(0.1))
        }
        // path() numbers are px: zoomed (as Chrome 158 clips with them)
        ShapeOf::Path(_fill, commands) => svg_path(commands).map(|p| p.path).map(|mut p| {
            p.apply_affine(Affine::translate((ox, oy)) * Affine::scale(zoom));
            p
        }),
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
            Some(p)
        }
    }
}

/// Resolve a shape radius (none => closest-side) keyword or length value
fn shape_radius(
    zoom: f64,
    radius: Option<&RadiusOf<ComputedLp>>,
    primary_size: f64,
    secondary_size: f64,
    center_offset_primary: f64,
    center_offset_secondary: f64,
) -> f64 {
    let extent = match radius {
        Some(RadiusOf::Length(lp)) => return lp_px(lp, primary_size, zoom),
        Some(RadiusOf::Extent(extent)) => *extent,
        None => Extent::ClosestSide,
    };
    match extent {
        Extent::ClosestSide => center_offset_primary
            .min(primary_size - center_offset_primary)
            .min(center_offset_secondary)
            .min(secondary_size - center_offset_secondary)
            .max(0.0),
        Extent::FarthestSide => center_offset_primary
            .max(primary_size - center_offset_primary)
            .max(center_offset_secondary)
            .max(secondary_size - center_offset_secondary),
        Extent::FarthestCorner => {
            let dp = center_offset_primary.max(primary_size - center_offset_primary);
            let ds = center_offset_secondary.max(secondary_size - center_offset_secondary);
            dp.hypot(ds)
        }
        Extent::ClosestCorner => {
            let dp = center_offset_primary
                .min(primary_size - center_offset_primary)
                .max(0.0);
            let ds = center_offset_secondary
                .min(secondary_size - center_offset_secondary)
                .max(0.0);
            dp.hypot(ds)
        }
    }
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
        let Some(arc) = kurbo::Arc::from_svg_arc(&svg_arc) else {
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
                // one radius is both, resolved against each axis
                let radii = Vec2::new(lp(rx, w), lp(ry.as_ref().unwrap_or(rx), h));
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
    use kurbo::{Arc, ParamCurve as _};
    use std::f64::consts::PI;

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
}
