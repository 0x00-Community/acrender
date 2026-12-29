//! acrender: what `@container scroll-state(…)` asks (css-conditional-5): which ways a container can
//! be scrolled, which way it last was, where it sticks and whether its scroller is snapped to it.
//! It is taken after a layout and answers every restyle until it is taken again, so that a style
//! that changes it is not asked again within the same one.

use std::collections::{HashMap, HashSet};

use acss::{ComputedStyle, Edges, ScrollState};

use super::ScrollTarget;
use super::geometry::along;
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// The least of an axis that is left to scroll to, in px
const LEAST: f64 = 0.5;

#[derive(Default)]
pub(crate) struct ScrollStates {
    /// The elements with `container-type: scroll-state`
    containers: HashSet<NodeId>,
    /// What they are told; not those of whom nothing is true
    taken: HashMap<NodeId, ScrollState>,
    /// The way each scroller last went in each axis, by a scroll of some distance (`scrollBy`, the
    /// wheel, a key), not by one to a place
    ways: HashMap<ScrollTarget, [Option<bool>; 2]>,
    /// Whether what they are told is not what is so any more: another frame takes it
    pub(crate) behind: bool,
}

impl ScrollStates {
    pub(crate) fn styled(&mut self, node: NodeId, style: Option<&ComputedStyle>) {
        match style.is_some_and(|style| style.groups.container_type().scroll_state) {
            true => self.containers.insert(node),
            false => !self.containers.is_empty() && self.containers.remove(&node),
        };
    }

    pub(crate) fn removed(&mut self, node: NodeId) {
        self.containers.remove(&node);
        self.taken.remove(&node);
        self.ways.remove(&ScrollTarget::Node(node));
    }

    /// `scroller` was scrolled from `from` by some distance, to `to`
    pub(crate) fn went(&mut self, scroller: ScrollTarget, from: Point<f64>, to: Point<f64>) {
        for axis in [0, 1] {
            let by = along(to, axis) - along(from, axis);
            if by != 0.0 {
                self.ways.entry(scroller).or_default()[axis] = Some(by > 0.0);
            }
        }
    }

    pub(crate) fn of(&self, node: NodeId) -> ScrollState {
        self.taken.get(&node).copied().unwrap_or_default()
    }
}

impl BaseDocument {
    /// Takes what is so now; whether any container has to be asked again
    pub(crate) fn take_scroll_states(&mut self) -> bool {
        self.scroll_states.behind = false;
        self.take_marker_states() | self.take_container_states()
    }

    fn take_container_states(&mut self) -> bool {
        let now = self.scroll_states_now();
        if now == self.scroll_states.taken {
            return false;
        }
        self.scroll_states.taken = now;
        self.acss
            .engine
            .borrow_mut()
            .containers_changed(&crate::acss_sync::Facts(self))
    }

    /// After a frame: what it moved itself (what snaps after a layout) is taken with the next one.
    /// Not twice in a row, for a style that undoes what it asked for would never end
    pub(crate) fn note_late_scroll_states(&mut self, was_behind: bool) {
        self.scroll_states.behind = !was_behind
            && (self.scroll_states_now() != self.scroll_states.taken
                || self.marker_states_are_behind());
    }

    fn scroll_states_now(&self) -> HashMap<NodeId, ScrollState> {
        if self.scroll_states.containers.is_empty() {
            return HashMap::new();
        }
        let snapped = self.snapped_now();
        self.scroll_states
            .containers
            .iter()
            .map(|&id| (id, self.scroll_state_of(id, &snapped)))
            .filter(|(_, state)| *state != ScrollState::default())
            .collect()
    }

    fn scroll_state_of(&self, id: NodeId, snapped: &[HashSet<NodeId>; 2]) -> ScrollState {
        let shown = self.nodes.get(id).filter(|node| {
            node.flags.is_in_document()
                && node.style().is_some_and(|style| !style.is_display_none())
        });
        let Some(node) = shown else {
            return ScrollState::default();
        };
        let target = self.canonical_scroll_target(ScrollTarget::Node(id));
        let (at, range) = self.scroll_state(target, false);
        let scrolls = target == ScrollTarget::Viewport || node.is_scroll_container();
        let ways = self.scroll_states.ways.get(&target).filter(|_| scrolls);
        let [x, y] = ways.copied().unwrap_or_default();
        let sticks = self.own_sticky_offset(id);
        ScrollState {
            scrollable: Edges {
                top: at.y - range.min.y >= LEAST,
                right: range.max.x - at.x >= LEAST,
                bottom: range.max.y - at.y >= LEAST,
                left: at.x - range.min.x >= LEAST,
            },
            scrolled: Edges {
                top: y == Some(false),
                right: x == Some(true),
                bottom: y == Some(true),
                left: x == Some(false),
            },
            stuck: Edges {
                top: sticks.y > 0.0,
                right: sticks.x < 0.0,
                bottom: sticks.y < 0.0,
                left: sticks.x > 0.0,
            },
            snapped: [snapped[0].contains(&id), snapped[1].contains(&id)],
        }
    }
}
