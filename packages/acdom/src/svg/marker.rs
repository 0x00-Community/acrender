//! Markers: where they go on a path and what they show

use std::sync::Arc;

use acss::ComputedStyle;
use acss::values::svg::UrlOrNone;
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Vec2};
use markup5ever::LocalName;

use super::build::{Builder, ContextPaint, Cx, Link, Target, invertible, svg_element};
use super::units::{Along, Length, number};
use super::{AspectRatio, Item, Markers, view_box};
use crate::node::ElementData;
use crate::{BaseDocument, NodeId};

/// A point markers go on, with the directions the path comes in and leaves by (none where there is
/// no segment that way)
#[derive(Clone, Copy)]
struct Vertex {
    at: Point,
    before: Option<Vec2>,
    after: Option<Vec2>,
}

impl Vertex {
    /// `orient="auto"`: halfway between the two directions
    fn angle(self) -> f64 {
        match (self.before, self.after) {
            (Some(a), Some(b)) => {
                let (a, b) = (a.normalize(), b.normalize());
                let sum = a + b;
                match sum.hypot2() > 1e-12 {
                    true => sum.atan2(),
                    // straight back: at a right angle to both, on the side browsers take
                    false => a.atan2() - std::f64::consts::FRAC_PI_2,
                }
            }
            (Some(one), None) | (None, Some(one)) => one.atan2(),
            (None, None) => 0.0,
        }
    }
}

/// The vertices of `path`, whose commands end at `ends` (every element when not given)
fn vertices(path: &BezPath, ends: Option<&[usize]>) -> Vec<Vertex> {
    let elements = path.elements();
    let mut out: Vec<Vertex> = Vec::new();
    let mut from = 0;
    let mut current = Point::ZERO;
    // the subpath's first vertex and point
    let mut start = (0, Point::ZERO);
    let mut after_close = false;
    let count = ends.map_or(elements.len(), <[usize]>::len);
    for command in 0..count {
        let to = ends.map_or(command + 1, |ends| ends[command]);
        let own = &elements[from..to];
        from = to;
        let (mut first, mut last) = (None, None);
        let begins = current;
        let mut moved = false;
        let mut closed = false;
        for element in own {
            let begin = current;
            let steps: [Option<Point>; 3] = match *element {
                PathEl::MoveTo(p) => {
                    // after a close the path goes on from the subpath's start, which is no vertex of
                    // its own when the command is not a move
                    moved = own.len() == 1;
                    current = p;
                    if !moved {
                        start = (out.len().saturating_sub(1), p);
                    }
                    continue;
                }
                PathEl::LineTo(p) => [Some(p), None, None],
                PathEl::QuadTo(a, p) => [Some(a), Some(p), None],
                PathEl::CurveTo(a, b, p) => [Some(a), Some(b), Some(p)],
                PathEl::ClosePath => {
                    closed = true;
                    [Some(start.1), None, None]
                }
            };
            let mut points = vec![begin];
            points.extend(steps.into_iter().flatten());
            let end = points[points.len() - 1];
            let leaves = points.iter().map(|p| *p - begin).find(|v| v.hypot2() > 0.0);
            let arrives = points
                .iter()
                .rev()
                .map(|p| end - *p)
                .find(|v| v.hypot2() > 0.0);
            first = first.or(leaves);
            last = arrives.or(last);
            current = end;
        }
        if moved {
            after_close = false;
            start = (out.len(), current);
            out.push(Vertex {
                at: current,
                before: None,
                after: None,
            });
            continue;
        }
        if own.is_empty() {
            // a close after another closes a subpath of nothing but where it starts; an arc to where it
            // is is no command at all
            if after_close && let Some(previous) = out.last().copied() {
                out.push(previous);
            }
            continue;
        }
        after_close = closed;
        // the path already is where it closes: that vertex and the first are one corner
        if closed && begins == start.1 && out.len() > start.0 + 1 {
            let after = out[start.0].after;
            let before = out.last_mut().and_then(|last| {
                last.after = after;
                last.before
            });
            out[start.0].before = before;
            continue;
        }
        if let Some(previous) = out.last_mut() {
            previous.after = first.or(previous.before);
        }
        let mut vertex = Vertex {
            at: current,
            before: last.or_else(|| out.last().and_then(|v| v.before)),
            after: None,
        };
        if closed && let Some(opening) = out.get_mut(start.0) {
            // the subpath's two ends are one corner
            vertex.after = opening.after;
            opening.before = vertex.before;
        }
        out.push(vertex);
    }
    out
}

