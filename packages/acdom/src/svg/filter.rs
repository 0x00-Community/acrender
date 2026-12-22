//! `filter`: the CSS functions, and the `<filter>`s that are a chain of effects the compositor has

use std::sync::Arc;

use acde_scene::{ColorMatrix, DropShadow, FilterEffect, GaussianBlur};
use acss::ComputedStyle;
use acss::values::effects::{AmountKind, ComputedFilterFunction};
use kurbo::Rect;
use markup5ever::LocalName;

use super::build::{Builder, Cx, svg_element};
use super::paint::box_units;
use super::style;
use super::units::{Along, Length, number, numbers};
use crate::NodeId;
use crate::node::ElementData;

#[derive(Debug)]
pub struct Filter {
    /// in the element's user space; `None` when the result is transparent
    pub effects: Option<Arc<acde_scene::Filter>>,
    /// the result is cut to it: a `<filter>`'s region, or as far as the effects reach
    pub region: Rect,
}

/// The primitives of a `<filter>`, as far as they are one chain from the element's picture
struct Chained<'d> {
    /// the results so far, with what they are
    named: Vec<(&'d str, Slot)>,
    last: Slot,
}

#[derive(Clone, Copy, PartialEq)]
enum Slot {
    /// the end of the chain
    Chain,
    /// nothing at all (a flood with no opacity)
    Transparent,
    /// what the chain was before its last effect
    Stale,
}

impl Builder<'_> {
    /// The `filter` of an element styled `style`. A chain with a reference that is not a `<filter>` is
    /// ignored as a whole (Filter Effects 1 §7), and so is, for now, one the compositor cannot do
    pub(super) fn filter_of(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
        ink: Option<Rect>,
    ) -> Option<Filter> {
        let functions = &style.groups.filter().0;
        if functions.is_empty() {
            return None;
        }
        let mut effects: Vec<FilterEffect> = Vec::new();
        let mut region: Option<Rect> = None;
        let mut shown = true;
        for function in functions {
            let ComputedFilterFunction::Url(url) = function else {
                effects.push(css_function(style, function)?);
                continue;
            };
            let target = self.target(&url.href)?;
            let element = svg_element(target.doc, target.node)?;
            if &*element.name.local != "filter" {
                return None;
            }
            let graph = self.within(target.doc, |this| {
                this.graph(target.node, element, cx, bounds)
            });
            match graph? {
                None => shown = false,
                Some((of, own)) => {
                    effects.extend(own);
                    region = Some(region.map_or(of, |r| r.intersect(of)));
                }
            }
        }
        let effects: acde_scene::Filter = effects.into_iter().collect();
        let reach = |ink: Rect| {
            let e = effects.expansion();
            Rect::new(ink.x0 + e.x0, ink.y0 + e.y0, ink.x1 + e.x1, ink.y1 + e.y1)
        };
        Some(Filter {
            region: region.or(ink.map(reach))?,
            effects: shown.then(|| Arc::new(effects)),
        })
    }

    /// The effects of a `<filter>` and the region they show in; `Some(None)` when it shows nothing
    #[allow(clippy::option_option)]
    fn graph(
        &mut self,
        node: NodeId,
        element: &ElementData,
        cx: &Cx<'_>,
        bounds: Option<Rect>,
    ) -> Option<Option<(Rect, Vec<FilterEffect>)>> {
        let style = self.own_style(node)?;
        let metrics = &cx.metrics;
        let attr = |name: &str| element.attr(LocalName::from(name));
        let user_space = attr("filterUnits") == Some("userSpaceOnUse");
        let side = |name: &str, along, default| {
            let length = attr(name).and_then(Length::parse);
            let length = length.unwrap_or(Length::percent(default));
            match user_space {
                true => length.resolve(metrics.basis(along), metrics, &style),
                false => length.fraction(metrics, &style),
            }
        };
        let (x, y) = (side("x", Along::X, -10.0), side("y", Along::Y, -10.0));
        let w = side("width", Along::X, 120.0);
        let h = side("height", Along::Y, 120.0);
        let region = Rect::new(x, y, x + w, y + h);
        let units = bounds.and_then(box_units);
        let region = match (user_space, units) {
            (true, _) => region,
            (false, Some(units)) => units.transform_rect_bbox(region),
            (false, None) => return Some(None),
        };
        if !(w > 0.0 && h > 0.0) {
            return Some(None);
        }
        let of_box = attr("primitiveUnits") == Some("objectBoundingBox");
        let scale = match (of_box, bounds) {
            (true, Some(b)) => (b.width(), b.height()),
            _ => (1.0, 1.0),
        };
        let mut chain = Chained {
            named: Vec::new(),
            last: Slot::Chain,
        };
        let mut effects = Vec::new();
        let mut any = false;
        for &child in &self.doc.nodes[node].children {
            let Some(primitive) = self.svg_element(child) else {
                continue;
            };
            if !primitive.name.local.starts_with("fe") {
                continue;
            }
            let own = self.own_style(child)?;
            let first = !any;
            any = true;
            chain.add(primitive, &own, scale, first, &mut effects)?;
        }
        if !any || chain.last == Slot::Transparent {
            return Some(None);
        }
        (chain.last == Slot::Chain).then_some(Some((region, effects)))
    }
}

