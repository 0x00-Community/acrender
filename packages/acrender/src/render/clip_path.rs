use super::ElementCx;
use crate::values::{self, ComputedStyle};
use acdom::acss::properties::keywords::Position;
use acdom::acss::values::angle::ComputedAngle;
use acdom::acss::values::calc::ComputedLp;
use acdom::acss::values::effects::ClipOf;
use acdom::acss::values::shape::{
    Anchor, ClipPathOf, CommandOf, ComputedBasicShape, ControlOf, EndPointOf, Extent, GeometryBox,
    LineOf, RadiusOf, ShapeOf,
};
use acdom::acss::values::svg::{PathCommand, Segment};
use acdom::acss::values::transform::ComputedPositionPair;
use kurbo::{BezPath, Circle, Ellipse, Point, Rect, Shape, SvgArc, Vec2};

impl ElementCx<'_, '_> {
    /// Compute the rectangle (in scaled pixels, relative to the border box origin) described by
    /// the CSS 2 `clip` property, if it applies. `clip` only applies to absolutely positioned
    /// elements; `auto` components resolve to the corresponding border box edge.
    pub(super) fn css_clip_rect(&self) -> Option<Rect> {
        let style = &*self.style;
        if !matches!(style.position(), Position::Absolute | Position::Fixed) {
            return None;
        }
        let ClipOf::Rect([top, right, bottom, left]) = style.groups.clip() else {
            return None;
        };

        let border_box = self.frame.border_box;
        // acss: `clip`'s lengths are unzoomed px
        let resolve = |component: &Option<f32>, auto: f64| match component {
            None => auto,
            Some(px) => values::zoomed(style, *px) as f64 * self.scale,
        };
        let x0 = resolve(left, 0.0);
        let y0 = resolve(top, 0.0);
        let x1 = resolve(right, border_box.width());
        let y1 = resolve(bottom, border_box.height());

        Some(Rect::new(x0, y0, x1.max(x0), y1.max(y0)))
    }

    /// Compute the clip-path BezPath (if any) for this element.
    /// Returns `None` if clip-path is `none` or unsupported.
    pub(super) fn clip_path_shape(&self) -> Option<BezPath> {
        match self.style.groups.clip_path() {
            ClipPathOf::None => None,
            // URL references (e.g. `clip-path: url(#myClip)`) are not yet supported
            ClipPathOf::Url(_) => None,
            ClipPathOf::Shape(shape, geometry_box) => {
                let reference_box =
                    self.resolve_geometry_box(geometry_box.unwrap_or(GeometryBox::BorderBox));
                match shape {
                    Some(shape) => self.basic_shape_to_path(shape, reference_box),
                    None => Some(Rect::from(reference_box).into_path(0.1)),
                }
            }
        }
    }

    /// Resolve a geometry box to a concrete rectangle (x, y, width, height) in CSS px (zoomed)
    ///
    /// For SVG elements without associated CSS layout box, the used value for content-box and padding-box is fill-box and for border-box and margin-box is stroke-box.
    /// For elements with associated CSS layout box, the used value for fill-box is content-box and for stroke-box and view-box is border-box.
    fn resolve_geometry_box(&self, geometry_box: GeometryBox) -> ReferenceBox {
        let border_box = ReferenceBox {
            x: 0.0,
            y: 0.0,
            width: self.frame.border_box.width() / self.scale,
            height: self.frame.border_box.height() / self.scale,
        };
        match geometry_box {
            GeometryBox::BorderBox | GeometryBox::StrokeBox | GeometryBox::ViewBox => border_box,
            // acss parses `half-border-box` (not valid for clip-path); the border box
            GeometryBox::HalfBorderBox => border_box,
            GeometryBox::PaddingBox => ReferenceBox {
                x: self.frame.border_width.x0 / self.scale,
                y: self.frame.border_width.y0 / self.scale,
                width: self.frame.padding_box.width() / self.scale,
                height: self.frame.padding_box.height() / self.scale,
            },
            GeometryBox::FillBox | GeometryBox::ContentBox => ReferenceBox {
                x: (self.frame.border_width.x0 + self.frame.padding_width.x0) / self.scale,
                y: (self.frame.border_width.y0 + self.frame.padding_width.y0) / self.scale,
                width: self.frame.content_box.width() / self.scale,
                height: self.frame.content_box.height() / self.scale,
            },
            // Margin box is not tracked in CssBox, fall back to border box
            GeometryBox::MarginBox => border_box,
        }
    }

