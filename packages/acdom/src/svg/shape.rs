//! The basic shapes and `<path>`: their outlines and how they are filled and stroked

use std::sync::Arc;

use acde_scene::peniko::Fill;
use acss::ComputedStyle;
use acss::properties::keywords::{FillRule, Visibility};
use acss::values::calc::ComputedLp;
use acss::values::length::{ComputedSize, SizeOf};
use acss::values::svg::{ComputedRadius, DashArrayOf, PaintLayer, PaintOrder, PathData, RadiusOf};
use acss::values::transform::ComputedPerspective;
use kurbo::{BezPath, Cap, PathEl, Point, Rect, Shape as _, Stroke, Vec2};
use markup5ever::LocalName;

use super::build::{Builder, Cx, Drawn};
use super::units::{Along, Length, Metrics, numbers};
use super::{Kind, Layer, Paint, Pen, Shape, style, union};
use crate::NodeId;
use crate::css_paths::{ellipse, rounded_rect};
use crate::node::ElementData;

/// How many dashes and gaps the strokes of one tree may have; those past it are solid (Skia's limit is as
/// many for one path)
pub(super) const MAX_DASHES: u32 = 1 << 20;

/// How long a dash or subpath without a length is drawn, in stroke widths
const SPECK: f64 = 1e-3;

/// The outline of a shape
pub(super) struct Outline {
    pub path: BezPath,
    /// where each of the commands it was written with ends (see `css_paths::SvgPath`), when that is
    /// not every element of `path`
    pub ends: Option<Vec<usize>>,
}

impl From<BezPath> for Outline {
    fn from(path: BezPath) -> Self {
        Self { path, ends: None }
    }
}

/// The outline of the shape `element`; `None` when it is not rendered (no geometry). One with a side but
/// no area is not either, but it is there when `flat` ones are asked for
pub(super) fn outline(
    element: &ElementData,
    style: &ComputedStyle,
    metrics: &Metrics<'_>,
    flat: bool,
) -> Option<Outline> {
    let groups = &style.groups;
    let lp = |value: &ComputedLp, along| f64::from(value.resolve(metrics.basis(along) as f32));
    let side = |value: &ComputedSize, along| match value {
        SizeOf::Lp(value) => lp(value, along),
        _ => 0.0,
    };
    let radius = |value: &ComputedRadius, along| match value {
        RadiusOf::Length(value) => Some(lp(value, along)),
        RadiusOf::Auto => None,
    };
    let attr = |name: &str| element.shown(LocalName::from(name));
    let has_sides = |a: f64, b: f64| match flat {
        true => a > 0.0 || b > 0.0,
        false => a > 0.0 && b > 0.0,
    };
    let center = || Point::new(lp(groups.cx(), Along::X), lp(groups.cy(), Along::Y));
    let path = match &*element.name.local {
        "path" => {
            let PathData::Path(commands) = groups.d() else {
                return None;
            };
            let path = crate::css_paths::svg_path(commands)?;
            return Some(Outline {
                path: path.path,
                ends: Some(path.ends),
            });
        }
        "rect" => {
            let (w, h) = (
                side(groups.width(), Along::X),
                side(groups.height(), Along::Y),
            );
            if !has_sides(w, h) {
                return None;
            }
            let (w, h) = (w.max(0.0), h.max(0.0));
            let (x, y) = (lp(groups.x(), Along::X), lp(groups.y(), Along::Y));
            let rx = radius(groups.rx(), Along::X);
            let ry = radius(groups.ry(), Along::Y);
            let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
            // a radius is cut to half of its side by itself, unlike `border-radius`
            let radii = Vec2::new(rx.min(w / 2.0), ry.min(h / 2.0));
            let area = Rect::new(x, y, x + w, y + h);
            match w > 0.0 && h > 0.0 {
                true => rounded_rect(area, [radii; 4]),
                false => area.to_path(0.1),
            }
        }
        "circle" => {
            let r = lp(groups.r(), Along::Other);
            if r <= 0.0 {
                return None;
            }
            ellipse(center(), r, r)
        }
        "ellipse" => {
            let rx = radius(groups.rx(), Along::X);
            let ry = radius(groups.ry(), Along::Y);
            let (rx, ry) = (rx.or(ry)?, ry.or(rx)?);
            if !has_sides(rx, ry) {
                return None;
            }
            match rx > 0.0 && ry > 0.0 {
                true => ellipse(center(), rx, ry),
                false => {
                    let (rx, ry) = (rx.max(0.0), ry.max(0.0));
                    let ends = [(rx, 0.0), (0.0, ry), (-rx, 0.0), (0.0, -ry)];
                    let ends = ends.map(|end| PathEl::LineTo(center() + Vec2::from(end)));
                    let mut path =
                        BezPath::from_vec(vec![PathEl::MoveTo(center() + Vec2::new(rx, 0.0))]);
                    path.extend(ends.into_iter().skip(1));
                    path.close_path();
                    path
                }
            }
        }
        "line" => {
            let at = |name: &str, along| {
                let length = attr(name).and_then(Length::parse);
                length
                    .unwrap_or(Length::px(0.0))
                    .resolve(metrics.basis(along), metrics, style)
            };
            let mut path = BezPath::new();
            path.move_to((at("x1", Along::X), at("y1", Along::Y)));
            path.line_to((at("x2", Along::X), at("y2", Along::Y)));
            path
        }
        tag @ ("polyline" | "polygon") => {
            let points = numbers(attr("points")?);
            let mut points = points
                .as_chunks::<2>()
                .0
                .iter()
                .map(|p| Point::new(p[0], p[1]));
            let mut path = BezPath::new();
            path.move_to(points.next()?);
            points.for_each(|p| path.line_to(p));
            if tag == "polygon" {
                path.close_path();
            }
            path
        }
        _ => return None,
    };
    Some(path.into())
}

