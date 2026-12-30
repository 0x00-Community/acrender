//! acrender: the states of what goes with scroll containers (css-overflow-5, `layout::scroll_parts`).
//! A `::scroll-button()` is disabled where its container is at its end. In a group of markers, the
//! `::scroll-marker`s of a `::scroll-marker-group` or the links to parts of the page in an element
//! with `scroll-target-group: auto`, the one of what is shown now is `:target-current`.
//!
//! They are taken after a layout, with what `@container scroll-state()` asks (`scrolling::state`).

use std::collections::{HashMap, HashSet};

use acss::properties::PhysicalSide;
use acss::properties::keywords::ScrollTargetGroup;
use acss::values::scroll::SnapAlign;
use acss::{ComputedStyle, Pseudo, ScrollSide, State};
use markup5ever::local_name;

use super::geometry::{Flow, Span, along};
use super::snap::{Course, SnapAim, aligned_at};
use super::step::page;
use super::{ScrollBehavior, ScrollContainer, ScrollLogicalPosition, ScrollTarget};
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// What is left to scroll in a way in which a button still scrolls, and what a place is off by that
/// is still reached, in px
const LEAST: f64 = 0.5;

/// A pseudo-element of an element, or that itself
type Marked = (NodeId, Option<Pseudo>);

#[derive(Default)]
pub(crate) struct MarkerStates {
    /// The elements with `scroll-target-group: auto`
    link_groups: HashSet<NodeId>,
    /// What each scroller was last scrolled to show, when nothing scrolled it since
    aimed: HashMap<ScrollTarget, NodeId>,
    /// The states that markers and buttons have now
    given: HashMap<Marked, State>,
    /// What the pointer is over, what it holds down and what has the focus
    hovered: Option<NodeId>,
    pressed: Option<NodeId>,
    focused: Option<(NodeId, bool)>,
    /// The container that the one with the focus goes with
    within: Option<NodeId>,
}

/// A marker and what it marks
#[derive(Clone, Copy)]
struct Marker {
    marked: Marked,
    target: NodeId,
}

impl MarkerStates {
    pub(crate) fn styled(&mut self, node: NodeId, style: Option<&ComputedStyle>) {
        let is_group = |style: &ComputedStyle| {
            !style.is_display_none()
                && *style.groups.scroll_target_group() == ScrollTargetGroup::Auto
        };
        match style.is_some_and(is_group) {
            true => self.link_groups.insert(node),
            false => !self.link_groups.is_empty() && self.link_groups.remove(&node),
        };
    }

    pub(crate) fn removed(&mut self, node: NodeId) {
        self.link_groups.remove(&node);
        self.aimed.remove(&ScrollTarget::Node(node));
        self.aimed.retain(|_, target| *target != node);
        self.given.retain(|(of, _), _| *of != node);
        self.within = self.within.filter(|&within| within != node);
    }

    /// `scroller` is scrolled
    pub(crate) fn scrolled(&mut self, scroller: ScrollTarget) {
        self.aimed.remove(&scroller);
    }

    /// `scroller` was scrolled to show `target`
    pub(crate) fn aimed_at(&mut self, scroller: ScrollTarget, target: NodeId) {
        self.aimed.insert(scroller, target);
    }
}

fn state(which: State) -> State {
    let mut state = State::default();
    state.set(which, true);
    state
}

/// The places of targets from the start of what a scroller can show, with those that cannot be
/// reached between those that can, near the ends: `range` is all there is to scroll
fn spread(places: &mut [f64], port: f64, range: f64) {
    if range <= 0.0 {
        return;
    }
    let room = (port / 8.0).min(range / 2.0);
    let first = places.iter().copied().fold(f64::INFINITY, f64::min);
    let last = places.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let from = range - room;
    for place in places {
        if *place < room {
            *place = (*place - first) / (room - first) * room;
        } else if *place > from {
            *place = (*place - from) / (last - from) * room + from;
        }
    }
}

/// The place of what is shown at `at`: the last one reached, or the next when that is closer and
/// less than half of what is shown away
fn shown_at(places: &[f64], at: f64, port: f64) -> f64 {
    let mut sorted = places.to_vec();
    sorted.sort_by(f64::total_cmp);
    sorted.dedup();
    let mut found = None;
    for (index, &place) in sorted.iter().enumerate() {
        let before = index.checked_sub(1).and_then(|before| sorted.get(before));
        let ahead = place - at;
        let is_closer = before.is_some_and(|&before| ahead < at - before);
        if ahead <= LEAST || is_closer && ahead < port / 2.0 {
            found = Some(place);
        }
    }
    found.or(sorted.first().copied()).unwrap_or(0.0)
}

