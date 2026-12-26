//! What is at a point of a tree, and the boxes scripts ask for

use acss::properties::keywords::{PointerEvents, TransformBox};
use kurbo::{Affine, BezPath, PathEl, Point, Rect, Shape as _};
use markup5ever::{LocalName, local_name};

use super::build::{Builder, Cx};
use super::near::is_on_stroke;
use super::shape::reach;
use super::{Clip, Group, Item, Kind, Shape, SvgTree, Text, union, view_box};
use crate::{BaseDocument, NodeId};

/// Which parts of a shape `pointer-events` lets a point hit (SVG 2 §16.6): the interior and the
/// stroke, either only where painted (fill / stroke other than `none`) or whatever their paint, and
/// only while visible or regardless of `visibility`
#[derive(Clone, Copy)]
pub(crate) struct Takes {
    pub visible_only: bool,
    pub fill: Option<bool>,
    pub stroke: Option<bool>,
    pub bounding_box: bool,
}

impl Takes {
    /// `None`: no hits
    pub fn of(value: PointerEvents) -> Option<Self> {
        use PointerEvents as P;
        // `Some(true)`: where painted; `Some(false)`: whatever the paint; `None`: never
        let (visible_only, fill, stroke) = match value {
            P::None => return None,
            P::BoundingBox => {
                return Some(Self {
                    visible_only: false,
                    fill: None,
                    stroke: None,
                    bounding_box: true,
                });
            }
            P::Auto | P::Visiblepainted => (true, Some(true), Some(true)),
            P::Visiblefill => (true, Some(false), None),
            P::Visiblestroke => (true, None, Some(false)),
            P::Visible => (true, Some(false), Some(false)),
            P::Painted => (false, Some(true), Some(true)),
            P::Fill => (false, Some(false), None),
            P::Stroke => (false, None, Some(false)),
            P::All => (false, Some(false), Some(false)),
        };
        Some(Self {
            visible_only,
            fill,
            stroke,
            bounding_box: false,
        })
    }

    /// Whether the interior (`painted`: the fill is not `none`) or the stroke takes hits
    pub fn takes(self, part: Option<bool>, painted: bool) -> bool {
        part.is_some_and(|only_painted| painted || !only_painted)
    }

    fn takes_picture(self, visible: bool) -> bool {
        visible || !self.visible_only
    }
}

/// How often `path`, its subpaths closed as filling closes them, goes round `p`
fn winding(path: &BezPath, p: Point) -> i32 {
    let mut closed = BezPath::new();
    let mut open = false;
    for element in path.elements() {
        if open && matches!(element, PathEl::MoveTo(_)) {
            closed.close_path();
        }
        open = !matches!(element, PathEl::ClosePath);
        closed.push(*element);
    }
    if open {
        closed.close_path();
    }
    closed.winding(p)
}

fn inside(path: &BezPath, rule: acde_scene::peniko::Fill, p: Point) -> bool {
    use acde_scene::peniko::Fill;
    if !path.control_box().contains(p) {
        return false;
    }
    let around = winding(path, p);
    match rule {
        Fill::NonZero => around != 0,
        Fill::EvenOdd => around % 2 != 0,
    }
}

impl Clip {
    fn shows(&self, p: Point) -> bool {
        let shape = |shape: &super::ClipShape| {
            shape.clips.iter().all(|clip| clip.shows(p)) && inside(&shape.path, shape.rule, p)
        };
        self.clips.iter().all(|clip| clip.shows(p)) && self.shapes.iter().any(shape)
    }
}

impl Shape {
    fn is_at(&self, p: Point, bounds: Option<Rect>) -> bool {
        let Some(on) = Takes::of(self.pointer_events) else {
            return false;
        };
        if !on.takes_picture(self.visible) {
            return false;
        }
        if on.bounding_box {
            return bounds.is_some_and(|r| r.contains(p));
        }
        on.takes(on.fill, self.fill.is_some()) && inside(&self.path, self.rule, p)
            || on.takes(on.stroke, self.stroke.is_some()) && self.strokes(p, bounds)
    }

