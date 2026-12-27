//! Fills and strokes: colours, gradients, patterns, and the paints of a context element

use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;

use acde_scene::peniko::color::{ColorSpaceTag, DynamicColor, HueDirection};
use acde_scene::peniko::{Color, ColorStop, Extend, Gradient, InterpolationAlphaSpace};
use acss::ComputedStyle;
use acss::properties::keywords::ColorInterpolation;
use acss::values::color::ComputedColor;
use acss::values::svg::{ComputedPaint, Fallback, PaintOf};
use kurbo::{Affine, Point, Rect};
use markup5ever::LocalName;

use super::build::{Builder, ContextPaint, Cx, Named, Place, invertible};
use super::units::{Along, Length, number};
use super::{AspectRatio, Paint, Pattern, style, view_box};
use crate::NodeId;
use crate::acss_to_kurbo::transform_about;
use crate::node::ElementData;
use crate::ramp::Mixing;

/// The elements a paint server's `href`s lead through, itself first: an attribute (or the stops, the
/// content) it does not have is the next one's
pub(super) type Chain<'d> = Rc<[(NodeId, &'d ElementData, Arc<ComputedStyle>)]>;

/// How many elements a chain may have: each is looked at for every attribute the others have not
const MAX_CHAIN: usize = 512;

/// A gradient as it is for whatever it paints
#[derive(Clone)]
pub(super) struct Ramp {
    /// in the user space, not in fractions of a box
    user_space: bool,
    colors: Colors,
    transform: Affine,
}

#[derive(Clone)]
enum Colors {
    /// all over
    One(Color),
    Many(Arc<Gradient>),
}

/// What a [`Ramp`] depends on: the element, the opacity, and the viewport percentages are of
pub(super) type RampOf = (Place, u32, [u64; 2]);

