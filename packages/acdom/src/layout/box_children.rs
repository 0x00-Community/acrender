//! acrender: the children of a node that make its boxes. Beside those of the tree there are the first
//! letters taken out of texts (`layout::first_letter`), each before its text, and the boxes that go
//! with scroll containers (`layout::scroll_parts`), before and after theirs.
use crate::traits::node_id::NodeId;
use crate::{Node, NodeTree};

/// See [`Node::box_children`]
#[derive(Clone)]
pub(crate) enum BoxChildren<'a> {
    /// Those of the tree alone
    Own(std::iter::Copied<std::slice::Iter<'a, NodeId>>),
    WithOthers(std::vec::IntoIter<NodeId>),
}

impl Iterator for BoxChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        match self {
            BoxChildren::Own(children) => children.next(),
            BoxChildren::WithOthers(boxes) => boxes.next(),
        }
    }
}

impl DoubleEndedIterator for BoxChildren<'_> {
    fn next_back(&mut self) -> Option<NodeId> {
        match self {
            BoxChildren::Own(children) => children.next_back(),
            BoxChildren::WithOthers(boxes) => boxes.next_back(),
        }
    }
}

impl Node {
    /// Its children and the boxes beside them, in order
    pub(crate) fn box_children(&self) -> BoxChildren<'_> {
        let nodes = self.tree();
        if !nodes.has_boxes_beside() {
            return BoxChildren::Own(self.children.iter().copied());
        }
        let [before, after] = nodes.beside_all_in(self.id);
        let mut boxes = before;
        for &child in &self.children {
            nodes.put_with_beside(self.id, child, &mut boxes);
        }
        boxes.extend(after);
        BoxChildren::WithOthers(boxes.into_iter())
    }
}

impl NodeTree {
    /// Whether there are any boxes beside those of the tree
    pub(crate) fn has_boxes_beside(&self) -> bool {
        self.has_first_letters() || self.has_scroll_parts()
    }

    /// Adds `child`, one of the children of `of`, and what is beside it to `boxes`, in order
    pub(crate) fn put_with_beside(&self, of: NodeId, child: NodeId, boxes: &mut Vec<NodeId>) {
        // (an anonymous box has the children of another node in it, with what is beside them)
        if self.get(child).and_then(|child| child.parent) != Some(of) {
            boxes.push(child);
            return;
        }
        boxes.extend(self.first_letter_in(child).map(|(letter, _)| letter));
        let [before, after] = self.scroll_parts_beside(child);
        boxes.extend(before);
        boxes.push(child);
        boxes.extend(after);
    }
}