impl BaseDocument {
    fn has_marker_states(&self) -> bool {
        self.has_scroll_parts() || !self.marker_states.link_groups.is_empty()
    }

    /// Takes the states that markers and buttons have now; whether any has another one
    pub(crate) fn take_marker_states(&mut self) -> bool {
        if !self.has_marker_states() && self.marker_states.given.is_empty() {
            return false;
        }
        let now = self.marker_states_now();
        let given = std::mem::take(&mut self.marker_states.given);
        let mut changed = false;
        let mut current = Vec::new();
        {
            let mut engine = self.acss.engine.borrow_mut();
            let all = given.keys().chain(now.keys()).copied();
            for marked in all.collect::<HashSet<Marked>>() {
                let old = given.get(&marked).copied().unwrap_or_default();
                let new = now.get(&marked).copied().unwrap_or_default();
                if old == new {
                    continue;
                }
                changed = true;
                let id = crate::acss_sync::id(marked.0);
                for which in [
                    State::DISABLED,
                    State::TARGET_CURRENT,
                    State::TARGET_BEFORE,
                    State::TARGET_AFTER,
                ] {
                    let on = new.contains(which);
                    if on != old.contains(which) {
                        // (one that is gone has none)
                        let _ = match marked.1 {
                            Some(pseudo) => engine.set_pseudo_state(id, pseudo, which, on),
                            None => engine.set_state(id, which, on),
                        };
                    }
                }
                if new.contains(State::TARGET_CURRENT) {
                    current.push(marked);
                }
            }
        }
        self.marker_states.given = now;
        for marked in current {
            self.show_marker(marked);
        }
        changed
    }

    /// Whether another frame would take other states than those given
    pub(crate) fn marker_states_are_behind(&self) -> bool {
        self.has_marker_states() && self.marker_states_now() != self.marker_states.given
    }

    /// A group that scrolls shows the marker that is the current one
    fn show_marker(&mut self, (element, pseudo): Marked) {
        let Some(marker) = pseudo.and_then(|pseudo| self.scroll_part_of(element, pseudo)) else {
            return;
        };
        let group = self.nodes.get(marker).and_then(|marker| marker.parent);
        let group = group.filter(|&group| {
            let node = self.nodes.get(group);
            node.is_some_and(|node| node.is_scroll_container())
        });
        if group.is_some_and(|group| self.scroller_of(marker) == Some(ScrollTarget::Node(group))) {
            let [block, inline] = self.snap_positions(marker);
            self.scroll_into_view(
                marker,
                ScrollBehavior::Auto,
                block.unwrap_or(ScrollLogicalPosition::Nearest),
                inline.unwrap_or(ScrollLogicalPosition::Nearest),
                ScrollContainer::Nearest,
            );
        }
    }

    fn marker_states_now(&self) -> HashMap<Marked, State> {
        let mut now = HashMap::new();
        for (element, side) in self.scroll_buttons() {
            if !self.button_scrolls(element, side) {
                let button = (element, Some(Pseudo::ScrollButton(side)));
                now.insert(button, state(State::DISABLED));
            }
        }
        for group in self.marker_groups() {
            let marker = |element| Marker {
                marked: (element, Some(Pseudo::ScrollMarker)),
                target: element,
            };
            let markers = self.marked_in(group).into_iter().map(marker);
            self.mark(&markers.collect::<Vec<_>>(), &mut now);
        }
        for &group in &self.marker_states.link_groups {
            self.mark(&self.links_in(group), &mut now);
        }
        now
    }

    fn mark(&self, markers: &[Marker], now: &mut HashMap<Marked, State>) {
        let targets: Vec<NodeId> = markers.iter().map(|marker| marker.target).collect();
        let Some(current) = self.current_target(&targets) else {
            return;
        };
        let place = targets.iter().position(|&target| target == current);
        let place = place.unwrap_or_default();
        for (index, marker) in markers.iter().enumerate() {
            let which = match index.cmp(&place) {
                std::cmp::Ordering::Less => State::TARGET_BEFORE,
                std::cmp::Ordering::Equal => State::TARGET_CURRENT,
                std::cmp::Ordering::Greater => State::TARGET_AFTER,
            };
            now.insert(marker.marked, state(which));
        }
    }