pub(super) fn rule(rule: FillRule) -> Fill {
    match rule {
        FillRule::Nonzero => Fill::NonZero,
        FillRule::Evenodd => Fill::EvenOdd,
    }
}

/// The stroke `style` gives; `None` when it has no width. `length` is the outline's and `written`
/// what the author says it is (`pathLength`), which scales the dashes
fn stroke(
    style: &ComputedStyle,
    metrics: &Metrics<'_>,
    written: Option<f64>,
    length: impl Fn() -> f64,
) -> Option<Stroke> {
    let groups = &style.groups;
    let basis = metrics.basis(Along::Other) as f32;
    let width = f64::from(groups.stroke_width().resolve(basis));
    if width <= 0.0 {
        return None;
    }
    let stroke = Stroke::new(width)
        .with_caps(style::cap(*groups.stroke_linecap()))
        .with_join(style::join(*groups.stroke_linejoin()))
        .with_miter_limit(f64::from(groups.stroke_miterlimit().0));
    let DashArrayOf::List(list) = groups.stroke_dasharray() else {
        return Some(stroke);
    };
    let mut dashes: Vec<f64> = list.iter().map(|d| f64::from(d.resolve(basis))).collect();
    let mut offset = f64::from(groups.stroke_dashoffset().resolve(basis));
    if let Some(written) = written {
        let scale = length() / written;
        if !scale.is_finite() {
            return Some(stroke);
        }
        dashes.iter_mut().for_each(|d| *d *= scale);
        offset *= scale;
    }
    if dashes.len() % 2 == 1 {
        dashes.extend_from_within(..);
    }
    if stroke.start_cap != Cap::Butt {
        // a dash without a length is its caps, which kurbo leaves out; one at a corner is past it, not
        // around it with a join
        if dashes.iter().step_by(2).any(|d| *d <= 0.0) {
            offset -= width * SPECK / 2.0;
        }
        for pair in dashes.as_chunks_mut::<2>().0 {
            let least = (width * SPECK).min(pair[1]);
            if pair[0] < least {
                pair[1] -= least - pair[0];
                pair[0] = least;
            }
        }
    }
    let sum: f64 = dashes.iter().sum();
    if !(sum > 0.0 && sum.is_finite()) {
        return Some(stroke);
    }
    // kurbo steps through the pattern to a dash offset: start it within one
    Some(stroke.with_dashes(offset.rem_euclid(sum), dashes))
}