/// A `<marker>` before it is put anywhere
struct Definition<'d> {
    doc: &'d BaseDocument,
    node: NodeId,
    element: &'d ElementData,
    style: Arc<ComputedStyle>,
}

impl<'d> Builder<'d> {
    /// The markers on the shape `element`
    pub(super) fn markers(
        &mut self,
        node: NodeId,
        element: &ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        path: &BezPath,
        ends: Option<&[usize]>,
    ) -> Vec<Markers> {
        let groups = &style.groups;
        let sides = [
            groups.marker_start(),
            groups.marker_mid(),
            groups.marker_end(),
        ];
        if sides.iter().all(|side| **side == UrlOrNone::None)
            || !matches!(
                &*element.name.local,
                "path" | "line" | "polyline" | "polygon"
            )
            || *groups.visibility() != acss::properties::keywords::Visibility::Visible
        {
            return Vec::new();
        }
        let vertices = vertices(path, ends);
        let Some(last) = vertices.len().checked_sub(1) else {
            return Vec::new();
        };
        let bounds = kurbo::Shape::bounding_box(path);
        let width = groups
            .stroke_width()
            .resolve(cx.metrics.basis(Along::Other) as f32);
        let width = match self.non_scaling(style, cx) {
            Some(space) => f64::from(width) / space.determinant().abs().sqrt(),
            None => f64::from(width),
        };
        let context = self.context_of(style, cx, Some(bounds));
        let on = [&vertices[..1], &vertices[1..last.max(1)], &vertices[last..]];
        let mut out = Vec::new();
        for (index, side) in sides.into_iter().enumerate() {
            let UrlOrNone::Url(url) = side else { continue };
            let Some(marker) = self.definition(&url.href) else {
                continue;
            };
            let angle = |vertex: &Vertex| match marker
                .element
                .shown(LocalName::from("orient"))
                .map(str::trim)
            {
                Some("auto") => vertex.angle(),
                Some("auto-start-reverse") if index == 0 => vertex.angle() + std::f64::consts::PI,
                Some("auto-start-reverse") => vertex.angle(),
                Some(text) => parse_angle(text).unwrap_or(0.0),
                None => 0.0,
            };
            let of_stroke =
                marker.element.shown(LocalName::from("markerUnits")) != Some("userSpaceOnUse");
            let scale = if of_stroke { width } else { 1.0 };
            let places: Vec<Affine> = on[index]
                .iter()
                .map(|vertex| {
                    Affine::translate(vertex.at.to_vec2())
                        * Affine::rotate(angle(vertex))
                        * Affine::scale(scale)
                })
                .filter(|place| invertible(*place))
                .collect();
            self.within(marker.doc, |this| {
                this.place(node, &marker, places, cx, &context, &mut out);
            });
        }
        out
    }

