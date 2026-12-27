//! What scripts ask of the elements of an inline `<svg>`, rendered there or not: in `<defs>`, say

use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::TransformBox;
use acss::values::length::{ComputedSize, SizeOf};
use kurbo::{Affine, BezPath, PathEl, Rect, Shape as _};
use markup5ever::{LocalName, local_name};

use super::build::{Builder, Cx};
use super::hit::{bounds, find};
use super::shape::outline;
use super::units::{Along, Metrics};
use super::{AspectRatio, Character, Group, Item, Kind, view_box};
use crate::acss_to_kurbo::transform_about;
use crate::node::ElementData;
use crate::{BaseDocument, NodeId};

/// Where the coordinates of an element lead
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Space {
    /// to those of the viewport that is nearest around it, as `getCTM()`
    Viewport,
    /// to the content box of the outermost `<svg>`, in CSS px that are not zoomed
    Content,
}

/// The place of an element in the `<svg>` that draws it
struct Spot<'d> {
    doc: &'d BaseDocument,
    svg: NodeId,
    /// the element, itself the `<svg>` maybe
    node: NodeId,
    /// the size of the content box of `svg`, not zoomed
    size: (f64, f64),
    /// the elements around `node`, inside out, up to `svg`
    around: Vec<NodeId>,
}

impl<'d> Spot<'d> {
    fn new(doc: &'d BaseDocument, svg: NodeId, content: (f32, f32), node: NodeId) -> Option<Self> {
        let zoom = f64::from(doc.svg_style(svg)?.effective_zoom());
        let up = |id: NodeId| doc.nodes[id].parent.filter(|&id| id != svg);
        let around = match node == svg {
            true => Vec::new(),
            false => std::iter::successors(up(node), |&id| up(id)).collect(),
        };
        Some(Self {
            doc,
            svg,
            node,
            size: (
                (f64::from(content.0) / zoom).max(0.0),
                (f64::from(content.1) / zoom).max(0.0),
            ),
            around,
        })
    }

    fn builder(&self) -> Builder<'d> {
        let mut builder = Builder::new(self.doc);
        builder.root = Some(self.svg);
        builder
    }

    /// The `<text>` around `node`, or `node`: what is in it is laid out with all of it
    fn whole(&self, builder: &Builder<'_>) -> NodeId {
        let is_text = |id: &NodeId| {
            (builder.svg_element(*id)).is_some_and(|element| &*element.name.local == "text")
        };
        (self.around.iter().copied())
            .find(is_text)
            .unwrap_or(self.node)
    }

    /// The viewport the children of `svg` are in
    fn outer_viewport(&self) -> Option<Rect> {
        let root = self.doc.nodes[self.svg].element_data()?;
        Some(match view_box(root.shown(LocalName::from("viewBox"))) {
            Ok(Some(view_box)) => view_box,
            _ => Rect::from_origin_size((0.0, 0.0), self.size),
        })
    }

    /// The viewport of the innermost `<svg>` around `node`
    fn viewport(&self, builder: &Builder<'_>) -> Option<Rect> {
        let mut viewport = match builder.shown.filter(|_| builder.root == Some(self.svg)) {
            Some(shown) => shown,
            None => self.outer_viewport()?,
        };
        for &id in self.around.iter().rev() {
            if let Some((element, _)) = nested(builder, id) {
                viewport = inner_viewport(builder, id, element, viewport)?.1;
            }
        }
        Some(viewport)
    }

    /// From the user space of `node`, which for an `<svg>` is that of its children, to `space`
    fn matrix(&self, space: Space) -> Option<Affine> {
        let builder = self.builder();
        let outer = self.outer_viewport()?;
        let root = self.doc.nodes[self.svg].element_data()?;
        let area = Rect::from_origin_size((0.0, 0.0), self.size);
        let mut viewport = outer;
        let mut matrix = fit(root, area);
        // `Viewport` goes from the viewport that is nearest around `node`, its own transform included
        let nearest = (self.around.iter().copied()).find(|&id| {
            let element = builder.svg_element(id);
            element.is_some_and(|e| matches!(&*e.name.local, "svg" | "symbol" | "foreignObject"))
        });
        let within =
            (self.around.iter().rev().copied()).chain((self.node != self.svg).then_some(self.node));
        for id in within {
            if space == Space::Viewport && nearest == Some(id) {
                matrix = Affine::IDENTITY;
            }
            if let Some(style) = builder.own_style(id) {
                matrix *= self.transform(id, &style, viewport);
            }
            if let Some((element, _)) = nested(&builder, id) {
                let (area, inner) = inner_viewport(&builder, id, element, viewport)?;
                matrix *= Affine::translate(area.origin().to_vec2());
                matrix *= fit(element, Rect::from_origin_size((0.0, 0.0), area.size()));
                viewport = inner;
            }
        }
        Some(matrix)
    }

    /// The transform `style` gives the element `id`, in the viewport `viewport`
    fn transform(&self, id: NodeId, style: &Arc<ComputedStyle>, viewport: Rect) -> Affine {
        self.builder().motion(id, viewport) * self.own_transform(id, style, viewport)
    }

    fn own_transform(&self, id: NodeId, style: &Arc<ComputedStyle>, viewport: Rect) -> Affine {
        let view = Rect::from_origin_size((0.0, 0.0), viewport.size());
        let Some(about_view) = transform_about(style, view) else {
            return Affine::IDENTITY;
        };
        match *style.groups.transform_box() {
            TransformBox::ViewBox => about_view,
            reference => {
                let zoom = f64::from(style.effective_zoom());
                let content = (self.size.0 * zoom, self.size.1 * zoom);
                let content = (content.0 as f32, content.1 as f32);
                let about = box_of(self.doc, self.svg, content, id, &reference);
                transform_about(style, about.unwrap_or(Rect::ZERO)).unwrap_or_default()
            }
        }
    }
}

