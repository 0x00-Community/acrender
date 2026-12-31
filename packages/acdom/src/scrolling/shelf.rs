//! acrender: where the elements that are no scrollers for now had been scrolled to. A panel that is
//! hidden (`display: none`) and shown again, or whose `overflow` is `visible` for a while, comes
//! back as it was, as in Chrome; one that is taken out of the document starts anew.

use super::ScrollTarget;
use crate::BaseDocument;
use crate::maps::HashMap;
use crate::traits::node_id::NodeId;
use crate::util::Point;

#[derive(Default)]
pub(crate) struct ScrollShelf {
    offsets: HashMap<NodeId, Point<f64>>,
    /// The elements whose offset went away or came back since `take_shelved_scrollers`
    changed: Vec<NodeId>,
}

impl ScrollShelf {
    pub(crate) fn dropped(&mut self, node: NodeId) {
        self.offsets.remove(&node);
    }
}

impl BaseDocument {
    /// The elements whose scroll offset changed because they stopped being scrollers or are ones
    /// again, or were taken out of the document, since the last call: no `scroll` event is for that
    pub fn take_shelved_scrollers(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.scroll_shelf.changed)
    }

    /// After a layout: puts away the offsets of what is no scroller any more, and puts back those of
    /// what is one again; whether there were any
    pub(super) fn shelve_scroll_offsets(&mut self) -> bool {
        let scrolls = |id: &NodeId| self.is_scroll_container_of_parts(*id);
        let shelved = self.scroll_shelf.offsets.keys().copied();
        let back: Vec<NodeId> = shelved.filter(scrolls).collect();
        let is_box = |id: &NodeId| self.text_field_scroll(*id).is_none();
        let scrolled = self.scrolled_nodes.iter().copied().filter(is_box);
        let gone: Vec<NodeId> = scrolled.filter(|id| !scrolls(id)).collect();
        for &id in &gone {
            self.scrolled_nodes.remove(&id);
            if let Some(node) = self.nodes.get_mut(id) {
                let offset = std::mem::replace(node.scroll_offset_mut(), Point::ZERO);
                self.scroll_shelf.offsets.insert(id, offset);
                self.scroll_shelf.changed.push(id);
            }
        }
        for &id in &back {
            let offset = self.scroll_shelf.offsets.remove(&id);
            if let (Some(node), Some(offset)) = (self.nodes.get_mut(id), offset) {
                *node.scroll_offset_mut() = offset;
                self.scrolled_nodes.insert(id);
                self.scroll_shelf.changed.push(id);
            }
        }
        !gone.is_empty() || !back.is_empty()
    }

    /// `node`, which is to go to another place in the document, and all in it start anew
    pub(crate) fn scrollers_moved(&mut self, node: NodeId) {
        if !self.scrolled_nodes.is_empty() || !self.scroll_shelf.offsets.is_empty() {
            self.visit_with_shadows(node, |node, doc| doc.scroller_removed(node));
        }
    }

    pub(crate) fn scroller_removed(&mut self, node: NodeId) {
        let shelved = self.scroll_shelf.offsets.remove(&node).is_some();
        if self.text_field_scroll(node).is_none() && self.scrolled_nodes.remove(&node) {
            *self.nodes[node].scroll_offset_mut() = Point::ZERO;
            self.scroll_anchors.scrolled(ScrollTarget::Node(node));
        } else if !shelved {
            return;
        }
        self.scroll_shelf.changed.push(node);
    }
}

#[cfg(test)]
mod tests {
    use crate::{BaseDocument, DocumentConfig, test_html::load};

    #[test]
    fn a_scroller_that_is_none_for_a_while_comes_back_as_it_was() {
        let html = "<style>.s { width: 100px; height: 100px; overflow: auto } i { display: block; height: 600px }
            .none { display: none } .contents { display: contents } .off .s { display: none } .visible { overflow: visible } .short i { height: 150px }</style>
            <div><div class=s><i></i></div></div>";
        let mut doc = load(html, DocumentConfig::default());
        doc.resolve(0.0);
        let find = |doc: &BaseDocument, name: &str| doc.query_selector(name).unwrap().unwrap();
        let (scroller, around) = (find(&doc, ".s"), find(&doc, "div"));
        let set = |doc: &mut BaseDocument, node, class: &str| {
            let name = crate::qual_name!("class");
            doc.mutate().set_attribute(node, name, class);
            doc.resolve(0.0);
        };
        let at = |doc: &BaseDocument| doc.nodes[scroller].scroll_offset().y;
        doc.scroll_node_by(scroller, 0.0, -200.0, |_| ());
        doc.resolve(0.0);
        assert!(doc.take_shelved_scrollers().is_empty());
        for (node, class) in [
            (scroller, "s none"),
            (scroller, "s visible"),
            (around, "off"),
        ] {
            set(&mut doc, node, class);
            assert_eq!(at(&doc), 0.0, "{class}");
            assert_eq!(doc.take_shelved_scrollers(), [scroller], "{class}");
            set(&mut doc, node, if node == scroller { "s" } else { "" });
            assert_eq!(at(&doc), 200.0, "{class}");
            assert_eq!(doc.take_shelved_scrollers(), [scroller], "{class}");
        }
        set(&mut doc, scroller, "s none");
        set(&mut doc, scroller, "s short");
        assert_eq!(at(&doc), 50.0, "as far as it still goes");
        set(&mut doc, scroller, "s none");
        doc.mutate().remove_node(scroller);
        doc.mutate().append_children(around, &[scroller]);
        set(&mut doc, scroller, "s");
        assert_eq!(at(&doc), 0.0, "taken out it starts anew");
        for _ in 0..2 {
            doc.scroll_node_by(scroller, 0.0, -200.0, |_| ());
            doc.resolve(0.0);
            assert_eq!(at(&doc), 200.0);
            doc.mutate().remove_node(scroller);
            doc.mutate().append_children(around, &[scroller]);
            doc.resolve(0.0);
            assert_eq!(at(&doc), 0.0);
        }
        for kept in [true, false] {
            doc.scroll_node_by(scroller, 0.0, -200.0, |_| ());
            let mut mutator = doc.mutate();
            if kept {
                mutator.keep_state();
            }
            mutator.append_children(around, &[scroller]);
            drop(mutator);
            doc.resolve(0.0);
            assert_eq!(at(&doc), if kept { 200.0 } else { 0.0 });
        }
        doc.scroll_node_by(scroller, 0.0, -200.0, |_| ());
        set(&mut doc, scroller, "s contents");
        set(&mut doc, scroller, "s");
        assert_eq!(at(&doc), 200.0);
    }
}