    fn definition(&mut self, link: &str) -> Option<Definition<'d>> {
        let Target { doc, node } = self.target(link)?;
        let element = svg_element(doc, node)?;
        (&*element.name.local == "marker").then_some(())?;
        let style = self.within(doc, |this| this.own_style(node))?;
        Some(Definition {
            doc,
            node,
            element,
            style,
        })
    }

    /// `marker` at `places`: one copy for all of them, or one each when what it paints with depends
    /// on where it is
    fn place(
        &mut self,
        node: NodeId,
        marker: &Definition<'d>,
        places: Vec<Affine>,
        cx: &Cx<'_>,
        context: &ContextPaint,
        out: &mut Vec<Markers>,
    ) {
        let mut places = places.into_iter();
        let Some(first) = places.next() else { return };
        let used = (
            std::mem::take(&mut self.used_ctm),
            std::mem::take(&mut self.used_context),
        );
        let item = self.marker(node, marker, first, cx, context);
        let depends = self.used_ctm;
        self.used_ctm |= used.0;
        self.used_context = used.1;
        let Some(item) = item else { return };
        let one = |item, places| Markers {
            marker: Arc::new(item),
            places,
        };
        if !depends {
            out.push(one(item, std::iter::once(first).chain(places).collect()));
            return;
        }
        out.push(one(item, vec![first]));
        for place in places {
            let item = self.marker(node, marker, place, cx, context);
            out.extend(item.map(|item| one(item, vec![place])));
        }
    }

    fn marker(
        &mut self,
        node: NodeId,
        marker: &Definition<'d>,
        place: Affine,
        cx: &Cx<'_>,
        context: &ContextPaint,
    ) -> Option<Item> {
        let Definition {
            node: target,
            element,
            style,
            ..
        } = marker;
        let metrics = &cx.metrics;
        let side =
            |name: &str, along| self.length(element, name, along, Length::px(3.0), metrics, style);
        let (w, h) = (
            side("markerWidth", Along::X),
            side("markerHeight", Along::Y),
        );
        if !(w > 0.0 && h > 0.0) {
            return None;
        }
        let view_box = view_box(element.shown(LocalName::from("viewBox"))).ok()?;
        let viewport = Rect::new(0.0, 0.0, w, h);
        let aspect = AspectRatio::parse(element.shown(LocalName::from("preserveAspectRatio")));
        let fit = view_box.map_or(Affine::IDENTITY, |v| aspect.fit(v, viewport));
        let content = view_box.unwrap_or(viewport);
        // in the marker's content coordinates; a keyword is a side or the middle of its viewBox
        let reference = |name: &str, along, (from, size): (f64, f64)| {
            let text = element.shown(LocalName::from(name)).map(str::trim);
            match text {
                Some("left" | "top") => from,
                Some("center") => from + size / 2.0,
                Some("right" | "bottom") => from + size,
                _ => text
                    .and_then(Length::parse)
                    .unwrap_or(Length::px(0.0))
                    .resolve(metrics.basis(along), metrics, style),
            }
        };
        let reference = Point::new(
            reference("refX", Along::X, (content.x0, content.width())),
            reference("refY", Along::Y, (content.y0, content.height())),
        );
        let place_content = Affine::translate(-(fit * reference).to_vec2());
        let outer = Cx {
            ctm: cx.ctm * place * place_content,
            owner: Some(cx.owner.unwrap_or(node)),
            copy: None,
            context: Some(context),
            lines: None,
            ..*cx
        };
        // a marker on something in a marker is not drawn (SVG 2 §13.7.1)
        let drawn = self.following(Link::Resource, *target, |this| {
            this.viewport(*target, element, style, &outer, viewport)
        })?;
        let effects = self.effects((*target, style), &outer, &drawn, true);
        Some(Item {
            node: *target,
            owner: cx.owner.unwrap_or(node),
            transform: place_content,
            bounds: drawn.bounds,
            ink: drawn.ink,
            effects,
            kind: drawn.kind,
        })
    }
}

/// `orient`'s `<angle>`, in radians; a plain number is degrees
fn parse_angle(text: &str) -> Option<f64> {
    let unit = text.trim_start_matches(|c: char| !c.is_ascii_alphabetic());
    let digits = &text[..text.len() - unit.len()];
    // `1e2` is all number
    let (digits, unit) = match number(text) {
        Some(_) => (text, ""),
        None => (digits, unit),
    };
    let value = number(digits)?;
    Some(match unit.to_ascii_lowercase().as_str() {
        "" | "deg" => value.to_radians(),
        "rad" => value,
        "grad" => value * std::f64::consts::PI / 200.0,
        "turn" => value * std::f64::consts::TAU,
        _ => return None,
    })
}