/// The element `id` when it is an `<svg>` in another, and its style
fn nested<'d>(builder: &Builder<'d>, id: NodeId) -> Option<(&'d ElementData, Arc<ComputedStyle>)> {
    let element = builder.svg_element(id)?;
    (element.name.local == local_name!("svg")).then_some(())?;
    Some((element, builder.own_style(id)?))
}

/// The area the `<svg>` `element` takes in `viewport`, which it is in, and the viewport it makes
fn inner_viewport(
    builder: &Builder<'_>,
    id: NodeId,
    element: &ElementData,
    viewport: Rect,
) -> Option<(Rect, Rect)> {
    let style = builder.own_style(id)?;
    let metrics = builder.metrics(viewport);
    let (w, h) = Builder::sides(element, &style, &metrics);
    let size = (
        w.unwrap_or(viewport.width()),
        h.unwrap_or(viewport.height()),
    );
    let groups = &style.groups;
    let origin = (
        f64::from(groups.x().resolve(viewport.width() as f32)),
        f64::from(groups.y().resolve(viewport.height() as f32)),
    );
    let inner = match view_box(element.shown(LocalName::from("viewBox"))) {
        Ok(Some(view_box)) => view_box,
        _ => Rect::from_origin_size((0.0, 0.0), size),
    };
    Some((Rect::from_origin_size(origin, size), inner))
}

impl<'d> Builder<'d> {
    /// `cx` for the definition `target` that is used there, a clip path, mask, gradient or pattern:
    /// percentages in it are of the viewport it is in itself, as in Chrome (those of filters are of
    /// the user's). One that no `<svg>` with a box is around has the viewport of its user
    pub(super) fn cx_of_definition<'c>(&self, target: NodeId, cx: &Cx<'c>) -> Cx<'c>
    where
        'd: 'c,
    {
        match self.viewport_of_definition(target) {
            Some(viewport) => Cx {
                metrics: self.metrics(viewport),
                ..*cx
            },
            None => *cx,
        }
    }

    fn viewport_of_definition(&self, target: NodeId) -> Option<Rect> {
        if self.is_abroad() {
            return None;
        }
        let up = |id: &NodeId| self.doc.nodes[*id].parent;
        let svg = std::iter::successors(Some(target), up).find(|&id| self.doc.is_outer_svg(id))?;
        let node = &self.doc.nodes[svg];
        if node.style().is_none_or(|style| style.is_display_none()) {
            return None;
        }
        let content = crate::node::content_size(node.final_layout());
        if self.root != Some(svg) {
            self.sized_by(svg, content);
        }
        Spot::new(self.doc, svg, content, target)?.viewport(self)
    }
}

