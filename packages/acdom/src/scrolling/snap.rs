//! acrender: scroll snapping (CSS Scroll Snap 1). A scroll of a snap container ends where one of
//! its snap areas is aligned: a script's scroll goes there at once, a user's stops there once the
//! input has come to rest, and what a layout moves is followed.

use crate::maps::{HashMap, HashSet};

use acss::ComputedStyle;
use acss::properties::keywords::ScrollSnapStop;
use acss::values::scroll::{ScrollSnapType, SnapAlign, SnapAxis};

use super::geometry::{Span, along, between};
use super::{
    ScrollAmount, ScrollBehavior, ScrollLogicalPosition, ScrollOverflow, ScrollRequest,
    ScrollSource, ScrollTarget,
};
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// How long after the last wheel event the scroll it moved is at rest
const REST: f64 = 0.15;

/// The part of the scrollport a proximity snap reaches over, as in Chrome
const PROXIMITY: f64 = 1.0 / 3.0;

/// How a snap container snaps
struct Snapping {
    /// The axes it does in
    axes: [bool; 2],
    /// Whether it always does
    mandatory: bool,
    /// Whether only to what is aligned in both
    paired: bool,
}

/// Which of the places a scroll can snap to it takes
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SnapAim {
    /// The one closest to where the scroll ends
    End,
    /// The same, of those past where it started (`scrollBy`, a page)
    Past,
    /// The first one that way (a line)
    Next,
}

/// Where a scroll goes from and to, before it snaps
#[derive(Clone, Copy, Debug)]
pub(crate) struct Course {
    pub(crate) from: Point<f64>,
    pub(crate) to: Point<f64>,
    /// The axes the scroll moves in
    pub(crate) moves: [bool; 2],
    pub(crate) aim: SnapAim,
}

#[derive(Default)]
pub(crate) struct ScrollSnap {
    /// The elements that may be snap containers
    containers: HashSet<NodeId>,
    /// The elements that may be snap areas
    areas: HashSet<NodeId>,
    /// What each scroller is snapped to
    snapped: HashMap<ScrollTarget, Snapped>,
    /// The scrollers a user moves, and when that last happened (none until the next frame)
    moving: HashMap<ScrollTarget, Move>,
    /// The scrollers that moved and have not come to rest since
    scrolling: HashSet<ScrollTarget>,
    /// The areas the page was last told each scroller is snapped to, and is about to be
    told: HashMap<ScrollTarget, [Areas; 2]>,
}

/// The snap area of each axis
type Areas = [Option<NodeId>; 2];

#[derive(Clone, Debug, Default)]
struct Snapped {
    areas: Areas,
    /// All the areas aligned there with that of each axis: one of them that gets the focus is
    /// followed in its place
    aligned: [Vec<NodeId>; 2],
    /// What had the focus then
    focus: Option<NodeId>,
}