/// The author's `pathLength`, when there is one
pub(super) fn written_length(style: &ComputedStyle) -> Option<f64> {
    match style.groups.path_length() {
        ComputedPerspective::None => None,
        ComputedPerspective::Px(length) => Some(f64::from(*length)),
    }
}

/// `path` with a length for the subpaths that have none, when there are such and `stroke` has caps to
/// show at them (SVG 2 §9.3.5: a square one is along the x axis)
fn with_specks(path: &BezPath, stroke: &Stroke) -> Option<BezPath> {
    if stroke.start_cap == Cap::Butt {
        return None;
    }
    let elements = path.elements();
    let speck = |subpath: &[PathEl]| {
        let PathEl::MoveTo(at) = *subpath.first()? else {
            return None;
        };
        let still = |el: &PathEl| match *el {
            PathEl::MoveTo(p) | PathEl::LineTo(p) => p == at,
            PathEl::QuadTo(a, p) => a == at && p == at,
            PathEl::CurveTo(a, b, p) => a == at && b == at && p == at,
            PathEl::ClosePath => true,
        };
        (subpath.len() > 1 && subpath.iter().all(still)).then_some(at)
    };
    let subpaths = || elements.chunk_by(|_, next| !matches!(next, PathEl::MoveTo(_)));
    if !subpaths().any(|subpath| speck(subpath).is_some()) {
        return None;
    }
    let half = stroke.width * SPECK / 2.0;
    let mut out = BezPath::new();
    for subpath in subpaths() {
        match speck(subpath) {
            Some(at) => {
                out.move_to((at.x - half, at.y));
                out.line_to((at.x + half, at.y));
            }
            None => out.extend(subpath.iter().copied()),
        }
    }
    Some(out)
}

/// How far a stroke can reach past the outline
pub(super) fn reach(stroke: &Stroke) -> f64 {
    let join = match stroke.join {
        kurbo::Join::Miter => stroke.miter_limit.max(1.0),
        _ => 1.0,
    };
    let square = matches!(stroke.start_cap, Cap::Square);
    let cap = if square {
        std::f64::consts::SQRT_2
    } else {
        1.0
    };
    stroke.width / 2.0 * join.max(cap)
}

/// About how many elements the outline of `element` is written with
pub(super) fn written(element: &ElementData, style: &ComputedStyle) -> usize {
    match &*element.name.local {
        "path" => match style.groups.d() {
            PathData::Path(commands) => commands.len(),
            _ => 0,
        },
        "polyline" | "polygon" => {
            (element.shown(LocalName::from("points"))).map_or(0, |points| points.len() / 4)
        }
        _ => 0,
    }
}