/// How the `viewBox` of `element` is fitted into `area`, where there is one
fn fit(element: &ElementData, area: Rect) -> Affine {
    match view_box(element.shown(LocalName::from("viewBox"))) {
        Ok(Some(view_box)) if area.width() > 0.0 && area.height() > 0.0 => {
            AspectRatio::parse(element.shown(LocalName::from("preserveAspectRatio")))
                .fit(view_box, area)
        }
        _ => Affine::IDENTITY,
    }
}

/// The transform of the element `node` in the `<svg>` element `svg`, whose content box is `content`, or of
/// `svg` itself: from its user space, for an `<svg>` that of its children, to `space`
pub(crate) fn matrix_of(
    doc: &BaseDocument,
    svg: NodeId,
    content: (f32, f32),
    node: NodeId,
    space: Space,
) -> Option<Affine> {
    Spot::new(doc, svg, content, node)?.matrix(space)
}

/// The outline of the shape `node` in its user space, one without an area too; none when it is no shape or
/// has no outline
pub(crate) fn outline_of(
    doc: &BaseDocument,
    svg: NodeId,
    content: (f32, f32),
    node: NodeId,
) -> Option<BezPath> {
    let spot = Spot::new(doc, svg, content, node)?;
    let builder = spot.builder();
    let metrics = builder.metrics(spot.viewport(&builder)?);
    let style = builder.own_style(node)?;
    Some(outline(builder.svg_element(node)?, &style, &metrics, true)?.path)
}

/// The outline of the shape in this document that `link` is to, in its user space
pub(crate) fn outline_linked(doc: &BaseDocument, link: &str) -> Option<BezPath> {
    let node = Builder::new(doc).target_here(link)?;
    let svg = doc.outermost_svg(node)?;
    let content = crate::node::content_size(doc.nodes[svg].final_layout());
    outline_of(doc, svg, content, node)
}

/// How large one `unit` is in px in an attribute of `node`, if that has a style and a viewport
pub(super) fn unit_size(
    doc: &BaseDocument,
    node: NodeId,
    along: super::units::Along,
    unit: &str,
) -> Option<f64> {
    let svg = doc.outermost_svg(node)?;
    let content = crate::node::content_size(doc.nodes[svg].final_layout());
    let spot = Spot::new(doc, svg, content, node)?;
    let builder = spot.builder();
    let metrics = builder.metrics(spot.viewport(&builder)?);
    let style = builder.own_style(node)?;
    let one = super::units::Length::parse(&format!("1{unit}"))?;
    Some(one.resolve(metrics.basis(along), &metrics, &style))
}

/// The characters of the `<text>`, `<tspan>` or `<textPath>` `node` in the `<svg>` element `svg`, whose
/// content box is `content`; none when it is no such element
pub(crate) fn characters_of(
    doc: &BaseDocument,
    svg: NodeId,
    content: (f32, f32),
    node: NodeId,
) -> Option<Vec<Character>> {
    let spot = Spot::new(doc, svg, content, node)?;
    let mut builder = spot.builder();
    let whole = spot.whole(&builder);
    let element = builder.svg_element(whole)?;
    if &*element.name.local != "text" {
        return None;
    }
    let style = builder.own_style(whole)?;
    let cx = Cx::plain(builder.metrics(spot.viewport(&builder)?));
    builder.text_characters((whole, element), &style, node, &cx)
}

/// The box of the element `node` in the `<svg>` element `svg`, whose content box is `content`, in its
/// user space (that of its children for an `<svg>`)
pub(crate) fn bounds_of(
    doc: &BaseDocument,
    svg: NodeId,
    content: (f32, f32),
    node: NodeId,
) -> Option<Rect> {
    box_of(doc, svg, content, node, &TransformBox::FillBox)
}

