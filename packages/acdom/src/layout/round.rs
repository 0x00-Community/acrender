//! acrender: rounding every laid-out box into its `final_layout`, the box as painted and hit.
//!
//! The box's outer edges are rounded in page coordinates and every inner edge is rounded relative to
//! them, so adjacent boxes never gain gaps or overlaps (as `taffy::round_layout` does, which this
//! replaces in every build). With the `writing-mode` feature each `unrounded_layout`, written by the
//! placing algorithm in its own writing mode, is first converted to physical coordinates
//! (see `layout::writing_mode`).

use super::LayoutPassState;
use crate::dom_node_id;
use taffy::{Layout, NodeId, Point, RoundTree, Size, TraversePartialTree};

/// The box that places a box's layout: the writing mode its algorithm runs in and its physical
/// size, in which the placed layout is written (nothing without the `writing-mode` feature)
#[derive(Clone, Copy)]
struct Placer {
    #[cfg(feature = "writing-mode")]
    wm: acss_taffy::Frame,
    #[cfg(feature = "writing-mode")]
    size: Size<f32>,
}

/// How lengths in CSS px are rounded into `final_layout`
#[derive(Clone, Copy)]
pub(crate) struct Snap;

impl Snap {
    /// `v` rounded to a whole pixel
    pub(crate) fn round(self, v: f32) -> f32 {
        v.round()
    }
}

impl LayoutPassState<'_> {
    /// Round the `unrounded_layout` of `root` and every box below it into `final_layout` (see the
    /// module docs)
    pub(crate) fn round_layout(&mut self, root: NodeId) {
        let snap = Snap;
        let placer = self.root_placer(root);
        self.round_inner(root, placer, snap, Point::ZERO, Point::ZERO);
    }

    fn round_inner(
        &mut self,
        node_id: NodeId,
        placer: Placer,
        snap: Snap,
        parent_pos: Point<f32>,
        rounded_parent_pos: Point<f32>,
    ) {
        let (pos, rounded_pos, size) =
            self.round_one(node_id, placer, snap, parent_pos, rounded_parent_pos);
        let placer = self.placer_of(node_id, size);
        for index in 0..self.child_count(node_id) {
            let child = self.get_child_id(node_id, index);
            if !self.is_out_of_flow(child) {
                self.round_inner(child, placer, snap, pos, rounded_pos);
            }
        }
        for index in 0..self.hoisted_child_count(node_id) {
            let child = self.get_hoisted_child_id(node_id, index);
            self.round_inner(child, placer, snap, pos, rounded_pos);
        }
        // acrender: a table's rows and row groups are not among its layout children, but have a box
        // placed in its border box as the cells are (`TableContext::part_layouts`)
        let parts: Vec<NodeId> = match &self.nodes[dom_node_id(node_id)]
            .element_data()
            .map(|e| &e.special_data)
        {
            Some(crate::node::SpecialElementData::TableRoot(table)) => {
                table.parts().map(crate::taffy_node_id).collect()
            }
            _ => Vec::new(),
        };
        for part in parts {
            if self.nodes.contains_key(dom_node_id(part)) {
                self.round_one(part, placer, snap, pos, rounded_pos);
            }
        }
    }

    /// Round the `unrounded_layout` of `node_id` into its `final_layout`; its position in the page,
    /// unrounded and rounded, and its physical size, for its children
    fn round_one(
        &mut self,
        node_id: NodeId,
        placer: Placer,
        snap: Snap,
        parent_pos: Point<f32>,
        rounded_parent_pos: Point<f32>,
    ) -> (Point<f32>, Point<f32>, Size<f32>) {
        let unrounded = self.physical_unrounded_layout(node_id, placer);

        let pos = Point {
            x: parent_pos.x + unrounded.location.x,
            y: parent_pos.y + unrounded.location.y,
        };
        let size = unrounded.size;
        let rounded_pos = Point {
            x: snap.round(pos.x),
            y: snap.round(pos.y),
        };
        let rounded_end = Point {
            x: snap.round(pos.x + size.width),
            y: snap.round(pos.y + size.height),
        };
        let from_left = |v: f32| snap.round(pos.x + v) - rounded_pos.x;
        let from_top = |v: f32| snap.round(pos.y + v) - rounded_pos.y;
        let from_right = |v: f32| rounded_end.x - snap.round(pos.x + size.width - v);
        let from_bottom = |v: f32| rounded_end.y - snap.round(pos.y + size.height - v);

        let mut layout = unrounded;
        layout.location = Point {
            x: rounded_pos.x - rounded_parent_pos.x,
            y: rounded_pos.y - rounded_parent_pos.y,
        };
        layout.size = Size {
            width: rounded_end.x - rounded_pos.x,
            height: rounded_end.y - rounded_pos.y,
        };
        layout.scrollbar_size = unrounded.scrollbar_size.map(|v| snap.round(v));
        layout.border = taffy::Rect {
            left: from_left(unrounded.border.left),
            right: from_right(unrounded.border.right),
            top: from_top(unrounded.border.top),
            bottom: from_bottom(unrounded.border.bottom),
        };
        layout.padding = taffy::Rect {
            left: from_left(unrounded.padding.left),
            right: from_right(unrounded.padding.right),
            top: from_top(unrounded.padding.top),
            bottom: from_bottom(unrounded.padding.bottom),
        };
        let overflow = unrounded.scrollable_overflow_rect;
        layout.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            taffy::Rect {
                left: from_left(overflow.left()),
                right: from_left(overflow.right()),
                top: from_top(overflow.top()),
                bottom: from_top(overflow.bottom()),
            },
            overflow.is_reversed(),
        );

        // acrender: `unrounded_layout` is left as the placer wrote it: Taffy's cache may skip placing
        // this node again on a later layout, and only `final_layout` is read downstream
        self.set_final_layout(node_id, &layout);
        (pos, rounded_pos, size)
    }

    /// The box placing the root: the viewport, in the writing mode the root's algorithm runs in
    fn root_placer(&self, root: NodeId) -> Placer {
        #[cfg(feature = "writing-mode")]
        {
            let (width, height) = self.css_viewport_size();
            Placer {
                wm: self.layout_wm_of(dom_node_id(root)),
                size: Size { width, height },
            }
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = root;
            Placer {}
        }
    }

    /// `node_id` as the placer of its children, of physical size `size`; with the `writing-mode`
    /// feature this records the writing mode its algorithm ran in, for CSSOM geometry
    fn placer_of(&mut self, node_id: NodeId, size: Size<f32>) -> Placer {
        #[cfg(feature = "writing-mode")]
        {
            let wm = self.layout_wm_of(dom_node_id(node_id));
            self.node_from_id_mut(node_id)
                .layout_data_mut()
                .writing_mode = wm;
            Placer { wm, size }
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = (node_id, size);
            Placer {}
        }
    }

    /// `node_id`'s `unrounded_layout` in physical coordinates
    fn physical_unrounded_layout(&self, node_id: NodeId, placer: Placer) -> Layout {
        let layout = self.get_unrounded_layout(node_id);
        #[cfg(feature = "writing-mode")]
        let layout = super::writing_mode::physical_layout(layout, placer.wm, placer.size);
        #[cfg(not(feature = "writing-mode"))]
        let _ = placer;
        layout
    }
}
