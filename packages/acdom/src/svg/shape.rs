//! The basic shapes and `<path>`: their outlines and how they are filled and stroked

use std::sync::Arc;

use acde_scene::peniko::Fill;
use acss::ComputedStyle;
use acss::properties::keywords::{FillRule, Visibility};
use acss::values::calc::ComputedLp;
use acss::values::length::{ComputedSize, SizeOf};
use acss::values::svg::{ComputedRadius, DashArrayOf, PaintLayer, PaintOrder, PathData, RadiusOf};
use acss::values::transform::ComputedPerspective;
use kurbo::{BezPath, Cap, PathEl, Point, Rect, Shape as _, Stroke};
use markup5ever::LocalName;

use super::build::{Builder, Cx, Drawn};
use super::units::{Along, Length, Metrics, numbers};
use super::{Kind, Layer, Paint, Pen, Shape, style, union};
use crate::NodeId;
use crate::node::ElementData;

/// How far a cubic's control points are along a quarter of an ellipse
const QUARTER: f64 = 0.552_284_749_830_793_6;

/// How many dashes one shape may be cut into; past it the stroke is solid (as Skia's limit)
const MAX_DASHES: f64 = 1e6;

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

/// The outline of the shape `element`; `None` when it is not rendered (no geometry)
pub(super) fn outline(
    element: &ElementData,
    style: &ComputedStyle,
    metrics: &Metrics<'_>,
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
    let attr = |name: &str| element.attr(LocalName::from(name));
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
            if !(w > 0.0 && h > 0.0) {
                return None;
            }
            let (x, y) = (lp(groups.x(), Along::X), lp(groups.y(), Along::Y));
            let rx = radius(groups.rx(), Along::X);
            let ry = radius(groups.ry(), Along::Y);
            let (rx, ry) = (rx.or(ry).unwrap_or(0.0), ry.or(rx).unwrap_or(0.0));
            rect(
                Rect::new(x, y, x + w, y + h),
                rx.min(w / 2.0),
                ry.min(h / 2.0),
            )
        }
        "circle" => {
            let r = lp(groups.r(), Along::Other);
            if r <= 0.0 {
                return None;
            }
            ellipse(lp(groups.cx(), Along::X), lp(groups.cy(), Along::Y), r, r)
        }
        "ellipse" => {
            let rx = radius(groups.rx(), Along::X);
            let ry = radius(groups.ry(), Along::Y);
            let (rx, ry) = (rx.or(ry)?, ry.or(rx)?);
            if !(rx > 0.0 && ry > 0.0) {
                return None;
            }
            ellipse(lp(groups.cx(), Along::X), lp(groups.cy(), Along::Y), rx, ry)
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

/// Clockwise from the end of the top left corner, as SVG 2 §10.2 draws it (dashes start there)
fn rect(r: Rect, rx: f64, ry: f64) -> BezPath {
    let Rect { x0, y0, x1, y1 } = r;
    let mut path = BezPath::new();
    if !(rx > 0.0 && ry > 0.0) {
        path.move_to((x0, y0));
        path.line_to((x1, y0));
        path.line_to((x1, y1));
        path.line_to((x0, y1));
        path.close_path();
        return path;
    }
    let (cx, cy) = (rx * (1.0 - QUARTER), ry * (1.0 - QUARTER));
    path.move_to((x0 + rx, y0));
    path.line_to((x1 - rx, y0));
    path.curve_to((x1 - cx, y0), (x1, y0 + cy), (x1, y0 + ry));
    path.line_to((x1, y1 - ry));
    path.curve_to((x1, y1 - cy), (x1 - cx, y1), (x1 - rx, y1));
    path.line_to((x0 + rx, y1));
    path.curve_to((x0 + cx, y1), (x0, y1 - cy), (x0, y1 - ry));
    path.line_to((x0, y0 + ry));
    path.curve_to((x0, y0 + cy), (x0 + cx, y0), (x0 + rx, y0));
    path.close_path();
    path
}

/// Clockwise from three o'clock (SVG 2 §10.3)
fn ellipse(cx: f64, cy: f64, rx: f64, ry: f64) -> BezPath {
    let mut path = BezPath::new();
    path.move_to((cx + rx, cy));
    let around = kurbo::Arc::new((cx, cy), (rx, ry), 0.0, std::f64::consts::TAU, 0.0);
    path.extend(around.append_iter(0.01));
    path.close_path();
    path
}

pub(super) fn rule(rule: FillRule) -> Fill {
    match rule {
        FillRule::Nonzero => Fill::NonZero,
        FillRule::Evenodd => Fill::EvenOdd,
    }
}

/// The stroke `style` gives; `None` when it has no width. `length` is the outline's and `written`
/// what the author says it is (`pathLength`), which scales the dashes
pub(super) fn stroke(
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
    let count = length() / sum * dashes.len() as f64;
    if !(sum > 0.0 && sum.is_finite() && count < MAX_DASHES) {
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

impl Builder<'_> {
    #[inline(never)]
    pub(super) fn shape(
        &mut self,
        node: NodeId,
        element: &ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        let groups = &style.groups;
        let Outline { path, ends } = outline(element, style, &cx.metrics)?;
        if !path.is_finite() || path.elements().len() < 2 {
            return None;
        }
        let bounds = path.bounding_box();
        let visible = *groups.visibility() == Visibility::Visible;
        let fill = self.fill_of(style, cx, Some(bounds));
        let stroke_paint = self.stroke_of(style, cx, Some(bounds));
        let written = written_length(style);
        let pen = stroke(style, &cx.metrics, written, || path.perimeter(0.1)).map(|stroke| Pen {
            path: with_specks(&path, &stroke),
            stroke,
            space: self.non_scaling(style, cx),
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
                pointer_events: *groups.pointer_events(),
            })),
            bounds: Some(bounds),
            ink,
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