impl Builder<'_> {
    /// The outline of the shape `element`, which is paid for before it is made
    pub(super) fn outline(
        &mut self,
        element: &ElementData,
        style: &ComputedStyle,
        metrics: &Metrics<'_>,
    ) -> Option<Outline> {
        let written = written(element, style);
        if !self.may_have(written) {
            return None;
        }
        let outline = outline(element, style, metrics, false)?;
        let more = outline.path.elements().len().saturating_sub(written);
        self.may_have(more).then_some(outline)
    }

    /// The same for what follows the outline of an element elsewhere
    pub(super) fn outline_followed(
        &mut self,
        element: &ElementData,
        style: &ComputedStyle,
        metrics: &Metrics<'_>,
    ) -> Option<BezPath> {
        if !self.pay(written(element, style)) {
            return None;
        }
        Some(outline(element, style, metrics, false)?.path)
    }

    #[inline(never)]
    pub(super) fn shape(
        &mut self,
        node: NodeId,
        element: &ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        let groups = &style.groups;
        let Outline { path, ends } = self.outline(element, style, &cx.metrics)?;
        if !path.is_finite() || path.elements().len() < 2 {
            return None;
        }
        let bounds = path.bounding_box();
        let visible = *groups.visibility() == Visibility::Visible;
        let fill = self.fill_of(style, cx, Some(bounds));
        let stroke_paint = self.stroke_of(style, cx, Some(bounds));
        let written = written_length(style);
        let pen = self.pen(style, cx, written, || path.perimeter(0.1));
        let pen = pen.map(|pen| Pen {
            path: with_specks(&path, &pen.stroke),
            ..pen
        });
        let markers = self.markers(node, element, style, cx, &path, ends.as_deref());
        let mut ink = (fill.is_some() && visible).then_some(bounds);
        if let (Some(pen), true) = (&pen, stroke_paint.is_some() && visible) {
            let reach = reach(&pen.stroke);
            ink = union(
                ink,
                Some(match pen.space {
                    Some(space) => {
                        let drawn = space.transform_rect_bbox(bounds).inflate(reach, reach);
                        space.inverse().transform_rect_bbox(drawn)
                    }
                    None => bounds.inflate(reach, reach),
                }),
            );
        }
        for set in &markers {
            for place in &set.places {
                let placed = *place * set.marker.transform;
                ink = union(ink, set.marker.ink.map(|r| placed.transform_rect_bbox(r)));
            }
        }
        Some(Drawn {
            kind: Kind::Shape(Box::new(Shape {
                path,
                rule: rule(*groups.fill_rule()),
                fill,
                stroke: stroke_paint.filter(|_| pen.is_some()),
                pen,
                order: order(groups.paint_order()),
                markers,
                visible,
                pointer_events: crate::node::pointer_events(style),
            })),
            bounds: Some(bounds),
            ink,
        })
    }

    /// How an outline is stroked, which has `length` and is `written` to have another; none when it is
    /// not
    pub(super) fn pen(
        &mut self,
        style: &ComputedStyle,
        cx: &Cx<'_>,
        written: Option<f64>,
        length: impl Fn() -> f64,
    ) -> Option<Pen> {
        let mut stroke = stroke(style, &cx.metrics, written, &length)?;
        let space = self.non_scaling(style, cx);
        let mut dashes = 0;
        if !stroke.dash_pattern.is_empty() {
            let [a, b, c, d, ..] = space.unwrap_or_default().as_coeffs();
            let length = length() * a.hypot(b).max(c.hypot(d));
            let period: f64 = stroke.dash_pattern.iter().sum();
            let count = (length / period * stroke.dash_pattern.len() as f64).ceil();
            if count <= f64::from(self.dashes) {
                dashes = count as u32;
                self.dashes -= dashes;
            } else {
                stroke.dash_pattern.clear();
            }
        }
        Some(Pen {
            stroke,
            space,
            path: None,
            dashes,
        })
    }

    pub(super) fn fill_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Paint> {
        let groups = &style.groups;
        self.paint(groups.fill(), groups.fill_opacity().0, style, cx, bounds)
    }

    pub(super) fn stroke_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Paint> {
        let groups = &style.groups;
        self.paint(
            groups.stroke(),
            groups.stroke_opacity().0,
            style,
            cx,
            bounds,
        )
    }
}

pub(super) fn order(order: &PaintOrder) -> [Layer; 3] {
    let layer = |layer: PaintLayer| match layer {
        PaintLayer::Fill => Layer::Fill,
        PaintLayer::Stroke => Layer::Stroke,
        PaintLayer::Markers => Layer::Markers,
    };
    match *order {
        PaintOrder::Normal => [Layer::Fill, Layer::Stroke, Layer::Markers],
        PaintOrder::Order(a, b, c) => [layer(a), layer(b), layer(c)],
    }
}