    /// The links to elements of this page in `group`, not those in a group in it
    fn links_in(&self, group: NodeId) -> Vec<Marker> {
        let mut found = Vec::new();
        let Some(node) = self.nodes.get(group) else {
            return found;
        };
        let mut pending: Vec<NodeId> = node.children.iter().rev().copied().collect();
        while let Some(id) = pending.pop() {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            if self.marker_states.link_groups.contains(&id) {
                continue;
            }
            let link = node.data.is_element_with_tag_name(&local_name!("a"));
            let href = node.attr(local_name!("href")).filter(|_| link);
            let fragment = href.and_then(|href| href.trim().strip_prefix('#'));
            let target = fragment.filter(|fragment| !fragment.is_empty());
            let target = target.and_then(|fragment| self.resolve_fragment_scroll_target(fragment));
            if let Some(target) = target.flatten() {
                let marked = (id, None);
                found.push(Marker { marked, target });
            }
            pending.extend(node.children.iter().rev());
        }
        found
    }

    /// Whether the button of `side` of `element` has anything to scroll to
    fn button_scrolls(&self, element: NodeId, side: ScrollSide) -> bool {
        let Some((scroller, side)) = self.scrolled_by(element, side) else {
            return false;
        };
        let course = self.button_course(scroller, side);
        // (one that snaps may stay where it is)
        let end = self.snaps_to(scroller, course);
        (end.x - course.from.x).abs() >= LEAST || (end.y - course.from.y).abs() >= LEAST
    }

    /// Where the button that scrolls `scroller` to its `side` takes it: a page on
    pub(super) fn button_course(&self, scroller: ScrollTarget, side: PhysicalSide) -> Course {
        let (at, range) = self.scroll_state(scroller, true);
        let from = self.scroll_animation_end(scroller).unwrap_or(at);
        let port = self.scroll_port(scroller);
        let scale = self.viewport.scale().into();
        let (width, height) = (page(port.width, scale), page(port.height, scale));
        let (x, y) = match side {
            PhysicalSide::Left => (-width, 0.0),
            PhysicalSide::Right => (width, 0.0),
            PhysicalSide::Top => (0.0, -height),
            _ => (0.0, height),
        };
        Course {
            from,
            to: range.clamp(Point {
                x: from.x + x,
                y: from.y + y,
            }),
            moves: [x != 0.0, y != 0.0],
            aim: SnapAim::Past,
        }
    }

    /// What the button of `side` of `element` scrolls, and to which side
    pub(super) fn scrolled_by(
        &self,
        element: NodeId,
        side: ScrollSide,
    ) -> Option<(ScrollTarget, PhysicalSide)> {
        let axes = self.nodes.get(element)?.style()?.writing_axes();
        Some((self.scroller_of_container(element), side.physical(axes)))
    }

    /// What scrolls when `element`, which these pseudo-elements go with, does
    pub(super) fn scroller_of_container(&self, element: NodeId) -> ScrollTarget {
        self.canonical_scroll_target(match self.is_root(element) {
            true => ScrollTarget::Viewport,
            false => ScrollTarget::Node(element),
        })
    }

    /// Whether there is nothing to scroll to for the `::scroll-button()` whose box `part` is; `None`
    /// when that is no such box
    pub fn is_scroll_button_disabled(&self, part: NodeId) -> Option<bool> {
        match self.scroll_part(part)? {
            (element, button @ Pseudo::ScrollButton(_)) => {
                Some(self.part_is(element, button, State::DISABLED))
            }
            _ => None,
        }
    }

    /// Whether `pseudo` of `element` was given the state `which` by where things are scrolled to
    pub(super) fn part_is(&self, element: NodeId, pseudo: Pseudo, which: State) -> bool {
        let given = self.marker_states.given.get(&(element, Some(pseudo)));
        given.is_some_and(|given| given.contains(which))
    }

    fn is_root(&self, element: NodeId) -> bool {
        self.try_root_element()
            .is_some_and(|root| root.id == element)
    }

    /// What scrolls around `target`, from the innermost to the viewport
    pub(super) fn scrollers_around(&self, target: NodeId) -> Vec<ScrollTarget> {
        let mut around = Vec::new();
        let mut inside = target;
        loop {
            let scroller = self.scroller_of(inside).unwrap_or(ScrollTarget::Viewport);
            let scroller = self.canonical_scroll_target(scroller);
            around.push(scroller);
            match scroller {
                ScrollTarget::Node(id) => inside = id,
                ScrollTarget::Viewport => return around,
            }
        }
    }

