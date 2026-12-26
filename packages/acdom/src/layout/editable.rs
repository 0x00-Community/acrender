//! The line an editable element without content has room for
//!
//! Browsers give the outermost element of an editable region the height of a line while it holds
//! none (Chrome's `LayoutBlock::HasLineIfEmpty`), so that there is a place to click and a caret to
//! see: an empty `<div contenteditable>` is as tall as one with a word in it. An element inside of
//! the region is not: an empty `<p>` in an editor has no height.

use crate::layout::damage::ALL_DAMAGE;
use crate::layout::replaced::is_replaced_element;
use crate::{BaseDocument, ElementData, NodeId, NodeTree};

/// Whether the node is the outermost element of an editable region and lays out its own content
pub(crate) fn holds_line_when_empty(nodes: &NodeTree, node_id: NodeId) -> bool {
    let own = |id: NodeId| nodes[id].element_data()?.own_editable();
    let element = nodes[node_id].element_data();
    if own(node_id) != Some(true) || element.is_some_and(is_replaced_element) {
        return false;
    }
    let mut at = nodes[node_id].dom_parent();
    while let Some(id) = at {
        if let Some(editable) = own(id) {
            return !editable;
        }
        at = nodes[id].dom_parent();
    }
    true
}

impl BaseDocument {
    /// The element's `contenteditable` changed: which of the elements in it are the outermost of a
    /// region may have too
    pub(crate) fn editable_changed(&mut self, node_id: NodeId) {
        self.visit_with_shadows(node_id, |id, doc| {
            let node = &mut doc.nodes[id];
            let named = |e: &ElementData| e.own_editable().is_some();
            if id == node_id || node.element_data().is_some_and(named) {
                node.insert_damage(ALL_DAMAGE);
            }
        });
    }
}
