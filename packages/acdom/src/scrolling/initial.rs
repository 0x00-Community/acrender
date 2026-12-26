//! acrender: `scroll-initial-target` (css-scroll-snap-2): a scroller nothing has scrolled yet shows
//! the first element in it that asks for it.

use std::collections::HashSet;

use acss::ComputedStyle;
use acss::properties::keywords::ScrollInitialTarget;
use acss::values::scroll::SnapAlign;

use super::ScrollTarget;
use super::geometry::Span;
use super::snap::aligned_at;
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// The elements scrollers start at
#[derive(Default)]
pub(crate) struct InitialScrolls {
    targets: HashSet<NodeId>,
    /// The scrollers a script or a user scrolled: they stay where they are
    scrolled: HashSet<ScrollTarget>,
}

impl InitialScrolls {
    /// Takes note of whether scrollers start at `node`; one that is not shown starts anew
    pub(crate) fn styled(&mut self, node: NodeId, style: Option<&ComputedStyle>) {
        let shown = style.filter(|style| !style.is_display_none());
        if shown.is_none() {
            self.scrolled.remove(&ScrollTarget::Node(node));
        }
        match shown.is_some_and(|style| {
            *style.groups.scroll_initial_target() == ScrollInitialTarget::Nearest
        }) {
            true => self.targets.insert(node),
            false => self.targets.remove(&node),
        };
    }

    pub(crate) fn removed(&mut self, node: NodeId) {
        self.targets.remove(&node);
        self.scrolled.remove(&ScrollTarget::Node(node));
    }

    /// A script or a user scrolls `scroller`
    pub(crate) fn scrolled(&mut self, scroller: ScrollTarget) {
        self.scrolled.insert(scroller);
    }
}

impl BaseDocument {
    /// After a layout: every scroller nothing has scrolled goes to where the first target in it is
    pub(crate) fn scroll_to_initial_targets(&mut self) {
        if self.initial_scrolls.targets.is_empty() {
            return;
        }
        let shown = |id: &NodeId| {
            self.nodes.get(*id).is_some_and(|node| {
                node.flags.is_in_document()
                    && node.style().is_some_and(|style| !style.is_display_none())
            })
        };
        let targets = self.initial_scrolls.targets.iter().copied();
        let mut targets: Vec<NodeId> = targets.filter(shown).collect();
        targets.sort_by(|a, b| self.compare_document_order(*a, *b));
        let mut done: HashSet<ScrollTarget> = HashSet::new();
        for node in targets {
            let Some(scroller) = self.scroller_of(node) else {
                continue;
            };
            let scroller = self.canonical_scroll_target(scroller);
            if self.initial_scrolls.scrolled.contains(&scroller) || !done.insert(scroller) {
                continue;
            }
            let Some(at) = self.initial_offset(node, scroller) else {
                continue;
            };
            let (current, range) = self.scroll_state(scroller, true);
            let at = range.clamp(at);
            if at != current {
                self.move_scroller(scroller, at);
            }
        }
    }

    /// The offset of `scroller` that shows `node` as its `scroll-snap-align` says, from its start
    /// when it says nothing
    fn initial_offset(&self, node: NodeId, scroller: ScrollTarget) -> Option<Point<f64>> {
        let area = self.scroll_area(node, scroller)?;
        let align = *self.nodes.get(node)?.style()?.groups.scroll_snap_align();
        let (flow, region) = (self.flow_of(scroller), self.scroll_region(scroller));
        let at = |axis: usize| {
            let (align, reversed) = match axis == flow.block {
                true => (align.block, flow.block_reversed),
                false => (align.inline, flow.inline_reversed),
            };
            let align = match align {
                SnapAlign::None => SnapAlign::Start,
                align => align,
            };
            aligned_at(
                align,
                reversed,
                Span::of(area, axis),
                Span::of(region, axis),
            )
        };
        Some(Point {
            x: at(0)?,
            y: at(1)?,
        })
    }
}