/// What a page is told of a snap container: that it is snapped to other areas (`scrollsnapchange`)
/// or would be if it came to rest now (`scrollsnapchanging`)
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SnapChange {
    /// The container; the root element for the viewport
    pub scroller: NodeId,
    pub settled: bool,
    pub block: Option<NodeId>,
    pub inline: Option<NodeId>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Move {
    /// Moved since the last frame
    Now,
    /// Moved at this time
    At(f64),
    /// A scrollbar's thumb is held
    Held,
    /// The thumb was let go of
    Ended,
}

/// Where a snap area lets its container rest in one axis
#[derive(Clone, Copy, Debug)]
struct Place {
    area: NodeId,
    /// The offset it is aligned at
    at: f64,
    /// The offsets at which it starts and ends where what is seen starts
    reach: Span,
    /// The offsets at which nothing else is seen, for one larger than that
    covers: Option<Span>,
    /// The offsets of the other axis at which some of it is seen
    seen: Span,
    always_stops: bool,
}

impl Place {
    fn is_seen_at(&self, across: f64) -> bool {
        (self.seen.start..=self.seen.end).contains(&across)
    }
}

/// An area and the offset it lets its container rest at
type Found = (NodeId, f64);

/// Offsets this close are the same
const SAME: f64 = 0.01;

/// Where the area `large` of `places` lets a scroll to `goal` rest that shows nothing but it: there,
/// or as close as it gets past the smaller areas in it that would be seen; nowhere between two
/// aligned places that are no farther apart than what is seen
fn place_within(large: &Place, places: &[Place], goal: f64, port: f64) -> Option<f64> {
    let covers = large.covers?;
    let within = |offset: f64| (covers.start..=covers.end).contains(&offset);
    let before = places.iter().map(|place| place.at).filter(|at| *at < goal);
    let after = places.iter().map(|place| place.at).filter(|at| *at > goal);
    let gap = after.fold(f64::INFINITY, f64::min) - before.fold(f64::NEG_INFINITY, f64::max);
    let goal = between(goal, covers.start, covers.end);
    if gap <= port {
        return None;
    }
    let (mut least, mut most) = (covers.start, covers.end);
    for other in places {
        let covered = other
            .covers
            .is_some_and(|covers| (covers.start..=covers.end).contains(&goal));
        if other.area == large.area || covered {
            continue;
        }
        // (one that ends right there is still what it rests past)
        if other.reach.start <= goal && other.reach.end > goal - SAME {
            least = least.max(other.reach.end);
        } else if other.reach.start > goal && other.reach.start < goal + port {
            most = most.min(other.reach.start - port);
        }
    }
    let rest = match least > most {
        true => least,
        false => between(goal, least, most),
    };
    within(rest).then_some(rest)
}

/// The offset at which `area` is aligned in what the scroller shows, `region`; none for `none`
pub(super) fn aligned_at(
    align: SnapAlign,
    reversed: bool,
    area: Span,
    region: Span,
) -> Option<f64> {
    let (start, end) = (area.start - region.start, area.end - region.end);
    match align {
        SnapAlign::None => None,
        SnapAlign::Center => Some((start + end) / 2.0),
        SnapAlign::Start | SnapAlign::End => Some(match (align == SnapAlign::Start) != reversed {
            true => start,
            false => end,
        }),
    }
}

impl ScrollSnap {
    /// Takes note of whether the style of `node` makes it a container or an area
    pub(crate) fn styled(&mut self, node: NodeId, style: Option<&ComputedStyle>) {
        let Some(style) = style else { return };
        if *style.groups.scroll_snap_type() != ScrollSnapType::None {
            self.containers.insert(node);
        }
        let align = style.groups.scroll_snap_align();
        if align.block != SnapAlign::None || align.inline != SnapAlign::None {
            self.areas.insert(node);
        }
    }

    pub(crate) fn removed(&mut self, node: NodeId) {
        self.containers.remove(&node);
        self.areas.remove(&node);
        let scroller = ScrollTarget::Node(node);
        self.snapped.remove(&scroller);
        self.moving.remove(&scroller);
        self.scrolling.remove(&scroller);
        self.told.remove(&scroller);
        let forget = |areas: &mut Areas| {
            for area in areas.iter_mut() {
                area.take_if(|area| *area == node);
            }
        };
        for snapped in self.snapped.values_mut() {
            forget(&mut snapped.areas);
            for aligned in &mut snapped.aligned {
                aligned.retain(|area| *area != node);
            }
        }
        self.told.values_mut().flatten().for_each(forget);
    }

    /// `scroller` moved: it is scrolling until it comes to rest
    pub(crate) fn moved(&mut self, scroller: ScrollTarget) {
        self.scrolling.insert(scroller);
    }

    /// Whether a scroll waits to come to rest
    pub(crate) fn is_waiting(&self) -> bool {
        self.moving.values().any(|moved| *moved != Move::Held)
    }
}

impl BaseDocument {
    /// How `target` snaps
    fn snapping_of(&self, target: ScrollTarget) -> Option<Snapping> {
        if self.scroll_snap.containers.is_empty() {
            return None;
        }
        let style = self.scroller_style(target)?;
        let ScrollSnapType::Axis(axis, mandatory) = *style.groups.scroll_snap_type() else {
            return None;
        };
        let block = self.flow_of(target).block;
        let axes = match axis {
            SnapAxis::X => [true, false],
            SnapAxis::Y => [false, true],
            SnapAxis::Both | SnapAxis::Pair => [true, true],
            SnapAxis::Block => [block == 0, block == 1],
            SnapAxis::Inline => [block == 1, block == 0],
        };
        Some(Snapping {
            axes,
            mandatory,
            paired: axis == SnapAxis::Pair,
        })
    }

    /// Where what scrolls `area` has it when it snaps to that, in the block and the inline axis
    pub(super) fn snap_positions(&self, area: NodeId) -> [Option<ScrollLogicalPosition>; 2] {
        let style = self.nodes.get(area).and_then(|node| node.style());
        let Some((scroller, style)) = self.scroller_of(area).zip(style) else {
            return [None; 2];
        };
        let align = *style.groups.scroll_snap_align();
        let block = self.flow_of(scroller).block;
        let snaps = |axis: usize| {
            let scroller = self.scroller_along(area, axis);
            let snapping = scroller.and_then(|scroller| self.snapping_of(scroller));
            snapping.is_some_and(|snapping| snapping.axes[axis])
        };
        let position = |axis: usize, align| match align {
            _ if !snaps(axis) => None,
            SnapAlign::None => None,
            SnapAlign::Start => Some(ScrollLogicalPosition::Start),
            SnapAlign::Center => Some(ScrollLogicalPosition::Center),
            SnapAlign::End => Some(ScrollLogicalPosition::End),
        };
        [
            position(block, align.block),
            position(1 - block, align.inline),
        ]
    }

    /// The places of the areas of `target` in each axis: an area may be another scroller's in the
    /// other, and is aligned as the nearest of them flows (css-scroll-snap-1 §4.1.1)
    fn snap_places(&self, target: ScrollTarget) -> [Vec<Place>; 2] {
        let mut places = [Vec::new(), Vec::new()];
        let region = self.scroll_region(target);
        let (_, range) = self.scroll_state(target, true);
        for &area in &self.scroll_snap.areas {
            let is_of = [0, 1].map(|axis| self.scroller_along(area, axis) == Some(target));
            let Some(nearest) = self.scroller_of(area).filter(|_| is_of != [false; 2]) else {
                continue;
            };
            let flow = self.flow_of(nearest);
            let node = self.nodes.get(area);
            let node = node.filter(|node| node.flags.is_in_document());
            let Some(style) = node.and_then(|node| node.style()) else {
                continue;
            };
            if style.is_display_none() {
                continue;
            }
            let align = *style.groups.scroll_snap_align();
            let always_stops = *style.groups.scroll_snap_stop() == ScrollSnapStop::Always;
            let Some(rect) = self.scroll_area(area, target) else {
                continue;
            };
            for (axis, places) in places.iter_mut().enumerate() {
                if !is_of[axis] {
                    continue;
                }
                let (align, reversed) = match axis == flow.block {
                    true => (align.block, flow.block_reversed),
                    false => (align.inline, flow.inline_reversed),
                };
                let (own, view) = (Span::of(rect, axis), Span::of(region, axis));
                let (start, end) = (own.start - view.start, own.end - view.end);
                let Some(at) = aligned_at(align, reversed, own, view) else {
                    continue;
                };
                let (least, most) = (along(range.min, axis), along(range.max, axis));
                let port = view;
                let (across, view) = (Span::of(rect, 1 - axis), Span::of(region, 1 - axis));
                places.push(Place {
                    area,
                    at: self.whole_pixels(between(at, least, most)),
                    reach: Span {
                        start,
                        end: own.end - view.start,
                    },
                    // (offsets are whole pixels, its ends too then)
                    covers: (own.len() > port.len()).then(|| Span {
                        start: self.whole_pixels(between(start, least, most)),
                        end: self.whole_pixels(between(end, least, most)),
                    }),
                    seen: Span {
                        start: across.start - view.end,
                        end: across.end - view.start,
                    },
                    always_stops,
                });
            }
        }
        places
    }

    /// Whether a scroll snaps to `area` rather than to `other`, which is as close: the one with the
    /// focus in it or the page's target, the one in the other, the one that `both` axes are aligned
    /// to, or else the first in the document
    fn snaps_rather(&self, area: NodeId, other: NodeId, both: &dyn Fn(NodeId) -> bool) -> bool {
        self.is_wanted_rather(area, other).unwrap_or_else(|| {
            let (inner, outer) = (self.is_in(area, other), self.is_in(other, area));
            if inner != outer {
                return inner;
            }
            let (of_both, other_of_both) = (both(area), both(other));
            if of_both != other_of_both {
                return of_both;
            }
            self.compare_document_order(area, other).is_lt()
        })
    }

    /// Which of two areas has the focus in it, or else the page's target
    fn is_wanted_rather(&self, area: NodeId, other: NodeId) -> Option<bool> {
        let focused = |area| {
            self.focus_node_id
                .is_some_and(|focus| self.is_in(focus, area))
        };
        let targeted = |area: NodeId| {
            self.nodes.get(area).is_some_and(|node| {
                node.element_state()
                    .contains(crate::node::ElementState::URLTARGET)
            })
        };
        [
            (focused(area), focused(other)),
            (targeted(area), targeted(other)),
        ]
        .into_iter()
        .find_map(|(a, b)| (a != b).then_some(a))
    }

    /// Whether `node` is `area` or in it
    fn is_in(&self, node: NodeId, area: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(id) = current {
            if id == area {
                return true;
            }
            current = self.nodes.get(id).and_then(|node| node.parent);
        }
        false
    }

    /// Where the scroll `course` of `target` ends once it snapped, and what it is then snapped to;
    /// none when `target` is no snap container
    fn snap_end(&self, target: ScrollTarget, course: Course) -> Option<(Point<f64>, Snapped)> {
        let snapping = self.snapping_of(target)?;
        let places = self.snap_places(target);
        let ends = match snapping.paired && course.moves == [true, true] {
            true => self.pair_ends(target, &course, &snapping, &places),
            false => self.axis_ends(target, &course, &snapping, &places),
        };
        let end = Point {
            x: ends[0].map_or(course.to.x, |found| found.1),
            y: ends[1].map_or(course.to.y, |found| found.1),
        };
        let end = self.on_whole_pixels(end);
        // all that is aligned there, and which of it is followed
        let mut snapped = Snapped {
            focus: self.focus_node_id,
            ..Snapped::default()
        };
        for axis in [0, 1] {
            let Some((area, at)) = ends[axis] else {
                continue;
            };
            let across = along(end, 1 - axis);
            let mut aligned: Vec<NodeId> = places[axis]
                .iter()
                .filter(|place| (place.at - at).abs() < SAME && place.is_seen_at(across))
                .map(|place| place.area)
                .collect();
            if aligned.is_empty() {
                aligned.push(area);
            }
            snapped.aligned[axis] = aligned;
        }
        let stays = course.aim == SnapAim::End && course.from == course.to;
        for axis in [0, 1] {
            // (one that is still aligned stays what is followed)
            let kept = stays.then(|| self.kept_area(target, axis)).flatten();
            if let Some(kept) = kept.filter(|kept| snapped.aligned[axis].contains(kept)) {
                snapped.areas[axis] = Some(kept);
                continue;
            }
            let both = |area| snapped.aligned[1 - axis].contains(&area);
            let first = snapped.aligned[axis].iter().copied().reduce(|best, next| {
                match self.snaps_rather(next, best, &both) {
                    true => next,
                    false => best,
                }
            });
            snapped.areas[axis] = first;
        }
        Some((end, snapped))
    }

    /// The area `target` was snapped to in `axis`, or one that was aligned with it and has the focus
    /// or is the page's target now
    fn kept_area(&self, target: ScrollTarget, axis: usize) -> Option<NodeId> {
        let snapped = self.scroll_snap.snapped.get(&target)?;
        let there = |id: &NodeId| self.scroll_snap.areas.contains(id);
        let aligned = snapped.aligned[axis].iter().copied().filter(there);
        let kept = snapped.areas[axis].filter(there);
        // (one that had the focus before it came to be aligned there is not followed)
        if kept.is_some() && snapped.focus == self.focus_node_id {
            return kept;
        }
        aligned.fold(kept, |kept, area| match kept {
            Some(kept) if self.is_wanted_rather(area, kept) != Some(true) => Some(kept),
            _ => Some(area),
        })
    }

    /// Where a scroll of a container that snaps to areas aligned in both axes ends
    fn pair_ends(
        &self,
        target: ScrollTarget,
        course: &Course,
        snapping: &Snapping,
        places: &[Vec<Place>; 2],
    ) -> [Option<Found>; 2] {
        let to = course.to;
        let pairs = places[0].iter().filter_map(|x| {
            let y = places[1].iter().find(|y| y.area == x.area)?;
            Some((x.area, x.at, y.at))
        });
        let kept = (course.aim == SnapAim::End && course.from == to)
            .then(|| self.kept_area(target, 0))
            .flatten();
        let distance = |pair: &(NodeId, f64, f64)| (pair.1 - to.x).hypot(pair.2 - to.y);
        let best = pairs.reduce(|best, next| {
            if Some(best.0) == kept || Some(next.0) == kept {
                return if Some(next.0) == kept { next } else { best };
            }
            let farther = distance(&next) - distance(&best);
            let better = match farther.abs() < SAME {
                true => self.snaps_rather(next.0, best.0, &|_| false),
                false => farther < 0.0,
            };
            if better { next } else { best }
        });
        let best = self.pair_ahead(course, places).or(best);
        let port = self.scroll_port(target);
        let near = |pair: &(NodeId, f64, f64)| {
            snapping.mandatory
                || Some(pair.0) == kept
                || ((pair.1 - to.x).abs() <= port.width * PROXIMITY
                    && (pair.2 - to.y).abs() <= port.height * PROXIMITY)
        };
        match best.filter(near) {
            Some((area, x, y)) => [Some((area, x)), Some((area, y))],
            None => [None, None],
        }
    }

    /// The area a scroll that is a step from where it starts goes to: of the closest one of each
    /// axis the one that is more in the direction of the scroll
    fn pair_ahead(&self, course: &Course, places: &[Vec<Place>; 2]) -> Option<(NodeId, f64, f64)> {
        if course.aim == SnapAim::End {
            return None;
        }
        let (from, to) = (course.from, course.to);
        let way = (to.x - from.x, to.y - from.y);
        let of = |axis: usize| {
            let (start, goal) = (along(from, axis), along(to, axis));
            let ahead = |at: f64| (at - start) * (goal - start) > 0.0 && (at - start).abs() > 0.5;
            let across = along(to, 1 - axis);
            let found = places[axis]
                .iter()
                .filter(|place| ahead(place.at) && place.is_seen_at(across))
                .min_by(|a, b| (a.at - goal).abs().total_cmp(&(b.at - goal).abs()))?;
            let other = places[1 - axis].iter().find(|p| p.area == found.area)?;
            Some(match axis {
                0 => (found.area, found.at, other.at),
                _ => (found.area, other.at, found.at),
            })
        };
        let likeness = |pair: &(NodeId, f64, f64)| {
            let (x, y) = (pair.1 - from.x, pair.2 - from.y);
            (x * way.0 + y * way.1) / x.hypot(y).max(SAME)
        };
        match (of(0), of(1)) {
            (Some(x), Some(y)) if likeness(&y) > likeness(&x) => Some(y),
            (Some(x), _) => Some(x),
            (None, y) => y,
        }
    }

    /// Where a scroll of a container that snaps in each axis for itself ends
    fn axis_ends(
        &self,
        target: ScrollTarget,
        course: &Course,
        snapping: &Snapping,
        places: &[Vec<Place>; 2],
    ) -> [Option<Found>; 2] {
        let port = self.scroll_region(target);
        let whole = self.scroll_port(target);
        let near = [whole.width * PROXIMITY, whole.height * PROXIMITY];
        // a scroll that goes nowhere stays with what it is snapped to, wherever that is by now
        let stays = course.aim == SnapAim::End && course.from == course.to;
        let kept = match stays {
            true => [self.kept_area(target, 0), self.kept_area(target, 1)],
            false => [None, None],
        };

        let find = |axis: usize, across: f64| -> Option<Found> {
            if !snapping.axes[axis] || !course.moves[axis] {
                return None;
            }
            let (from, to) = (along(course.from, axis), along(course.to, axis));
            let port = Span::of(port, axis).len();
            let seen: Vec<Place> = places[axis]
                .iter()
                .filter(|place| place.is_seen_at(across))
                .copied()
                .collect();
            if let Some(place) = seen.iter().find(|place| Some(place.area) == kept[axis]) {
                let within = place
                    .covers
                    .is_some_and(|c| (c.start..=c.end).contains(&to));
                if !within {
                    return Some((place.area, place.at));
                }
                if place_within(place, &seen, to, port).is_some_and(|at| (at - to).abs() < SAME) {
                    return Some((place.area, to));
                }
            }
            let closest = |goal: f64, found: &mut dyn Iterator<Item = Found>| {
                found.reduce(|best, next| {
                    let farther = (next.1 - goal).abs() - (best.1 - goal).abs();
                    let better = match farther.abs() < SAME {
                        true => self.snaps_rather(next.0, best.0, &|_| false),
                        false => farther < 0.0,
                    };
                    if better { next } else { best }
                })
            };
            let aligned = || seen.iter().map(|place| (place.area, place.at));
            let within: Vec<Found> = seen
                .iter()
                .filter_map(|place| Some((place.area, place_within(place, &seen, to, port)?)))
                .collect();
            let all = || aligned().chain(within.iter().copied());
            let that_way = |at: f64| match to > from {
                true => at > from + 0.5,
                false => at < from - 0.5,
            };
            let mut found = match course.aim {
                _ if from == to => None,
                SnapAim::End => None,
                SnapAim::Past => closest(to, &mut all().filter(|found| that_way(found.1))),
                SnapAim::Next => closest(from, &mut all().filter(|found| that_way(found.1))),
            };
            if let Some((_, end)) = found {
                let mut stops = seen
                    .iter()
                    .filter(|place| {
                        place.always_stops
                            && that_way(place.at)
                            && (place.at - from).abs() < (end - from).abs()
                    })
                    .map(|place| (place.area, place.at));
                found = closest(from, &mut stops).or(found);
            }
            let found = found.or_else(|| closest(to, &mut all()))?;
            (snapping.mandatory || (found.1 - to).abs() <= near[axis]).then_some(found)
        };
        let sees = |axis: usize, found: Found, across: f64| {
            let mut of_area = places[axis].iter().filter(|place| place.area == found.0);
            of_area.any(|place| place.is_seen_at(across))
        };

        let (to, mut x) = (course.to, None);
        let mut y = find(1, to.x);
        if course.moves[0] {
            x = find(0, to.y);
        }
        match (x, y) {
            (Some(of_x), Some(of_y)) if !(sees(0, of_x, of_y.1) && sees(1, of_y, of_x.1)) => {
                match (of_x.1 - to.x).abs() <= (of_y.1 - to.y).abs() {
                    true => y = find(1, of_x.1),
                    false => x = find(0, of_y.1),
                }
            }
            (Some(of_x), None) => y = find(1, of_x.1).filter(|of_y| sees(0, of_x, of_y.1)),
            (None, Some(of_y)) => x = find(0, of_y.1).filter(|of_x| sees(1, of_y, of_x.1)),
            // (nothing that snaps is seen from there: it goes where something snaps in both)
            (None, None) if snapping.mandatory && snapping.axes == [true, true] => {
                if course.moves == [true, true]
                    && let Some((area, at)) = self.unseen_end(to, places, whole.height)
                {
                    return [Some((area, at.x)), Some((area, at.y))];
                }
            }
            _ => {}
        }
        [x, y]
    }

    /// The area aligned in both axes a scroll to `to` ends at when no area is seen across either
    /// one from there. Chrome takes the one closest to the middle of the scroller down the page
    fn unseen_end(
        &self,
        to: Point<f64>,
        places: &[Vec<Place>; 2],
        height: f64,
    ) -> Option<(NodeId, Point<f64>)> {
        let away = |y: f64| (y - to.y - height / 2.0).abs();
        let ends = places[0].iter().filter_map(|x| {
            let y = places[1].iter().find(|y| y.area == x.area)?;
            Some((x.area, Point { x: x.at, y: y.at }))
        });
        ends.reduce(|best, next| {
            let farther = away(next.1.y) - away(best.1.y);
            let better = match farther.abs() < SAME {
                true => self.snaps_rather(next.0, best.0, &|_| false),
                false => farther < 0.0,
            };
            if better { next } else { best }
        })
    }

    /// Where the scroll `course` of `target` would end, snapped
    pub(super) fn snaps_to(&self, target: ScrollTarget, course: Course) -> Point<f64> {
        self.snap_end(target, course)
            .map_or_else(|| self.on_whole_pixels(course.to), |(end, _)| end)
    }

    /// Where the scroll `course` of `target` ends, snapped; `target` is snapped there from now on
    pub(crate) fn snap(&mut self, target: ScrollTarget, course: Course) -> Point<f64> {
        let target = self.canonical_scroll_target(target);
        let Some((end, mut snapped)) = self.snap_end(target, course) else {
            return self.on_whole_pixels(course.to);
        };
        if let Some(before) = self.scroll_snap.snapped.get(&target) {
            for axis in [0, 1] {
                if !course.moves[axis] {
                    snapped.areas[axis] = before.areas[axis];
                    snapped.aligned[axis] = before.aligned[axis].clone();
                }
            }
        }
        self.scroll_snap.snapped.insert(target, snapped);
        end
    }

    /// A user moved `target`: it snaps when that has come to rest
    pub(crate) fn user_scrolled(&mut self, target: ScrollTarget, held: bool) {
        let moved = if held { Move::Held } else { Move::Now };
        self.scroll_snap.moving.insert(target, moved);
        self.shell_provider.request_redraw();
    }

    /// The scrollbar thumb of `node_id` was let go of
    pub fn scrollbar_released(&mut self, node_id: NodeId) {
        let target = self.canonical_scroll_target(ScrollTarget::Node(node_id));
        if let Some(moved) = self.scroll_snap.moving.get_mut(&target) {
            *moved = Move::Ended;
            self.shell_provider.request_redraw();
        }
    }

    /// Snaps the scrollers a user has stopped moving
    pub(crate) fn snap_rested_scrollers(&mut self) {
        let now = self.animation_clock;
        let mut rested = Vec::new();
        for (target, moved) in &mut self.scroll_snap.moving {
            match *moved {
                Move::Now => *moved = Move::At(now),
                Move::At(at) if (0.0..REST).contains(&(now - at)) => {}
                Move::At(_) | Move::Ended => rested.push(*target),
                Move::Held => {}
            }
        }
        for target in rested {
            self.scroll_snap.moving.remove(&target);
            if self.snapping_of(target).is_none() {
                continue;
            }
            self.scroll_snap.snapped.remove(&target);
            let at = self.scroll_state(target, true).0;
            self.scroll(
                ScrollRequest {
                    target,
                    amount: ScrollAmount::To(at),
                    overflow: ScrollOverflow::Clamp,
                    source: ScrollSource::Programmatic,
                    behavior: ScrollBehavior::Smooth,
                    interrupt_animation: true,
                },
                &mut |_| {},
            );
        }
    }

    /// After a layout: every snap container goes on to where the area it is snapped to is now, and
    /// one that is not snapped to any snaps
    pub(crate) fn snap_after_layout(&mut self) {
        if self.scroll_snap.containers.is_empty() {
            return;
        }
        let mut containers = std::mem::take(&mut self.scroll_snap.containers);
        containers.retain(|id| {
            let snaps = self
                .nodes
                .get(*id)
                .and_then(|node| node.style())
                .is_some_and(|style| *style.groups.scroll_snap_type() != ScrollSnapType::None);
            if !snaps {
                let target = self.canonical_scroll_target(ScrollTarget::Node(*id));
                self.scroll_snap.snapped.remove(&target);
                self.scroll_snap.told.remove(&target);
            }
            snaps
        });
        let mut ordered: Vec<NodeId> = containers.iter().copied().collect();
        self.scroll_snap.containers = containers;
        ordered.sort_unstable();
        for id in ordered {
            let target = self.canonical_scroll_target(ScrollTarget::Node(id));
            if self.scroll_snap.moving.contains_key(&target)
                || (target == ScrollTarget::Node(id) && !self.nodes[id].is_scroll_container())
            {
                continue;
            }
            let running = self.scroll_animation_end(target);
            let (current, range) = self.scroll_state(target, true);
            let at = range.clamp(running.unwrap_or(current));
            let end = self.snap(
                target,
                Course {
                    from: at,
                    to: at,
                    moves: [true, true],
                    aim: SnapAim::End,
                },
            );
            match running {
                Some(_) => self.redirect_scroll_animation(target, end),
                None if end != current => self.move_scroller(target, end),
                None => {}
            }
        }
    }

    fn is_at_rest(&self, target: ScrollTarget) -> bool {
        !self.scroll_snap.moving.contains_key(&target)
            && self.scroll_animation_end(target).is_none()
    }

    /// The root element for the viewport
    pub(super) fn scroller_node(&self, target: ScrollTarget) -> Option<NodeId> {
        match target {
            ScrollTarget::Node(id) => Some(id),
            ScrollTarget::Viewport => self.try_root_element().map(|root| root.id),
        }
    }

    /// Whether `take_ended_scrolls` has something to give
    pub fn has_ended_scrolls(&self) -> bool {
        self.scroll_snap
            .scrolling
            .iter()
            .any(|target| self.is_at_rest(*target))
    }

    /// The scrollers that came to rest since the last call; the root element stands for the viewport
    pub fn take_ended_scrolls(&mut self) -> Vec<NodeId> {
        let (ended, scrolling) = std::mem::take(&mut self.scroll_snap.scrolling)
            .into_iter()
            .partition::<Vec<_>, _>(|target| self.is_at_rest(*target));
        self.scroll_snap.scrolling = scrolling.into_iter().collect();
        let mut nodes: Vec<NodeId> = ended
            .into_iter()
            .filter_map(|target| self.scroller_node(target))
            .collect();
        nodes.sort_unstable();
        nodes
    }

    /// What `target` is snapped to, or would be if a scroll that goes on came to rest now
    fn areas_ahead(&self, target: ScrollTarget) -> Areas {
        let snapped = self.scroll_snap.snapped.get(&target);
        let snapped = snapped.map_or(Areas::default(), |snapped| snapped.areas);
        if !self.scroll_snap.moving.contains_key(&target) {
            return snapped;
        }
        let course = Course {
            from: Point { x: -1.0, y: -1.0 },
            to: self.scroll_state(target, true).0,
            moves: [true, true],
            aim: SnapAim::End,
        };
        self.snap_end(target, course)
            .map_or(snapped, |end| end.1.areas)
    }

    /// The areas their scrollers are snapped to in each axis, or would be
    pub(crate) fn snapped_now(&self) -> [HashSet<NodeId>; 2] {
        let mut snapped = [HashSet::default(), HashSet::default()];
        for &target in self.scroll_snap.snapped.keys() {
            let areas = self.areas_ahead(target);
            for (snapped, area) in snapped.iter_mut().zip(areas) {
                snapped.extend(area);
            }
        }
        snapped
    }

    /// What changed in what the snap containers are snapped to since the last call. What one is
    /// snapped to at first is a change for one that rests, as in Chrome
    pub fn take_snap_changes(&mut self) -> Vec<SnapChange> {
        let mut changes = Vec::new();
        let mut targets: Vec<ScrollTarget> = self.scroll_snap.snapped.keys().copied().collect();
        targets.sort_unstable();
        for target in targets {
            let Some(scroller) = self.scroller_node(target) else {
                continue;
            };
            let block = self.flow_of(target).block;
            let snapped = self.scroll_snap.snapped[&target].areas;
            let ahead = self.areas_ahead(target);
            let rests = self.is_at_rest(target);
            let told = self
                .scroll_snap
                .told
                .entry(target)
                .or_insert([Areas::default(), snapped]);
            let change = |settled, areas: Areas| SnapChange {
                scroller,
                settled,
                block: areas[block],
                inline: areas[1 - block],
            };
            if told[1] != ahead {
                told[1] = ahead;
                changes.push(change(false, ahead));
            }
            if rests && told[0] != snapped {
                told[0] = snapped;
                changes.push(change(true, snapped));
            }
        }
        changes
    }
}