    /// Which of `targets` is the one that is shown now (css-overflow-5 §3.1.8)
    fn current_target(&self, targets: &[NodeId]) -> Option<NodeId> {
        let around: Vec<(NodeId, Vec<ScrollTarget>)> = targets
            .iter()
            .map(|&target| (target, self.scrollers_around(target)))
            .collect();
        let (_, first) = around.first()?;
        let is_common = |scroller: &&ScrollTarget| {
            let mut all = around.iter();
            all.all(|(_, around)| around.contains(scroller))
        };
        let mut scroller = *first.iter().find(is_common)?;
        loop {
            // the targets it scrolls itself, and what in it scrolls the others
            let mut inside: Vec<NodeId> = Vec::new();
            for (target, around) in &around {
                let found = match around.iter().position(|at| *at == scroller) {
                    Some(0) => *target,
                    Some(place) => match around[place - 1] {
                        ScrollTarget::Node(id) => id,
                        ScrollTarget::Viewport => continue,
                    },
                    None => continue,
                };
                if !inside.contains(&found) {
                    inside.push(found);
                }
            }
            let shown = self.target_shown_in(scroller, &inside)?;
            let next = self.canonical_scroll_target(ScrollTarget::Node(shown));
            let mut others = around.iter();
            if next == scroller || !others.any(|(_, around)| around.contains(&next)) {
                return Some(shown);
            }
            scroller = next;
        }
    }

    /// Which of `targets`, which are in what `scroller` moves, it shows
    fn target_shown_in(&self, scroller: ScrollTarget, targets: &[NodeId]) -> Option<NodeId> {
        if let Some(&aimed) = self.marker_states.aimed.get(&scroller)
            && self.nodes.contains_key(aimed)
        {
            let until = |target: &&NodeId| {
                self.compare_document_order(**target, aimed) != std::cmp::Ordering::Greater
            };
            return targets.iter().rfind(until).or(targets.first()).copied();
        }
        let flow = self.flow_of(scroller);
        let (at, range) = self.scroll_state(scroller, true);
        let at = self.scroll_animation_end(scroller).unwrap_or(at);
        let port = self.scroll_port(scroller);
        let mut left = targets.to_vec();
        for axis in [flow.block, 1 - flow.block] {
            let reversed = match axis == flow.block {
                true => flow.block_reversed,
                false => flow.inline_reversed,
            };
            let (from, to) = (along(range.min, axis), along(range.max, axis));
            let port = match axis {
                0 => port.width,
                _ => port.height,
            };
            let from_start = |offset: f64| match reversed {
                true => to - offset,
                false => offset - from,
            };
            let place = |&target: &NodeId| {
                let offset = self.offset_to_show(target, scroller, axis);
                offset.map_or(0.0, from_start)
            };
            let mut places: Vec<f64> = left.iter().map(place).collect();
            spread(&mut places, port, to - from);
            let shown = shown_at(&places, from_start(along(at, axis)), port);
            let mut places = places.into_iter();
            left.retain(|_| places.next() == Some(shown));
        }
        left.first().copied()
    }

    /// The offset of `scroller` in `axis` that has `target` where its `scroll-snap-align` says, or
    /// its start at the start of what is shown, whether it can be scrolled so far or not
    fn offset_to_show(&self, target: NodeId, scroller: ScrollTarget, axis: usize) -> Option<f64> {
        let area = self.box_in_scroller(target, scroller)?;
        let area = Span::of(self.with_scroll_margin(target, area), axis);
        let region = Span::of(self.scroll_region(scroller), axis);
        let style = self.nodes.get(target)?.style()?;
        let flow = Flow::of(style);
        let align = style.groups.scroll_snap_align();
        let (align, reversed) = match axis == flow.block {
            true => (align.block, flow.block_reversed),
            false => (align.inline, flow.inline_reversed),
        };
        let align = match align {
            SnapAlign::None => SnapAlign::Start,
            align => align,
        };
        aligned_at(align, reversed, area, region)
    }

    /// Which part that goes with a scroll container the box `id` is in
    pub(crate) fn scroll_part_at(&self, id: NodeId) -> Option<NodeId> {
        let mut at = Some(id);
        while let Some(node) = at.and_then(|id| self.nodes.get(id)) {
            if self.nodes.scroll_part(node.id).is_some() {
                return Some(node.id);
            }
            at = node.parent.filter(|_| !node.is_element());
        }
        None
    }

    fn set_part_state(&mut self, part: Option<NodeId>, which: State, on: bool) {
        let owner = part.and_then(|part| self.nodes.scroll_part(part));
        if let Some((element, pseudo)) = owner {
            let id = crate::acss_sync::id(element);
            let engine = self.acss.engine.get_mut();
            // (one whose element is gone has no states)
            let _ = engine.set_pseudo_state(id, pseudo, which, on);
            self.shell_provider.request_redraw();
        }
    }