impl<'d> Builder<'d> {
    /// `paint` at `opacity` on something with the bounding box `bounds`; `None` paints nothing
    pub(super) fn paint(
        &mut self,
        paint: &ComputedPaint,
        opacity: f32,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Paint> {
        let opacity = opacity.clamp(0.0, 1.0);
        match paint {
            PaintOf::None => None,
            PaintOf::Color(color) => Some(Paint::Solid(style::color(style, color, opacity))),
            PaintOf::ContextFill => self.context_paint(style, cx, opacity, |context| &context.fill),
            PaintOf::ContextStroke => {
                self.context_paint(style, cx, opacity, |context| &context.stroke)
            }
            PaintOf::Url(url, fallback) => {
                let target = self.target(&url.href);
                let server = target.and_then(|target| {
                    self.within(target.doc, |this| {
                        this.server(target.node, opacity, cx, bounds)
                    })
                });
                match (server, fallback) {
                    (Some(server), _) => server,
                    (None, Some(Fallback::Color(color))) => {
                        Some(Paint::Solid(style::color(style, color, opacity)))
                    }
                    (None, _) => None,
                }
            }
        }
    }

    fn context_paint(
        &mut self,
        style: &ComputedStyle,
        cx: &Cx<'_>,
        opacity: f32,
        which: impl Fn(&ContextPaint) -> &Named,
    ) -> Option<Paint> {
        self.used_context = true;
        let context = cx.context?;
        let mut paint = match which(context) {
            Named::Paint(paint) => paint.clone()?,
            Named::CurrentColor(own) => {
                let color = style::color(style, &ComputedColor::CurrentColor, own * opacity);
                return Some(Paint::Solid(color));
            }
        };
        if !matches!(paint, Paint::Solid(_)) {
            self.used_ctm = true;
        }
        let here = cx.ctm.inverse() * context.ctm;
        paint.moved(here);
        paint.fade(opacity);
        Some(paint)
    }

    /// What `context-fill` and `context-stroke` are in the content of a `<use>`, or the markers on a
    /// shape, styled `style`
    pub(super) fn context_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> ContextPaint {
        let groups = &style.groups;
        let current = |paint: &ComputedPaint, opacity: f32| match paint {
            PaintOf::Color(ComputedColor::CurrentColor) => {
                Some(Named::CurrentColor(opacity.clamp(0.0, 1.0)))
            }
            _ => None,
        };
        let fill = current(groups.fill(), groups.fill_opacity().0);
        let stroke = current(groups.stroke(), groups.stroke_opacity().0);
        ContextPaint {
            fill: fill.unwrap_or_else(|| Named::Paint(self.fill_of(style, cx, bounds))),
            stroke: stroke.unwrap_or_else(|| Named::Paint(self.stroke_of(style, cx, bounds))),
            ctm: cx.ctm,
        }
    }

    /// Whether the paints of `style` may depend on the bounding box of what they are on
    pub(super) fn context_needs_bounds(&self, style: &ComputedStyle) -> bool {
        let server = |paint: &ComputedPaint| matches!(paint, PaintOf::Url(..));
        server(style.groups.fill()) || server(style.groups.stroke())
    }

    /// The paint a gradient or pattern makes; `Some(None)` when it is there but paints nothing,
    /// `None` when there is none to use (then the fallback is)
    #[allow(clippy::option_option)]
    fn server(
        &mut self,
        node: NodeId,
        opacity: f32,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Option<Paint>> {
        let cx = &self.cx_of_definition(node, cx);
        match &*self.svg_element(node)?.name.local {
            "linearGradient" | "radialGradient" => self.gradient(node, opacity, cx, bounds),
            "pattern" => self.pattern(node, opacity, cx, bounds),
            _ => None,
        }
    }

    fn chain(&mut self, node: NodeId, tags: &[&str]) -> Chain<'d> {
        let place = (self.doc.id(), node);
        if let Some(chain) = self.chains.get(&place) {
            return chain.clone();
        }
        let mut chain = Vec::new();
        let mut known = HashSet::new();
        let mut next = Some(node);
        while let Some(node) = next {
            let Some(element) = self
                .svg_element(node)
                .filter(|e| tags.contains(&&*e.name.local))
            else {
                break;
            };
            if chain.len() == MAX_CHAIN || !known.insert(node) {
                break;
            }
            let Some(style) = self.own_style(node) else {
                break;
            };
            chain.push((node, element, style));
            next = super::href(element).and_then(|href| self.target_here(href));
        }
        let chain: Chain<'d> = chain.into();
        self.chains.insert(place, chain.clone());
        chain
    }

    /// The transform of a paint server: `gradientTransform` and `patternTransform` are the
    /// `transform` property's presentation attributes (SVG 2 §8.5). An origin's percentages are of
    /// the viewport, whatever the server's units are
    fn server_transform(chain: &Chain<'_>, cx: &Cx<'_>) -> Affine {
        let (w, h) = cx.metrics.viewport;
        let view = Rect::new(0.0, 0.0, w, h);
        let mut given = chain.iter();
        given
            .find_map(|(_, _, style)| transform_about(style, view))
            .unwrap_or_default()
    }

    #[allow(clippy::option_option)]
    fn gradient(
        &mut self,
        node: NodeId,
        opacity: f32,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Option<Paint>> {
        let (w, h) = cx.metrics.viewport;
        let key = (
            (self.doc.id(), node),
            opacity.to_bits(),
            [w.to_bits(), h.to_bits()],
        );
        let ramp = match self.ramps.get(&key) {
            Some(ramp) => ramp.clone(),
            None => {
                let ramp = self.ramp(node, opacity, cx);
                self.ramps.insert(key, ramp.clone());
                ramp
            }
        };
        let Some(ramp) = ramp else {
            return Some(None);
        };
        let units = match ramp.user_space {
            true => Affine::IDENTITY,
            false => bounds.and_then(box_units)?,
        };
        let gradient = match ramp.colors {
            Colors::One(color) => return Some(Some(Paint::Solid(color))),
            Colors::Many(gradient) => gradient,
        };
        let transform = units * ramp.transform;
        invertible(transform).then_some(Some(Paint::Gradient(gradient, transform)))
    }

    /// The gradient `node` at `opacity`; none when it paints nothing
    fn ramp(&mut self, node: NodeId, opacity: f32, cx: &Cx<'_>) -> Option<Ramp> {
        let chain = self.chain(node, &["linearGradient", "radialGradient"]);
        let (_, element, style) = chain.first()?;
        let attr = |name: &str| {
            let name = LocalName::from(name);
            chain.iter().find_map(|(_, e, _)| e.shown(name.clone()))
        };
        let stops = chain.iter().find_map(|(node, _, _)| {
            let stops = self.stops(*node, opacity);
            (!stops.is_empty()).then_some(stops)
        });
        let mut stops = stops?;
        // one for every opacity and viewport there is: as many stops as copies may have parts
        if !self.pay(stops.len()) {
            return None;
        }
        // where it starts and ends is only in gradients of its kind
        let kind = &element.name.local;
        let place = |name: &str| {
            let name = LocalName::from(name);
            let mut alike = chain.iter().filter(|(_, e, _)| e.name.local == *kind);
            alike.find_map(|(_, e, _)| e.shown(name.clone()))
        };
        let user_space = attr("gradientUnits") == Some("userSpaceOnUse");
        let transform = Self::server_transform(&chain, cx);
        let ramp = |colors| {
            Some(Ramp {
                user_space,
                colors,
                transform,
            })
        };
        let metrics = &cx.metrics;
        let at = |name: &str, along, default: Length| {
            let length = place(name).and_then(Length::parse).unwrap_or(default);
            match user_space {
                true => length.resolve(metrics.basis(along), metrics, style),
                false => length.fraction(metrics, style),
            }
        };
        let last = |stops: &[ColorStop]| {
            let color = stops.last().map(|s| s.color.to_alpha_color())?;
            ramp(Colors::One(color))
        };
        if stops.len() == 1 {
            return last(&stops);
        }
        let extend = match attr("spreadMethod") {
            Some("reflect") => Extend::Reflect,
            Some("repeat") => Extend::Repeat,
            _ => Extend::Pad,
        };
        let gradient = match &**kind {
            "linearGradient" => {
                let start = Point::new(
                    at("x1", Along::X, Length::percent(0.0)),
                    at("y1", Along::Y, Length::percent(0.0)),
                );
                let end = Point::new(
                    at("x2", Along::X, Length::percent(100.0)),
                    at("y2", Along::Y, Length::percent(0.0)),
                );
                if start == end {
                    return last(&stops);
                }
                let (before, after) = match extend {
                    Extend::Pad => step_ends(&mut stops, true),
                    _ => (0.0, 0.0),
                };
                let along = end - start;
                Gradient::new_linear(start - along * before, end + along * after)
            }
            _ => {
                let half = Length::percent(50.0);
                let center = Point::new(at("cx", Along::X, half), at("cy", Along::Y, half));
                let r = at("r", Along::Other, half);
                if r <= 0.0 {
                    return last(&stops);
                }
                let of = |name: &str, along, center: f64| match place(name) {
                    Some(_) => at(name, along, half),
                    None => center,
                };
                let focus = Point::new(of("fx", Along::X, center.x), of("fy", Along::Y, center.y));
                let fr = at("fr", Along::Other, Length::percent(0.0)).max(0.0);
                if focus == center && fr == r {
                    // no way between the circles: the first colour inside, the last outside
                    let (first, last) = (stops[0], stops[stops.len() - 1]);
                    let at = |offset, stop: ColorStop| ColorStop { offset, ..stop };
                    stops = vec![at(0.0, first), at(1.0, first), at(1.0, last)];
                    let (_, after) = step_ends(&mut stops, false);
                    Gradient::new_radial(center, (fr * (1.0 + after)) as f32)
                } else {
                    let (_, after) = match extend {
                        Extend::Pad => step_ends(&mut stops, false),
                        _ => (0.0, 0.0),
                    };
                    let (center, r) = (center + (center - focus) * after, r + (r - fr) * after);
                    Gradient::new_two_point_radial(focus, fr as f32, center, r as f32)
                }
            }
        };
        let mixing = Mixing {
            space: match style.groups.color_interpolation() {
                ColorInterpolation::Linearrgb => ColorSpaceTag::LinearSrgb,
                _ => ColorSpaceTag::Srgb,
            },
            hue: HueDirection::Shorter,
            alpha: InterpolationAlphaSpace::Unpremultiplied,
        };
        let gradient = gradient
            .with_stops(mixing.in_srgb(stops).as_slice())
            .with_extend(extend)
            .with_interpolation_alpha_space(mixing.alpha);
        ramp(Colors::Many(Arc::new(gradient)))
    }

    /// The `<stop>`s of a gradient: offsets within 0 to 1 that never go back
    fn stops(&self, gradient: NodeId, opacity: f32) -> Vec<ColorStop> {
        let mut out: Vec<ColorStop> = Vec::new();
        for &child in &self.doc.nodes[gradient].children {
            let Some(element) = self.svg_element(child).filter(|e| &*e.name.local == "stop") else {
                continue;
            };
            let Some(style) = self.own_style(child) else {
                continue;
            };
            let offset = element.shown(LocalName::from("offset")).and_then(|text| {
                match text.trim_end().strip_suffix('%') {
                    Some(percent) => Some(number(percent)? / 100.0),
                    None => number(text),
                }
            });
            let before = out.last().map_or(0.0, |stop| stop.offset);
            let groups = &style.groups;
            let alpha = groups.stop_opacity().0.clamp(0.0, 1.0) * opacity;
            let color: Color = style::color(&style, groups.stop_color(), alpha);
            out.push(ColorStop {
                offset: (offset.unwrap_or(0.0) as f32).clamp(0.0, 1.0).max(before),
                color: DynamicColor::from_alpha_color(color),
            });
        }
        out
    }

    #[allow(clippy::option_option)]
    fn pattern(
        &mut self,
        node: NodeId,
        opacity: f32,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Option<Paint>> {
        let chain = self.chain(node, &["pattern"]);
        let (_, _, style) = chain.first()?;
        let attr = |name: &str| {
            let name = LocalName::from(name);
            chain.iter().find_map(|(_, e, _)| e.shown(name.clone()))
        };
        let has_content = |node: NodeId| {
            let children = &self.doc.nodes[node].children;
            children.iter().any(|&c| self.svg_element(c).is_some())
        };
        let Some((source, _, source_style)) = chain.iter().find(|(node, ..)| has_content(*node))
        else {
            return Some(None);
        };
        let metrics = &cx.metrics;
        let user_space = attr("patternUnits") == Some("userSpaceOnUse");
        let side = |name: &str, along| {
            let length = attr(name)
                .and_then(Length::parse)
                .unwrap_or(Length::px(0.0));
            match user_space {
                true => length.resolve(metrics.basis(along), metrics, style),
                false => length.fraction(metrics, style),
            }
        };
        let (x, y) = (side("x", Along::X), side("y", Along::Y));
        let (w, h) = (side("width", Along::X), side("height", Along::Y));
        let tile = Rect::new(x, y, x + w, y + h);
        let tile = match user_space {
            true => tile,
            false => bounds.and_then(box_units)?.transform_rect_bbox(tile),
        };
        if !(tile.width() > 0.0 && tile.height() > 0.0) {
            return Some(None);
        }
        let Ok(view_box) = view_box(attr("viewBox")) else {
            return Some(None);
        };
        let (content, viewport) = match view_box {
            Some(view_box) => {
                let aspect = AspectRatio::parse(attr("preserveAspectRatio"));
                let size = Rect::from_origin_size((0.0, 0.0), tile.size());
                (
                    aspect.fit(view_box, size),
                    (view_box.width(), view_box.height()),
                )
            }
            None if attr("patternContentUnits") == Some("objectBoundingBox") => {
                let bounds = bounds.filter(|b| b.width() > 0.0 && b.height() > 0.0)?;
                (
                    Affine::scale_non_uniform(bounds.width(), bounds.height()),
                    metrics.viewport,
                )
            }
            None => (Affine::IDENTITY, metrics.viewport),
        };
        let transform = Self::server_transform(&chain, cx);
        if !invertible(transform) {
            return None;
        }
        let inner = Cx {
            metrics: super::units::Metrics {
                viewport,
                ..*metrics
            },
            ctm: cx.ctm * transform * Affine::translate(tile.origin().to_vec2()) * content,
            owner: None,
            copy: None,
            context: None,
            lines: None,
        };
        let Some(items) = self.shared_content(*source, source_style, &inner) else {
            return Some(None);
        };
        if items.is_empty() {
            return Some(None);
        }
        let pattern = Pattern {
            transform,
            tile,
            content,
            items,
        };
        Some(Some(Paint::Pattern(Arc::new(pattern), opacity)))
    }
}

/// Makes room for a step at an end of a padded gradient (two stops there): what is past the end has the
/// outer stop's colour, but a gradient drawn from a table of colours has only one there. How much
/// longer the gradient is at its start (when that may be) and end, in its length
fn step_ends(stops: &mut [ColorStop], at_start: bool) -> (f64, f64) {
    const ROOM: f32 = 1.0 / 64.0;
    let step = |a: Option<&ColorStop>, b: Option<&ColorStop>, end: f32| match (a, b) {
        (Some(a), Some(b)) if a.offset == end && b.offset == end => ROOM,
        _ => 0.0,
    };
    let before = match at_start {
        true => step(stops.first(), stops.get(1), 0.0),
        false => 0.0,
    };
    let after = step(stops.iter().rev().nth(1), stops.last(), 1.0);
    if before + after > 0.0 {
        let length = 1.0 + before + after;
        for stop in stops {
            stop.offset = (stop.offset + before) / length;
        }
    }
    (f64::from(before), f64::from(after))
}

/// From fractions of the box to where they are; `None` when it has no area
pub(super) fn box_units(bounds: Rect) -> Option<Affine> {
    (bounds.width() > 0.0 && bounds.height() > 0.0).then(|| {
        Affine::new([
            bounds.width(),
            0.0,
            0.0,
            bounds.height(),
            bounds.x0,
            bounds.y0,
        ])
    })
}

impl Paint {
    /// The same paint in a coordinate system `to` maps its own to
    fn moved(&mut self, to: Affine) {
        match self {
            Paint::Solid(_) => {}
            Paint::Gradient(_, transform) => *transform = to * *transform,
            Paint::Pattern(pattern, _) => {
                *pattern = Arc::new(Pattern {
                    transform: to * pattern.transform,
                    tile: pattern.tile,
                    content: pattern.content,
                    items: pattern.items.clone(),
                });
            }
        }
    }

    fn fade(&mut self, by: f32) {
        if by >= 1.0 {
            return;
        }
        match self {
            Paint::Solid(color) => *color = color.multiply_alpha(by),
            Paint::Gradient(gradient, _) => {
                *gradient = Arc::new((**gradient).clone().multiply_alpha(by));
            }
            Paint::Pattern(_, opacity) => *opacity *= by,
        }
    }
}
