//! acrender: flex containers, whose items with `auto` margins Taffy centres (or puts at the end)
//! in a line they are too large for too, where they would start before the line does. css-flexbox-1
//! §9.6 has such margins zero and the item at the start of the line, so that all of it can be
//! scrolled to: a dialog with `margin: auto` in a window it does not fit starts at the window's top.
use taffy::{
    AbsoluteAxis, CoreStyle as _, FlexDirection, FlexboxContainerStyle as _, LayoutInput,
    LayoutOutput, LayoutPartialTree as _, NodeId, RunMode, compute_flexbox_layout,
};

use super::{LayoutPassState, dom_node_id};

impl LayoutPassState<'_> {
    pub(crate) fn compute_flex_layout(
        &mut self,
        node_id: NodeId,
        inputs: LayoutInput,
    ) -> LayoutOutput {
        if inputs.run_mode != RunMode::PerformLayout {
            return compute_flexbox_layout(self, node_id, inputs);
        }
        if !self.doc.too_large_across.is_empty() {
            let doc = &mut *self.doc;
            let children = doc.nodes[dom_node_id(node_id)].layout_children.borrow();
            for child in children.as_deref().unwrap_or_default() {
                doc.too_large_across.remove(child);
            }
        }
        let output = compute_flexbox_layout(self, node_id, inputs);
        let across = match self.get_core_container_style(node_id).flex_direction() {
            FlexDirection::Row | FlexDirection::RowReverse => AbsoluteAxis::Vertical,
            FlexDirection::Column | FlexDirection::ColumnReverse => AbsoluteAxis::Horizontal,
        };
        let children = self.nodes[dom_node_id(node_id)].layout_children.borrow();
        let too_large = children.as_deref().unwrap_or_default().iter().copied();
        let too_large = too_large.filter(|&child| {
            let node = &self.nodes[child];
            if node.is_out_of_flow() {
                return false;
            }
            let used = node.unrounded_layout().margin;
            let margin = self.child_layout_style(node).margin();
            // Only a margin worked out in too small a line is negative and `auto`
            match across {
                AbsoluteAxis::Vertical => {
                    (margin.top.is_auto() && used.top < 0.0)
                        || (margin.bottom.is_auto() && used.bottom < 0.0)
                }
                AbsoluteAxis::Horizontal => {
                    (margin.left.is_auto() && used.left < 0.0)
                        || (margin.right.is_auto() && used.right < 0.0)
                }
            }
        });
        let too_large: Vec<_> = too_large.map(|child| (child, across)).collect();
        drop(children);
        if too_large.is_empty() {
            return output;
        }
        self.doc.too_large_across.extend(too_large);
        compute_flexbox_layout(self, node_id, inputs)
    }
}
