//! acrender: which scrollers a page is to be told of, as Chrome tells: each one that was scrolled,
//! even if it is back where it was, in the order they were first scrolled in; then each one that a
//! layout left somewhere else, in the order of the document.

use super::ScrollTarget;
use crate::BaseDocument;
use crate::maps::{HashMap, HashSet};
use crate::traits::node_id::NodeId;
use crate::util::Point;

#[derive(Default)]
pub(crate) struct ScrollNews {
    scrolled: Vec<ScrollTarget>,
    known: HashSet<ScrollTarget>,
    /// Where the layouts found what they moved
    laid: HashMap<ScrollTarget, Point<f64>>,
}

impl ScrollNews {
    pub(crate) fn scrolled(&mut self, target: ScrollTarget) {
        if self.known.insert(target) {
            self.scrolled.push(target);
        }
    }

    pub(crate) fn laid(&mut self, target: ScrollTarget, from: Point<f64>) {
        self.laid.entry(target).or_insert(from);
    }

    /// `node` starts anew: what the layouts did to it is of no interest
    pub(crate) fn started_anew(&mut self, node: NodeId) {
        self.laid.remove(&ScrollTarget::Node(node));
    }
}

impl BaseDocument {
    /// Whether `take_scrolled` has something to give
    pub fn has_scrolled(&self) -> bool {
        let news = &self.scroll_news;
        news.scrolled.iter().any(|target| self.is_shown(*target))
            || news
                .laid
                .iter()
                .any(|(target, from)| self.is_off(*target, *from))
    }

    fn is_shown(&self, target: ScrollTarget) -> bool {
        match target {
            ScrollTarget::Node(id) => {
                let id = self.scroll_part(id).map_or(id, |(element, _)| element);
                let node = self.nodes.get(id);
                node.is_some_and(|node| node.flags.is_in_document())
            }
            ScrollTarget::Viewport => true,
        }
    }

    fn is_off(&self, target: ScrollTarget, from: Point<f64>) -> bool {
        self.is_shown(target) && self.scroll_state(target, true).0 != from
    }

    /// The scrollers that `scroll` events are for since the last call; the root element stands for
    /// the viewport. A box that comes back as it was is not among them (`shelf`)
    pub fn take_scrolled(&mut self) -> Vec<NodeId> {
        let news = std::mem::take(&mut self.scroll_news);
        let mut laid: Vec<ScrollTarget> = news
            .laid
            .into_iter()
            .filter(|(target, from)| !news.known.contains(target) && self.is_off(*target, *from))
            .map(|(target, _)| target)
            .collect();
        laid.sort_by(|a, b| match (a, b) {
            (ScrollTarget::Node(a), ScrollTarget::Node(b)) => self.compare_document_order(*a, *b),
            _ => a.cmp(b),
        });
        let mut told = news.scrolled;
        told.retain(|target| self.is_shown(*target));
        told.extend(laid);
        for &target in &told {
            self.scroll_snap.moved(target);
        }
        told.into_iter()
            .filter_map(|target| self.scroller_node(target))
            .collect()
    }
}