    /// Convert a CSS basic-shape to a kurbo BezPath
    fn basic_shape_to_path(
        &self,
        shape: &ComputedBasicShape,
        reference_box: ReferenceBox,
    ) -> Option<BezPath> {
        let style = &*self.style;
        let w = reference_box.width;
        let h = reference_box.height;
        let ox = reference_box.x;
        let oy = reference_box.y;
        let lp = |lp: &ComputedLp, basis: f64| resolve_lp(style, lp, basis);

        match shape {
            ShapeOf::Circle(radius, position) => {
                let (cx, cy) = resolve_position(style, position.as_ref(), w, h, ox, oy);
                let r = resolve_shape_radius(style, radius.as_ref(), w, h, cx - ox, cy - oy);
                Some(Circle::new(Point::new(cx, cy), r).into_path(0.1))
            }
            ShapeOf::Ellipse(radii, position) => {
                let (cx, cy) = resolve_position(style, position.as_ref(), w, h, ox, oy);
                // one radius (an extent) is both semi-axes
                let (rx, ry) = match radii {
                    Some((rx, ry)) => (Some(rx), Some(ry.as_ref().unwrap_or(rx))),
                    None => (None, None),
                };
                let rx = resolve_shape_radius(style, rx, w, h, cx - ox, cy - oy);
                let ry = resolve_shape_radius(style, ry, h, w, cy - oy, cx - ox);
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
            ShapeOf::Path(_fill, commands) => svg_path_to_bezpath(commands).map(|mut p| {
                p.apply_affine(
                    kurbo::Affine::translate((ox, oy))
                        * kurbo::Affine::scale(style.effective_zoom() as f64),
                );
                p
            }),
            ShapeOf::Shape(_fill, from, commands) => {
                let point = |p: &ComputedPositionPair| {
                    Point::new(
                        values::resolve_position(style, &p.x, w as f32) as f64,
                        values::resolve_position(style, &p.y, h as f32) as f64,
                    )
                };
                shape_to_bezpath(
                    point(from),
                    commands,
                    w,
                    h,
                    &|l, basis| lp(l, basis),
                    &point,
                )
                .map(|mut p| {
                    p.apply_affine(kurbo::Affine::translate((ox, oy)));
                    p
                })
            }
        }
    }
}

/// A resolved reference box in CSS px (zoomed)
#[derive(Clone, Copy)]
struct ReferenceBox {
    x: f64,
    y: f64,
    width: f64,
    height: f64,
}

impl From<ReferenceBox> for kurbo::Rect {
    fn from(reference_box: ReferenceBox) -> Self {
        kurbo::Rect::new(
            reference_box.x,
            reference_box.y,
            reference_box.x + reference_box.width,
            reference_box.y + reference_box.height,
        )
    }
}

/// Resolve a length-percentage against a basis (zoomed px): its lengths zoomed
fn resolve_lp(style: &ComputedStyle, lp: &ComputedLp, basis: f64) -> f64 {
    values::resolve(lp, basis as f32, style.effective_zoom()) as f64
}

/// Resolve a position (or none => center) to absolute coordinates
fn resolve_position(
    style: &ComputedStyle,
    position: Option<&ComputedPositionPair>,
    w: f64,
    h: f64,
    ox: f64,
    oy: f64,
) -> (f64, f64) {
    match position {
        None => (ox + w / 2.0, oy + h / 2.0),
        Some(pos) => (
            ox + values::resolve_position(style, &pos.x, w as f32) as f64,
            oy + values::resolve_position(style, &pos.y, h as f32) as f64,
        ),
    }
}

/// Resolve a shape radius (none => closest-side) keyword or length value
fn resolve_shape_radius(
    style: &ComputedStyle,
    radius: Option<&RadiusOf<ComputedLp>>,
    primary_size: f64,
    secondary_size: f64,
    center_offset_primary: f64,
    center_offset_secondary: f64,
) -> f64 {
    let extent = match radius {
        Some(RadiusOf::Length(lp)) => return resolve_lp(style, lp, primary_size),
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

/// The path segments both `path()` and `shape()` build, with the control point a smooth
/// segment reflects
struct PathBuilder {
    bez: BezPath,
    cur: Point,
    subpath_start: Point,
    // Tracks the last control point for smooth continuation.
    last_control: Option<Point>,
}

impl PathBuilder {
    fn new() -> Self {
        Self {
            bez: BezPath::new(),
            cur: Point::ZERO,
            subpath_start: Point::ZERO,
            last_control: None,
        }
    }

    fn close(&mut self) {
        self.bez.close_path();
        self.cur = self.subpath_start;
        self.last_control = None;
    }

    fn move_to(&mut self, p: Point) {
        self.bez.move_to(p);
        self.cur = p;
        self.subpath_start = p;
        self.last_control = None;
    }

    fn line_to(&mut self, p: Point) {
        self.bez.line_to(p);
        self.cur = p;
        self.last_control = None;
    }

    fn cubic_to(&mut self, c1: Point, c2: Point, p: Point) {
        self.bez.curve_to(c1, c2, p);
        self.last_control = Some(c2);
        self.cur = p;
    }

    fn quad_to(&mut self, c1: Point, p: Point) {
        self.bez.quad_to(c1, p);
        self.last_control = Some(c1);
        self.cur = p;
    }

    /// Reflect the previous control point around the current point. If there is no previous
    /// control point (previous command wasn't a curve), returns the current point itself.
    fn reflected(&self) -> Point {
        match self.last_control {
            Some(ctrl) => Point::new(2.0 * self.cur.x - ctrl.x, 2.0 * self.cur.y - ctrl.y),
            None => self.cur,
        }
    }

    /// An elliptical arc; `sweep` (clockwise) and `x_rotation` (radians) as kurbo's [`SvgArc`]
    /// takes them
    fn arc_to(
        &mut self,
        p: Point,
        radii: Vec2,
        x_rotation: f64,
        large_arc: bool,
        sweep: bool,
    ) -> Option<()> {
        let svg_arc = SvgArc {
            from: self.cur,
            to: p,
            radii,
            x_rotation,
            large_arc,
            sweep,
        };
        let arc = kurbo::Arc::from_svg_arc(&svg_arc)?;
        for el in arc.append_iter(0.1) {
            self.bez.push(el);
        }
        self.last_control = None;
        self.cur = p;
        Some(())
    }
}

/// Convert an SVG `path()` to a kurbo BezPath.
/// The returned path is in the path's own coordinate system (origin at 0,0).
/// The caller is responsible for translating it to the reference box origin.
fn svg_path_to_bezpath(commands: &[PathCommand]) -> Option<BezPath> {
    if commands.is_empty() {
        return None;
    }
    let mut b = PathBuilder::new();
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
            Segment::Smooth { x2, y2, x, y } => b.cubic_to(b.reflected(), at(x2, y2), at(x, y)),
            Segment::Quad { x1, y1, x, y } => b.quad_to(at(x1, y1), at(x, y)),
            Segment::SmoothQuad { x, y } => b.quad_to(b.reflected(), at(x, y)),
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
            )?,
        }
    }
    Some(b.bez)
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
) -> Option<BezPath> {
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
                    Some(c2) => b.cubic_to(b.reflected(), control(c2, by, cur, p), p),
                    None => b.quad_to(b.reflected(), p),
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
                let rotate = rotate.as_ref().map_or(0.0, values::degrees);
                // `cw` is the SVG sweep flag 1 (clockwise in y-down space, kurbo's sweep)
                b.arc_to(p, radii, rotate.to_radians(), *large, *cw)?
            }
        }
    }
    Some(b.bez)
}
