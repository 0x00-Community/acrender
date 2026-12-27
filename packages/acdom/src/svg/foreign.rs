//! `<foreignObject>`: a box of CSS among the shapes. The document lays it out once, for the first
//! place the tree shows it; a copy (`<use>`, a pattern, a mask) paints the same box again

use std::collections::HashSet;
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{PointerEvents, Visibility};
use acss::values::length::SizeOf;
use kurbo::{Affine, Rect, Size};
use markup5ever::ns;

use super::build::{Builder, Cx, Drawn, invertible};
use super::units::Along;
use super::{Item, Kind};
use crate::{BaseDocument, NodeId};

/// A `<foreignObject>` in the tree
#[derive(Debug)]
pub struct Foreign {
    /// of its box, in CSS px (zoomed)
    pub size: (f32, f32),
    /// from its box, in CSS px (zoomed) from its top left corner, to its user space
    pub transform: Affine,
    /// this is the place it is laid out for
    pub placed: bool,
    pub visible: bool,
    pub pointer_events: PointerEvents,
}

/// What a `<foreignObject>` is laid out as
#[derive(Debug, Clone, Copy)]
pub(crate) struct Placement {
    pub node: NodeId,
    /// of its box, in CSS px (zoomed)
    pub size: (f32, f32),
    /// from its box to the content box of the `<svg>`
    pub transform: Affine,
}

/// The `<foreignObject>`s that the `<svg>` element `svg` lays out: those in it that are not in
/// something hidden, shown by its tree or not
pub(crate) fn laid_out_by(doc: &BaseDocument, svg: NodeId) -> Vec<NodeId> {
    let mut out = Vec::new();
    let mut open: Vec<NodeId> = doc.nodes[svg].children.iter().rev().copied().collect();
    while let Some(id) = open.pop() {
        if !shown(doc, id) {
            continue;
        }
        match doc.nodes[id].is_svg_foreign_object() {
            true => out.push(id),
            false => open.extend(doc.nodes[id].children.iter().rev()),
        }
    }
    out
}

/// Whether `node` is an SVG element that is not `display: none`
fn shown(doc: &BaseDocument, node: NodeId) -> bool {
    let node = &doc.nodes[node];
    node.element_data().is_some_and(|e| e.name.ns == ns!(svg))
        && node.style().is_some_and(|style| !style.is_display_none())
}

impl Builder<'_> {
    /// The `<foreignObject>` element `node`; none when it is not among the boxes of this `<svg>`
    #[inline(never)]
    pub(super) fn foreign(
        &mut self,
        node: NodeId,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        if !self.lays_out(node) {
            return None;
        }
        let groups = &style.groups;
        let (vw, vh) = cx.metrics.viewport;
        let side = |size: &acss::values::length::ComputedSize, basis: f64| match size {
            SizeOf::Lp(value) => f64::from(value.resolve(basis as f32)).max(0.0),
            _ => 0.0,
        };
        let size = Size::new(side(groups.width(), vw), side(groups.height(), vh));
        let origin = (
            f64::from(groups.x().resolve(cx.metrics.basis(Along::X) as f32)),
            f64::from(groups.y().resolve(cx.metrics.basis(Along::Y) as f32)),
        );
        let zoom = f64::from(style.effective_zoom());
        let transform = Affine::translate(origin) * Affine::scale(1.0 / zoom);
        if !size.is_finite() || !invertible(transform) {
            return None;
        }
        let box_size = ((size.width * zoom) as f32, (size.height * zoom) as f32);
        self.foreign.push(Placement {
            node,
            size: box_size,
            transform: cx.ctm * transform,
        });
        let area = Rect::from_origin_size(origin, size);
        Some(Drawn {
            bounds: Some(area),
            ink: Some(area),
            kind: Kind::Foreign(Foreign {
                size: box_size,
                transform,
                placed: false,
                visible: *groups.visibility() == Visibility::Visible,
                pointer_events: crate::node::pointer_events(style),
            }),
        })
    }

    /// Whether `node` is among the [`laid_out_by`] of the `<svg>` the tree is of
    fn lays_out(&self, node: NodeId) -> bool {
        let Some(root) = self.root.filter(|_| !self.is_abroad()) else {
            return false;
        };
        let mut around = Some(node);
        while let Some(id) = around {
            if id == root {
                return true;
            }
            let foreign = id != node && self.doc.nodes[id].is_svg_foreign_object();
            if foreign || !shown(self.doc, id) {
                return false;
            }
            around = self.doc.nodes[id].parent;
        }
        false
    }

    /// Where the `<foreignObject>`s built are laid out: each at the first place in `items` that is
    /// not in a pattern, mask or marker, which is marked, or else where it was first built
    pub(super) fn placements(&mut self, items: &mut [Item], at: Affine) -> Vec<Placement> {
        let built = std::mem::take(&mut self.foreign);
        if built.is_empty() {
            return built;
        }
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        mark(items, at, &mut seen, &mut out);
        out.extend(built.into_iter().filter(|b| seen.insert(b.node)));
        out
    }
}

/// Marks the first place of each `<foreignObject>` in `items`, whose coordinates `at` maps to the
/// content box, and notes it in `places`
fn mark(items: &mut [Item], at: Affine, seen: &mut HashSet<NodeId>, places: &mut Vec<Placement>) {
    for item in items {
        let own = at * item.transform;
        match &mut item.kind {
            Kind::Foreign(foreign) if seen.insert(item.node) => {
                foreign.placed = true;
                places.push(Placement {
                    node: item.node,
                    size: foreign.size,
                    transform: own * foreign.transform,
                });
            }
            Kind::Group(group) => crate::with_stack(|| {
                mark(&mut group.items, own * group.transform, seen, places);
            }),
            _ => {}
        }
    }
}
