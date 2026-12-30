//! acrender: which nodes of an inline root's lines sit on the baseline of the inline elements they
//! are in. A box whose `vertical-align` is not `baseline` moves itself and what it holds off its
//! parent's baseline (a `<sup>`, `vertical-align: 10px`), so a run in it tells nothing of where
//! the baseline of an element around it is. getClientRects (acdom) and the pieces of an inline
//! element's background (acrender) both place an element's piece of a line about its baseline
//! there, from what on the line tells it

use std::collections::HashMap;

use super::Node;
use crate::NodeId;

/// Whether the node's box moves off its parent's baseline (`vertical-align` other than `baseline`)
pub(crate) fn shifts_off_baseline(node: &Node) -> bool {
    node.style().is_some_and(|style| {
        crate::acss_to_parley::vertical_align(style, 1.0) != parley::VerticalAlign::BASELINE
    })
}

/// acrender: where a node is among the boxes of its inline root's lines, as far as baselines go:
/// how deep below the root, and how deep the nearest box at or above it that shifts off its
/// parent's baseline is
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BaselinePlace {
    depth: u32,
    shifted: Option<u32>,
}

impl BaselinePlace {
    /// Whether this node, in `element` (or `element` itself), sits on `element`'s baseline: no
    /// box from it up to `element` (not included) shifts off its parent's
    pub fn on_baseline_of(self, element: BaselinePlace) -> bool {
        self.shifted.is_none_or(|at| at <= element.depth)
    }

    /// Whether this node sits on its inline root's baseline: no box from it up to the root shifts
    /// off its parent's. An element's baseline on a line is then the line's
    pub fn on_root_baseline(self) -> bool {
        self.shifted.is_none()
    }

    /// How deep below the inline root the node is (an element right in it: 1). A node on the
    /// baseline of an element ([`on_baseline_of`](Self::on_baseline_of)) is on that of any
    /// element as deep or deeper
    pub fn depth(self) -> u32 {
        self.depth
    }
}

/// acrender: the [`BaselinePlace`]s of the nodes in one inline root's lines, looked up the tree
/// once per node: nested spans cost one step each, not one walk each
pub struct BaselineChains<'a> {
    root: &'a Node,
    found: HashMap<NodeId, BaselinePlace>,
}

impl<'a> BaselineChains<'a> {
    /// For the lines of `root`, an inline root
    pub fn new(root: &'a Node) -> Self {
        Self {
            root,
            found: HashMap::new(),
        }
    }

    /// Where `id` is among the boxes of the root's lines
    pub fn place(&mut self, id: NodeId) -> BaselinePlace {
        if let Some(&found) = self.found.get(&id) {
            return found;
        }
        // up to the root (or the block an anonymous root is in), or to a node already looked at
        let mut path = Vec::new();
        let mut base = BaselinePlace {
            depth: 0,
            shifted: None,
        };
        let mut at = Some(id);
        while let Some(current) = at {
            if let Some(&found) = self.found.get(&current) {
                base = found;
                break;
            }
            let node = self.root.with(current);
            let in_line = node.is_text_node()
                || node.is_non_atomic_inline()
                || node
                    .display_style()
                    .is_some_and(|display| display.is_contents());
            // (an inline block or an image is in the lines, what is in it is not)
            if current == self.root.id || !(in_line || current == id) {
                break;
            }
            path.push(current);
            at = node.parent;
        }
        for &current in path.iter().rev() {
            let depth = base.depth + 1;
            let shifted = match shifts_off_baseline(self.root.with(current)) {
                true => Some(depth),
                false => base.shifted,
            };
            base = BaselinePlace { depth, shifted };
            self.found.insert(current, base);
        }
        base
    }
}