/// The box of `node`, found as in [`bounds_of`], that `reference` names
pub(crate) fn box_of(
    doc: &BaseDocument,
    svg: NodeId,
    content: (f32, f32),
    node: NodeId,
    reference: &TransformBox,
) -> Option<Rect> {
    let spot = Spot::new(doc, svg, content, node)?;
    let mut builder = spot.builder();
    let own = builder.own_style(node)?;
    let viewport = spot.viewport(&builder)?;
    if node == svg {
        let cx = Cx::plain(builder.metrics(viewport));
        return Some(bounds(&builder.children(svg, &own, &cx)).unwrap_or(Rect::ZERO));
    }
    if *reference == TransformBox::ViewBox {
        // about the origin of the user space, wherever the `viewBox` begins
        return Some(Rect::from_origin_size((0.0, 0.0), viewport.size()));
    }
    let whole = spot.whole(&builder);
    let cx = Cx::plain(builder.metrics(viewport));
    let parent = builder.own_style(doc.nodes[whole].parent?)?;
    builder.measured = Some(whole);
    let Some(item) = builder.element(whole, &parent, &cx) else {
        let shown = whole == node && !own.is_display_none();
        let element = builder.svg_element(node).filter(|_| shown);
        let flat = element.and_then(|element| flat_box(element, &own, &cx.metrics));
        return Some(flat.unwrap_or(Rect::ZERO));
    };
    if whole != node {
        let part = find(
            std::slice::from_ref(&item),
            Affine::IDENTITY,
            node,
            &[&[node], &spot.around[..]].concat(),
        );
        return Some(part.map_or(Rect::ZERO, |(rect, _)| rect));
    }
    let found = match reference {
        TransformBox::StrokeBox | TransformBox::BorderBox => item.kind.stroke_box(item.bounds),
        _ => item.box_for_scripts(doc),
    };
    Some(found.unwrap_or(Rect::ZERO))
}

/// The box of an element that is not drawn because it has no area: it is where the element is
fn flat_box(element: &ElementData, style: &ComputedStyle, metrics: &Metrics<'_>) -> Option<Rect> {
    let groups = &style.groups;
    let resolve = |value: &acss::values::calc::ComputedLp, along| {
        f64::from(value.resolve(metrics.basis(along) as f32))
    };
    let side = |value: &ComputedSize, along| match value {
        SizeOf::Lp(value) => resolve(value, along).max(0.0),
        _ => 0.0,
    };
    let (at, size) = match &*element.name.local {
        "rect" | "image" | "foreignObject" => {
            let w = side(groups.width(), Along::X);
            let h = side(groups.height(), Along::Y);
            ((groups.x(), groups.y()), (w, h))
        }
        "circle" => ((groups.cx(), groups.cy()), (0.0, 0.0)),
        _ => {
            let path = outline(element, style, metrics, true);
            let Some(path) = path.map(|outline| outline.path) else {
                let at = (groups.cx(), groups.cy());
                let at = (resolve(at.0, Along::X), resolve(at.1, Along::Y));
                let is_ellipse = &*element.name.local == "ellipse";
                return is_ellipse.then(|| Rect::from_origin_size(at, (0.0, 0.0)));
            };
            // that of a path that only goes somewhere is there
            let only = match path.elements() {
                [PathEl::MoveTo(at)] => Some(Rect::from_points(*at, *at)),
                _ => None,
            };
            return Some(only.unwrap_or_else(|| path.bounding_box()));
        }
    };
    let at = (resolve(at.0, Along::X), resolve(at.1, Along::Y));
    Some(Rect::from_origin_size(at, size))
}

impl Item {
    /// What `getBBox()` gives for its element: the box of its fill in its user space, which for an
    /// `<svg>` is that of its children
    fn box_for_scripts(&self, doc: &BaseDocument) -> Option<Rect> {
        let element = doc.nodes[self.node].element_data();
        match &self.kind {
            Kind::Group(Group { items, .. })
                if element.is_some_and(|e| e.name.local == local_name!("svg")) =>
            {
                bounds(items)
            }
            _ => self.bounds,
        }
    }
}