impl<'d> Chained<'d> {
    /// What `name` (an `in` attribute) is: the previous result when it is missing or unknown
    fn input(&self, name: Option<&str>, first: bool) -> Option<Slot> {
        match name {
            Some("SourceGraphic") if first => Some(Slot::Chain),
            Some(
                "SourceGraphic" | "SourceAlpha" | "FillPaint" | "StrokePaint" | "BackgroundImage"
                | "BackgroundAlpha",
            ) => None,
            None => Some(self.last),
            Some(name) => {
                let mut named = self.named.iter().rev();
                Some(
                    named
                        .find(|(known, _)| *known == name)
                        .map_or(self.last, |(_, slot)| *slot),
                )
            }
        }
    }

    /// Adds one primitive's effect; `None` when the chain cannot express it
    fn add(
        &mut self,
        primitive: &'d ElementData,
        style: &ComputedStyle,
        (sx, sy): (f64, f64),
        first: bool,
        effects: &mut Vec<FilterEffect>,
    ) -> Option<()> {
        let attr = |name: &str| primitive.attr(LocalName::from(name));
        let groups = &style.groups;
        // a chain that has had no effect yet is still the source
        let untouched = first || effects.is_empty();
        let on_chain = |name: &str| self.input(attr(name), untouched) == Some(Slot::Chain);
        let flood = || {
            let opacity = groups.flood_opacity().0.clamp(0.0, 1.0);
            style::color(style, groups.flood_color(), opacity)
        };
        let deviation = |default: f64| {
            let values = attr("stdDeviation").map(numbers).unwrap_or_default();
            let (x, y) = match values[..] {
                [] => (default, default),
                [both] => (both, both),
                [x, y, ..] => (x, y),
            };
            let (x, y) = (x.max(0.0) * sx, y.max(0.0) * sy);
            // the compositor blurs the same both ways
            ((x - y).abs() <= 1e-3 * x.max(y)).then_some(x as f32)
        };
        let (effect, result): (Option<FilterEffect>, Slot) = match &*primitive.name.local {
            "feFlood" if flood().components[3] <= 0.0 => (None, Slot::Transparent),
            "feBlend"
                if matches!(attr("mode"), None | Some("normal"))
                    && on_chain("in")
                    && self.input(attr("in2"), untouched) == Some(Slot::Transparent) =>
            {
                (None, Slot::Chain)
            }
            "feGaussianBlur" if on_chain("in") => {
                let std_deviation = deviation(0.0)?;
                let blur = (std_deviation > 0.0).then(|| GaussianBlur { std_deviation }.into());
                (blur, Slot::Chain)
            }
            "feDropShadow" if on_chain("in") => {
                let offset = |name: &str| attr(name).and_then(number).unwrap_or(2.0);
                let shadow = DropShadow {
                    dx: (offset("dx") * sx) as f32,
                    dy: (offset("dy") * sy) as f32,
                    std_deviation: deviation(2.0)?,
                    color: flood(),
                };
                (Some(shadow.into()), Slot::Chain)
            }
            "feColorMatrix" if on_chain("in") => {
                let values = attr("values").map(numbers);
                let one = |default: f64| {
                    let first = values.as_ref().and_then(|v| v.first().copied());
                    first.unwrap_or(default) as f32
                };
                let matrix = match attr("type").unwrap_or("matrix") {
                    "matrix" => match &values {
                        None => ColorMatrix::IDENTITY,
                        Some(values) => {
                            let values: Vec<f32> = values.iter().map(|v| *v as f32).collect();
                            ColorMatrix(values.try_into().ok()?)
                        }
                    },
                    "saturate" => ColorMatrix::saturate(one(1.0).max(0.0)),
                    "hueRotate" => ColorMatrix::hue_rotate(one(0.0).to_radians()),
                    _ => return None,
                };
                (Some(matrix.into()), Slot::Chain)
            }
            _ => return None,
        };
        if effect.is_some() {
            for (_, slot) in &mut self.named {
                if *slot == Slot::Chain {
                    *slot = Slot::Stale;
                }
            }
        }
        effects.extend(effect);
        self.last = result;
        if let Some(name) = attr("result") {
            self.named.push((name, result));
        }
        Some(())
    }
}

fn css_function(style: &ComputedStyle, function: &ComputedFilterFunction) -> Option<FilterEffect> {
    Some(match function {
        ComputedFilterFunction::Blur(radius) => GaussianBlur {
            std_deviation: *radius,
        }
        .into(),
        ComputedFilterFunction::Amount(kind, amount) => match kind {
            AmountKind::Brightness => ColorMatrix::brightness(*amount),
            AmountKind::Contrast => ColorMatrix::contrast(*amount),
            AmountKind::Grayscale => ColorMatrix::grayscale(*amount),
            AmountKind::Invert => ColorMatrix::invert(*amount),
            AmountKind::Opacity => ColorMatrix::opacity(*amount),
            AmountKind::Saturate => ColorMatrix::saturate(*amount),
            AmountKind::Sepia => ColorMatrix::sepia(*amount),
        }
        .into(),
        ComputedFilterFunction::HueRotate(angle) => {
            ColorMatrix::hue_rotate(crate::css_values::degrees(angle).to_radians() as f32).into()
        }
        ComputedFilterFunction::DropShadow(shadow) => DropShadow {
            dx: shadow.x,
            dy: shadow.y,
            std_deviation: shadow.blur,
            color: style::color(style, &shadow.color, 1.0),
        }
        .into(),
        ComputedFilterFunction::Url(_) => return None,
    })
}