    /// Whether `p` is on its stroke, painted or not
    fn strokes(&self, p: Point, bounds: Option<Rect>) -> bool {
        let Some(pen) = &self.pen else { return false };
        let path = pen.path.as_ref().unwrap_or(&self.path);
        let Some(space) = pen.space else {
            // (a little more than its reach, for what has no length)
            let past = 1.01 * reach(&pen.stroke);
            return bounds.is_none_or(|r| r.inflate(past, past).contains(p))
                && is_on_stroke(path, &pen.stroke, p);
        };
        is_on_stroke(&(space * path.clone()), &pen.stroke, space * p)
    }
}

impl Text {
    /// Text takes hits in the cells of its characters, not only on the glyphs' ink, as in Chrome
    fn is_at(&self, p: Point, bounds: Option<Rect>) -> bool {
        let Some(on) = Takes::of(self.pointer_events) else {
            return false;
        };
        if !on.takes_picture(self.visible) {
            return false;
        }
        if on.bounding_box {
            return bounds.is_some_and(|r| r.contains(p));
        }
        let painted =
            on.takes(on.fill, self.fill.is_some()) || on.takes(on.stroke, self.stroke.is_some());
        painted
            && self
                .cells
                .iter()
                .any(|(cell, to)| to.determinant() != 0.0 && cell.contains(to.inverse() * p))
    }
}

/// What [`SvgTree::hit`] finds at a point
pub(crate) enum SvgHit {
    /// Where the box of this `<foreignObject>` is laid out: what is in it is hit as boxes are
    Box(NodeId),
    /// A shape, picture or text of this element
    Shape(NodeId),
}

impl SvgTree {
    /// Goes through what is at `p`, in CSS px (zoomed) from the origin of the content box, from the
    /// top, until `met` says to stop
    pub(crate) fn hit(&self, p: Point, met: &mut dyn FnMut(SvgHit) -> bool) {
        hit(&self.items, self.transform.inverse() * p, met);
    }

    /// The box of the element `node` itself, not of a copy of it, and the transform from its user
    /// space to the content box; none when the tree does not have it
    pub(crate) fn box_of(&self, doc: &BaseDocument, node: NodeId) -> Option<(Rect, Affine)> {
        let around = std::iter::successors(Some(node), |&id| doc.nodes[id].parent);
        find(
            &self.items,
            self.transform,
            node,
            &around.collect::<Vec<_>>(),
        )
    }
}

fn bounds(items: &[Item]) -> Option<Rect> {
    items.iter().fold(None, |all, item| {
        let own = item.bounds.map(|r| item.transform.transform_rect_bbox(r));
        union(all, own)
    })
}

/// Goes through what of `items` is at `p`, from the top, until `met` says to stop, and whether it
/// did
fn hit(items: &[Item], p: Point, met: &mut dyn FnMut(SvgHit) -> bool) -> bool {
    items.iter().rev().any(|item| {
        let p = item.transform.inverse() * p;
        let clips = item.effects.as_ref().map(|effects| &effects.clips);
        if clips.is_some_and(|clips| !clips.iter().all(|clip| clip.shows(p))) {
            return false;
        }
        let at = match &item.kind {
            Kind::Group(group) => {
                if group.clip.is_some_and(|clip| !clip.contains(p)) {
                    return false;
                }
                let inside = group.transform.inverse() * p;
                if crate::with_stack(|| hit(&group.items, inside, met)) {
                    return true;
                }
                group.takes_all && item.bounds.is_some_and(|r| r.contains(p))
            }
            Kind::Shape(shape) => shape.is_at(p, item.bounds),
            Kind::Text(text) => text.is_at(p, item.bounds),
            Kind::Image(picture) => {
                Takes::of(picture.pointer_events)
                    .is_some_and(|on| on.takes_picture(picture.visible))
                    && item.bounds.is_some_and(|r| r.contains(p))
            }
            Kind::Foreign(foreign) if foreign.placed => return met(SvgHit::Box(item.node)),
            Kind::Foreign(foreign) => {
                Takes::of(foreign.pointer_events)
                    .is_some_and(|on| on.takes_picture(foreign.visible))
                    && item.bounds.is_some_and(|r| r.contains(p))
            }
        };
        at && met(SvgHit::Shape(item.owner))
    })
}