    /// The pointer is over `hit`; whether that is another part than before
    pub(crate) fn hover_scroll_part(&mut self, hit: Option<NodeId>) -> bool {
        if !self.has_scroll_parts() {
            self.marker_states.hovered = None;
            return false;
        }
        let part = hit.and_then(|hit| self.scroll_part_at(hit));
        let before = std::mem::replace(&mut self.marker_states.hovered, part);
        if before != part {
            self.set_part_state(before, State::HOVER, false);
            self.set_part_state(part, State::HOVER, true);
        }
        before != part
    }

    /// The part under the pointer
    pub fn hovered_scroll_part(&self) -> Option<NodeId> {
        self.marker_states.hovered
    }

    /// The part under the pointer is held down, or no more
    pub fn press_scroll_part(&mut self, pressed: bool) {
        let part = self.marker_states.hovered.filter(|_| pressed);
        let before = std::mem::replace(&mut self.marker_states.pressed, part);
        if before != part {
            self.set_part_state(before, State::ACTIVE, false);
            self.set_part_state(part, State::ACTIVE, true);
        }
    }

    /// Gives a part the focus, and whether it shows it
    pub fn focus_scroll_part(&mut self, part: Option<(NodeId, bool)>) {
        let before = std::mem::replace(&mut self.marker_states.focused, part);
        if before == part {
            return;
        }
        for (part, on) in [(before, false), (part, true)] {
            let part_id = part.map(|(part, _)| part);
            self.set_part_state(part_id, State::FOCUS, on);
            let shows = part.is_some_and(|(_, shows)| shows);
            self.set_part_state(part_id, State::FOCUS_VISIBLE, on && shows);
            // `:focus-within` is for what the part is in, not for the element it is of
            self.set_part_state(part_id, State::FOCUS_WITHIN, on);
            let marker = part_id.and_then(|part| self.nodes.get(part));
            let group = marker.and_then(|marker| marker.parent);
            self.set_part_state(group, State::FOCUS_WITHIN, on);
        }
        self.focus_leaves();
        self.marker_states.within = part.and_then(|(part, _)| self.container_of_part(part));
        self.focus_moved();
    }

    /// The scroll container that the part with the focus goes with
    pub(crate) fn container_with_focus(&self) -> Option<NodeId> {
        self.marker_states.within
    }

    /// The part with the focus
    pub fn focused_scroll_part(&self) -> Option<NodeId> {
        let part = self.marker_states.focused?.0;
        self.nodes.scroll_part(part).map(|_| part)
    }

    /// The box of a part goes
    pub(crate) fn scroll_part_goes(&mut self, part: NodeId) {
        for (which, held) in [
            (State::HOVER, self.marker_states.hovered == Some(part)),
            (State::ACTIVE, self.marker_states.pressed == Some(part)),
        ] {
            if held {
                self.set_part_state(Some(part), which, false);
            }
        }
        if self.focused_scroll_part() == Some(part) {
            self.focus_scroll_part(None);
        }
        let states = &mut self.marker_states;
        states.hovered = states.hovered.filter(|&at| at != part);
        states.pressed = states.pressed.filter(|&at| at != part);
    }
}

#[cfg(test)]
mod tests {
    use super::{shown_at, spread};

    #[test]
    fn what_cannot_be_reached_is_spread_near_the_ends() {
        // 100 of 260 are shown: the last two are past 160
        let mut places = [0.0, 60.0, 180.0, 220.0];
        spread(&mut places, 100.0, 160.0);
        let from = 147.5;
        let middle = (180.0 - from) / (220.0 - from) * 12.5 + from;
        assert_eq!(places, [0.0, 60.0, middle, 160.0]);
        // nothing to scroll
        let mut places = [0.0, 60.0];
        spread(&mut places, 100.0, 0.0);
        assert_eq!(places, [0.0, 60.0]);
    }

    #[test]
    fn the_next_is_shown_when_it_is_the_closer_one() {
        let places = [0.0, 100.0, 1000.0];
        for (at, expected) in [
            (0.0, 0.0),
            (49.0, 0.0),
            (60.0, 100.0),
            (100.0, 100.0),
            (900.0, 100.0),
            (960.0, 1000.0),
        ] {
            assert_eq!(shown_at(&places, at, 100.0), expected, "{at}");
        }
        for (at, expected) in [
            (290.0, 100.0),
            (310.0, 500.0),
            (690.0, 500.0),
            (710.0, 900.0),
        ] {
            let places = [0.0, 100.0, 500.0, 900.0];
            assert_eq!(shown_at(&places, at, 600.0), expected, "{at}");
        }
        assert_eq!(shown_at(&[20.0, 40.0], 0.0, 10.0), 20.0);
    }
}