/// [`SvgTree::box_of`] in `items`, whose coordinates `at` maps to the content box; `around` is `node`
/// and the elements it is in
fn find(items: &[Item], at: Affine, node: NodeId, around: &[NodeId]) -> Option<(Rect, Affine)> {
    items.iter().find_map(|item| {
        let own = at * item.transform;
        if item.node == node && item.owner == node {
            return Some((item.bounds.unwrap_or(Rect::ZERO), own));
        }
        match &item.kind {
            Kind::Group(group) if around.contains(&item.node) => {
                crate::with_stack(|| find(&group.items, own * group.transform, node, around))
            }
            _ => None,
        }
    })
}

/// The box of the element `node` in the `<svg>` element `svg`, whose content box is `content`, in its
/// user space (that of its children for an `<svg>`), rendered there or not: in `<defs>`, say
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
    let mut builder = Builder::new(doc);
    builder.root = Some(svg);
    let root = doc.nodes[svg].element_data()?;
    let own = builder.own_style(node)?;
    let zoom = f64::from(own.effective_zoom());
    let size = (f64::from(content.0) / zoom, f64::from(content.1) / zoom);
    let mut viewport = Rect::new(0.0, 0.0, size.0.max(0.0), size.1.max(0.0));
    if let Ok(Some(view_box)) = view_box(root.attr(LocalName::from("viewBox"))) {
        viewport = view_box;
    }
    if node == svg {
        let cx = Cx::plain(builder.metrics(viewport));
        return Some(bounds(&builder.children(svg, &own, &cx)).unwrap_or(Rect::ZERO));
    }
    let mut around = Vec::new();
    let mut parent = doc.nodes[node].parent;
    while let Some(id) = parent.filter(|&id| id != svg) {
        around.push(id);
        parent = doc.nodes[id].parent;
    }
    let tagged = |id: NodeId, tag: LocalName| {
        let element = builder.svg_element(id)?;
        (element.name.local == tag).then_some(element)
    };
    let is_svg = |id: NodeId| tagged(id, local_name!("svg"));
    // what is in a `<text>` is laid out with all of it
    let text = LocalName::from("text");
    let whole = around
        .iter()
        .copied()
        .find(|&id| tagged(id, text.clone()).is_some());
    let whole = whole.unwrap_or(node);
    let inner: Vec<_> = around
        .iter()
        .rev()
        .filter_map(|&id| Some((id, is_svg(id)?)))
        .collect();
    for (id, element) in inner {
        let style = builder.own_style(id)?;
        viewport = match view_box(element.attr(LocalName::from("viewBox"))) {
            Ok(Some(view_box)) => view_box,
            _ => {
                let metrics = builder.metrics(viewport);
                let (w, h) = Builder::sides(element, &style, &metrics);
                let (w, h) = (
                    w.unwrap_or(viewport.width()),
                    h.unwrap_or(viewport.height()),
                );
                Rect::new(0.0, 0.0, w, h)
            }
        };
    }
    if *reference == TransformBox::ViewBox {
        // about the origin of the user space, wherever the `viewBox` begins
        return Some(Rect::from_origin_size((0.0, 0.0), viewport.size()));
    }
    let cx = Cx::plain(builder.metrics(viewport));
    let parent = builder.own_style(doc.nodes[whole].parent?)?;
    let item = builder.element(whole, &parent, &cx)?;
    if whole != node {
        let part = find(
            std::slice::from_ref(&item),
            Affine::IDENTITY,
            node,
            &[&[node], &around[..]].concat(),
        );
        return Some(part.map_or(Rect::ZERO, |(rect, _)| rect));
    }
    let found = match reference {
        TransformBox::StrokeBox | TransformBox::BorderBox => item.kind.stroke_box(item.bounds),
        _ => item.box_for_scripts(doc),
    };
    Some(found.unwrap_or(Rect::ZERO))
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
