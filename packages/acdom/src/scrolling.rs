//! Scrolling: user-initiated (interactive) and programmatic scrolling of nodes and the
//! viewport, and the scroll animations (smooth scrolls and flings) which drive them.

use crate::traits::events::{BlitzScrollEvent, DomEvent, DomEventData};
use crate::traits::node_id::NodeId;
use acss::properties::keywords::Overflow;

use crate::BaseDocument;
use crate::node::InField;
use crate::util::Point;

mod activation;
pub(crate) mod anchor;
pub(crate) mod geometry;
pub(crate) mod initial;
pub(crate) mod markers;
pub(crate) mod news;
mod reveal;
pub(crate) mod shelf;
mod shown;
pub use activation::MarkerGroup;
pub use reveal::ScrollContainer;
pub(crate) mod snap;
pub(crate) mod state;
mod step;

pub use snap::SnapChange;
use snap::{Course, SnapAim};
pub use step::ScrollStep;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollBehavior {
    #[default]
    Auto,
    Instant,
    Smooth,
    /// acrender: as far as a scrollbar's thumb is dragged: at once, and it snaps when the thumb is
    /// let go of ([`BaseDocument::scrollbar_released`])
    Drag,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollLogicalPosition {
    Start,
    Center,
    End,
    Nearest,
    /// acrender: in the middle if nothing of it is seen, else as `Nearest`
    CenterIfHidden,
}

/// What a scroll applies to.
///
/// Per the CSS overflow propagation rules the root element has no scrolling mechanism of its
/// own (its overflow is applied to the viewport), so [`ScrollTarget::Node`] holding the root
/// element is equivalent to [`ScrollTarget::Viewport`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub(crate) enum ScrollTarget {
    Node(NodeId),
    Viewport,
}

/// How far to scroll.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum ScrollAmount {
    /// An absolute scroll offset.
    To(Point<f64>),
    /// A delta to apply to the current scroll offset.
    By(Point<f64>),
}

/// What to do with scroll which the target cannot consume.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollOverflow {
    /// Discard it: the scroll affects exactly one scroller.
    Clamp,
    /// Transfer it to the next scroller in the scroll chain (the parent node, and eventually
    /// the viewport).
    Chain,
}

/// Who initiated a scroll. Determines which overflow values count as scrollable:
/// `overflow: hidden` boxes have a scrolling box which programmatic scrolls apply to,
/// but no user scrolling mechanism.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ScrollSource {
    /// A user-initiated scroll (wheel, touch, scrollbar drag, keyboard).
    User,
    /// A script-initiated scroll (`scrollTo` and friends, fragment navigation).
    Programmatic,
}

/// acrender: the offsets a scroller can be at: from zero on, or up to zero in an axis whose content
/// starts at the far end (right to left)
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollRange {
    pub(crate) min: Point<f64>,
    pub(crate) max: Point<f64>,
}

impl ScrollRange {
    pub(crate) const NONE: Self = ScrollRange {
        min: Point::ZERO,
        max: Point::ZERO,
    };

    /// What `extent` px of overflow make scrollable, on the far side or on the near one
    pub(crate) fn new(extent: Point<f64>, reversed: taffy::Point<bool>) -> Self {
        let axis = |extent: f64, reversed: bool| match reversed {
            true => (0.0 - extent, 0.0),
            false => (0.0, extent),
        };
        let (x, y) = (axis(extent.x, reversed.x), axis(extent.y, reversed.y));
        ScrollRange {
            min: Point { x: x.0, y: y.0 },
            max: Point { x: x.1, y: y.1 },
        }
    }

    pub(crate) fn clamp(self, offset: Point<f64>) -> Point<f64> {
        Point {
            x: geometry::between(offset.x, self.min.x, self.max.x),
            y: geometry::between(offset.y, self.min.y, self.max.y),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ScrollRequest {
    pub(crate) target: ScrollTarget,
    pub(crate) amount: ScrollAmount,
    pub(crate) overflow: ScrollOverflow,
    pub(crate) source: ScrollSource,
    pub(crate) behavior: ScrollBehavior,
    /// Whether to abort a smooth scroll in progress. Set for user-initiated scrolls, so that
    /// an animation does not fight the user's input for the rest of its duration.
    pub(crate) interrupt_animation: bool,
}

/// State driving a smooth (animated) scroll towards a target offset. Used for
/// fragment navigation (`#anchor` links) and programmatic smooth scrolling.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct ScrollToState {
    /// What is being scrolled.
    pub(crate) target: ScrollTarget,
    /// The scroll offset at the start of the animation.
    pub(crate) start: Point<f64>,
    /// The scroll offset to animate towards.
    pub(crate) end: Point<f64>,
    /// The animation time (seconds) of the first frame that ran it; `None` until that frame.
    pub(crate) start_time: Option<f64>,
    /// Total duration of the animation in seconds.
    pub(crate) duration: f64,
    /// acrender: whether the user's keys started it: the next one goes on from its end
    pub(crate) by_user: bool,
    /// acrender: what `take_finished_scrolls` calls it
    pub(crate) id: u32,
    /// acrender: whether someone was given `id`
    pub(crate) awaited: bool,
}

/// acrender: where the user has scrolled something to, which shows it on whole pixels: small steps add up
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExactScroll {
    target: ScrollTarget,
    at: Point<f64>,
    shown: Point<f64>,
}

/// Cubic ease-in-out easing function, mapping a normalised time `t` in `[0, 1]`
/// to an eased progress value in `[0, 1]`. Used to give smooth scrolls a natural
/// acceleration/deceleration curve.
fn ease_in_out_cubic(t: f64) -> f64 {
    if t < 0.5 {
        4.0 * t * t * t
    } else {
        let f = 2.0 * t - 2.0;
        1.0 + (f * f * f) / 2.0
    }
}

impl BaseDocument {
    /// Apply a scroll to the document, returning whether anything moved.
    ///
    /// This is the single scrolling primitive: user-initiated scrolls
    /// ([`BaseDocument::scroll_chain_by`]) and programmatic scrolls
    /// ([`BaseDocument::scroll_to`]) differ only in the [`ScrollRequest`] they build.
    pub(crate) fn scroll(
        &mut self,
        request: ScrollRequest,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> bool {
        let target = self.canonical_scroll_target(request.target);
        self.marker_states.scrolled(target); // acrender

        // Text inputs and sub-documents scroll their own content rather than an overflow
        // scrollport, so they only take part in the chained (user-initiated) path.
        if let (ScrollTarget::Node(node_id), ScrollAmount::By(delta), ScrollOverflow::Chain) =
            (target, request.amount, request.overflow)
        {
            if let Some(has_changed) =
                self.scroll_inner_content_by(node_id, delta, request, dispatch_event)
            {
                return has_changed;
            }
        }

        let include_hidden = request.source == ScrollSource::Programmatic;
        let (current, range) = self.scroll_state(target, include_hidden);
        let is_user = request.source == ScrollSource::User;
        let exact = match self.exact_scroll {
            Some(exact) if is_user && (exact.target, exact.shown) == (target, current) => exact.at,
            _ => current,
        };
        let unclamped = match request.amount {
            ScrollAmount::To(to) => to,
            ScrollAmount::By(by) => Point {
                x: exact.x + by.x,
                y: exact.y + by.y,
            },
        };
        let mut end = range.clamp(unclamped);
        // acrender: a script's scroll ends where its scroller snaps, a user's snaps once it rests
        let snaps = request.source == ScrollSource::Programmatic
            && request.behavior != ScrollBehavior::Drag;
        if snaps {
            self.initial_scrolls.scrolled(target);
            let (moves, aim) = match request.amount {
                ScrollAmount::To(_) => ([true, true], SnapAim::End),
                ScrollAmount::By(by) => ([by.x != 0.0, by.y != 0.0], SnapAim::Past),
            };
            end = self.snap(
                target,
                Course {
                    from: current,
                    to: end,
                    moves,
                    aim,
                },
            );
        }

        let relative = matches!(request.amount, ScrollAmount::By(_));
        if relative && request.behavior != ScrollBehavior::Drag {
            self.scroll_states.went(target, current, end);
        }

        if !is_user {
            end = self.on_whole_pixels(end);
        }
        if self.should_scroll_smoothly(target, request.behavior) {
            self.start_scroll_animation(target, end, false);
            return end != current;
        }
        if request.interrupt_animation && request.amount != ScrollAmount::By(Point::ZERO) {
            self.stop_scroll_animation(target);
        }

        let has_changed = self.write_scroll_offset(target, end, dispatch_event);
        if is_user {
            self.exact_scroll = Some(ExactScroll {
                target,
                at: end,
                shown: self.scroll_state(target, true).0,
            });
        }
        if has_changed {
            self.initial_scrolls.scrolled(target);
            self.scroll_anchors_scrolled(target);
            if !snaps {
                self.user_scrolled(target, request.behavior == ScrollBehavior::Drag);
            }
        }

        // Transfer the delta the target could not consume to the next scroller in the chain.
        if request.overflow == ScrollOverflow::Chain {
            let remainder = self.chained(
                target,
                Point {
                    x: unclamped.x - end.x,
                    y: unclamped.y - end.y,
                },
            );
            if remainder != Point::ZERO {
                if let Some(next) = self.next_scroller_in_chain(target) {
                    let request = ScrollRequest {
                        target: next,
                        amount: ScrollAmount::By(remainder),
                        ..request
                    };
                    return has_changed
                        | crate::with_stack(|| self.scroll(request, dispatch_event));
                }
                self.overscroll = remainder; // acrender
            }
        }

        has_changed
    }

    /// acrender: how far the user's last scroll went on past the end of the whole document, in its
    /// px: whatever the document is in can scroll by as much. Nothing in an axis the root
    /// element's `overscroll-behavior` keeps (Chrome 159; the body's does not).
    pub fn take_overscroll(&mut self) -> Point<f64> {
        std::mem::replace(&mut self.overscroll, Point::ZERO)
    }

    /// acrender: how far the text field `node_id` has scrolled its text, and over how much it can;
    /// none for any other element
    pub fn text_field_scroll(&self, node_id: NodeId) -> Option<(Point<f64>, Point<f64>)> {
        let node = self.nodes.get(node_id)?;
        let range = node.text_field_range()?;
        let extent = Point {
            x: range.max.x - range.min.x,
            y: range.max.y - range.min.y,
        };
        Some((
            node.element_data()?.text_input_data()?.scroll_offset,
            extent,
        ))
    }

    /// acrender: sets how far the text field `node_id` has scrolled its text; whether that changed it
    fn scroll_text_field(&mut self, node_id: NodeId, to: Point<f64>) -> bool {
        let element = self
            .nodes
            .get_mut(node_id)
            .and_then(|node| node.element_data_mut());
        let Some(element) = element else {
            return false;
        };
        let Some(input) = element.text_input_data_mut() else {
            return false;
        };
        if input.scroll_offset == to {
            return false;
        }
        // (no `-0`, which pages would see)
        input.scroll_offset = Point {
            x: to.x + 0.0,
            y: to.y + 0.0,
        };
        element.repaint();
        match to == Point::ZERO {
            true => self.scrolled_nodes.remove(&node_id),
            false => self.scrolled_nodes.insert(node_id),
        };
        self.nodes.bump_geometry_generation();
        true
    }

    /// acrender: scrolls the text of the text field `node_id` so that `what` is seen
    pub fn reveal_in_field(&mut self, node_id: NodeId, what: InField) {
        let node = self.nodes.get(node_id);
        let Some(to) = node.and_then(|node| node.offset_that_shows(what)) else {
            return;
        };
        let target = ScrollTarget::Node(node_id);
        self.stop_scroll_animation(target);
        self.write_scroll_offset(target, to, &mut |_| {});
    }

    /// acrender: does not leave the text field `node_id` scrolled past its text, which may have got
    /// shorter; false for any other element
    pub fn clamp_text_field(&mut self, node_id: NodeId) -> bool {
        let Some(node) = self.nodes.get(node_id) else {
            return false;
        };
        let Some(input) = node
            .element_data()
            .and_then(|element| element.text_input_data())
        else {
            return false;
        };
        let to = node
            .text_field_range()
            .unwrap_or(ScrollRange::NONE)
            .clamp(input.scroll_offset);
        let from = input.scroll_offset;
        if self.scroll_text_field(node_id, to) {
            self.scroll_news.laid(ScrollTarget::Node(node_id), from);
        }
        true
    }

    /// Scroll a node which scrolls content of its own rather than an overflow scrollport
    /// (a text input or a sub-document), returning `None` if the node is not such a node.
    fn scroll_inner_content_by(
        &mut self,
        node_id: NodeId,
        delta: Point<f64>,
        request: ScrollRequest,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> Option<bool> {
        let node = self.nodes.get_mut(node_id)?;

        if let Some(mut sub_doc) = node.subdoc_mut().map(|doc| doc.inner_mut()) {
            let target = sub_doc
                .get_hover_node_id()
                .map_or(ScrollTarget::Viewport, ScrollTarget::Node);
            // TODO: propagate the remaining scroll to the outer document
            let request = ScrollRequest {
                target,
                amount: ScrollAmount::By(delta),
                ..request
            };
            return Some(sub_doc.scroll(request, dispatch_event));
        }

        let target = ScrollTarget::Node(node_id);
        let (at, range) = self
            .text_field_scroll(node_id)
            .map(|_| self.scroll_state(target, false))?;
        let to = range.clamp(Point {
            x: at.x + delta.x,
            y: at.y + delta.y,
        });
        let remainder = Point {
            x: delta.x - (to.x - at.x),
            y: delta.y - (to.y - at.y),
        };
        if self.write_scroll_offset(target, to, dispatch_event) {
            self.user_scrolled(target, request.behavior == ScrollBehavior::Drag);
        }

        let has_changed = remainder != delta;
        let remainder = self.chained(ScrollTarget::Node(node_id), remainder);

        if remainder != Point::ZERO {
            if let Some(next) = self.next_scroller_in_chain(ScrollTarget::Node(node_id)) {
                let request = ScrollRequest {
                    target: next,
                    amount: ScrollAmount::By(remainder),
                    ..request
                };
                return Some(
                    has_changed | crate::with_stack(|| self.scroll(request, dispatch_event)),
                );
            }
        }

        Some(has_changed)
    }

    /// acrender: what of `remainder`, which `target` could not consume, goes on to the next
    /// scroller: nothing in an axis its `overscroll-behavior` keeps to itself
    fn chained(&self, target: ScrollTarget, remainder: Point<f64>) -> Point<f64> {
        let kept = self.keeps_overscroll(target);
        Point {
            x: if kept[0] { 0.0 } else { remainder.x },
            y: if kept[1] { 0.0 } else { remainder.y },
        }
    }

    /// acrender: the axes in which `target` lets no scroll go on to what is around it
    fn keeps_overscroll(&self, target: ScrollTarget) -> [bool; 2] {
        use acss::properties::keywords::OverscrollBehavior;
        let keeper = match target {
            ScrollTarget::Viewport => self.try_root_element(),
            ScrollTarget::Node(node) => self.nodes.get(node).filter(|node| {
                node.is_scroll_container()
                    || node
                        .element_data()
                        .is_some_and(|element| element.text_input_data().is_some())
            }),
        };
        let Some(node) = keeper else {
            return [false; 2];
        };
        let keeps = |behavior: &OverscrollBehavior| {
            matches!(
                behavior,
                OverscrollBehavior::Contain | OverscrollBehavior::None
            )
        };
        node.style().map_or([false; 2], |style| {
            [
                keeps(style.groups.overscroll_behavior_x()),
                keeps(style.groups.overscroll_behavior_y()),
            ]
        })
    }

    /// The scroller which unconsumed scroll is transferred to: the node's parent, or the
    /// viewport once the chain runs out of nodes.
    fn next_scroller_in_chain(&self, target: ScrollTarget) -> Option<ScrollTarget> {
        match target {
            ScrollTarget::Viewport => None,
            ScrollTarget::Node(node_id) => Some(
                self.nodes
                    .get(node_id)
                    .and_then(|node| node.parent)
                    .map_or(ScrollTarget::Viewport, ScrollTarget::Node),
            ),
        }
    }

    /// Resolve a scroll target to the scroller which actually moves: the root element scrolls
    /// the viewport, per the CSS overflow propagation rules.
    pub(crate) fn canonical_scroll_target(&self, target: ScrollTarget) -> ScrollTarget {
        match target {
            ScrollTarget::Node(node_id)
                if self.try_root_element().is_some_and(|el| el.id == node_id) =>
            {
                ScrollTarget::Viewport
            }
            target => target,
        }
    }

    /// acrender: `offset` in a whole number of device pixels, which layouts are as large as (all but what a
    /// float is out by)
    fn on_whole_pixels(&self, offset: Point<f64>) -> Point<f64> {
        Point {
            x: self.whole_pixels(offset.x),
            y: self.whole_pixels(offset.y),
        }
    }

    fn whole_pixels(&self, at: f64) -> f64 {
        let scale = f64::from(self.viewport.scale());
        let whole = (at * scale + 0.5).floor();
        match (whole - at * scale).abs() < 1e-3 {
            true => at,
            false => whole / scale,
        }
    }

    /// Write a scroll target's offset (which must already be clamped to its scrollable
    /// range), dispatching a `scroll` event and returning whether the offset changed.
    ///
    /// acrender: as in Chrome the offset is a whole number of device pixels
    pub(crate) fn write_scroll_offset(
        &mut self,
        target: ScrollTarget,
        offset: Point<f64>,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> bool {
        let target = self.canonical_scroll_target(target);
        let moved = self.put_scroll_offset(target, offset, dispatch_event);
        if moved {
            self.scroll_news.scrolled(target);
            self.scroll_snap.moved(target);
        }
        moved
    }

    /// `write_scroll_offset` without a word to the page
    fn put_scroll_offset(
        &mut self,
        target: ScrollTarget,
        offset: Point<f64>,
        dispatch_event: &mut dyn FnMut(DomEvent),
    ) -> bool {
        let whole = self.on_whole_pixels(offset);
        match target {
            ScrollTarget::Viewport => {
                let offset = whole;
                let initial = self.viewport_scroll();
                self.set_viewport_scroll(offset);
                if offset == initial {
                    return false;
                }

                if let Some(root) = self.try_root_element() {
                    let root_id = root.id;
                    let size = self.viewport_scroll_size();
                    let scale = self.viewport.scale() as f64;
                    let event = BlitzScrollEvent {
                        scroll_top: offset.y,
                        scroll_left: offset.x,
                        scroll_width: size.width.round() as i32,
                        scroll_height: size.height.round() as i32,
                        client_width: (self.viewport.window_size.0 as f64 / scale) as i32,
                        client_height: (self.viewport.window_size.1 as f64 / scale) as i32,
                    };
                    dispatch_event(DomEvent::new(root_id, DomEventData::Scroll(event)));
                }

                self.shell_provider.request_redraw();
                true
            }
            ScrollTarget::Node(node_id) if self.text_field_scroll(node_id).is_some() => {
                let moved = self.scroll_text_field(node_id, offset);
                if moved {
                    self.show_scrollbars(node_id);
                    self.shell_provider.request_redraw();
                }
                moved
            }
            ScrollTarget::Node(node_id) => {
                let Some(node) = self.nodes.get_mut(node_id) else {
                    return false;
                };

                let offset = whole;
                let initial = *node.scroll_offset();
                *node.scroll_offset_mut() = offset;
                if offset == initial {
                    return false;
                }
                // acrender: remembered for clamp_scroll_offsets
                match offset == Point::ZERO {
                    true => self.scrolled_nodes.remove(&node_id),
                    false => self.scrolled_nodes.insert(node_id),
                };

                self.nodes.bump_geometry_generation();
                self.update_sticky_offsets();
                let layout = *self.nodes[node_id].final_layout();
                let event = BlitzScrollEvent {
                    scroll_top: offset.y,
                    scroll_left: offset.x,
                    scroll_width: layout.scroll_width().round() as i32,
                    scroll_height: layout.scroll_height().round() as i32,
                    client_width: layout.size.width.round() as i32,
                    client_height: layout.size.height.round() as i32,
                };
                dispatch_event(DomEvent::new(node_id, DomEventData::Scroll(event)));

                self.show_scrollbars(node_id);
                self.shell_provider.request_redraw();
                true
            }
        }
    }

    /// acrender: keep scroll positions inside the scrolling area after layout changed it (CSSOM View:
    /// a scrolling box's position is clamped when its scrolling area shrinks). Without this a box whose
    /// content got shorter stays scrolled past its end, showing nothing at the top, and is no longer
    /// scrollable to get back. The embedder sees the new offsets like any other scroll.
    pub(crate) fn clamp_scroll_offsets(&mut self) -> bool {
        let mut clamped_any = self.shelve_scroll_offsets();
        let nodes: Vec<NodeId> = self.scrolled_nodes.iter().copied().collect();
        for node_id in nodes {
            if self.nodes.get(node_id).is_none() {
                self.scrolled_nodes.remove(&node_id);
                continue;
            }
            let (current, range) = self.scroll_state(ScrollTarget::Node(node_id), true);
            if self.clamp_text_field(node_id) {
                continue;
            }
            let clamped = range.clamp(current);
            if clamped != current {
                *self.nodes[node_id].scroll_offset_mut() = clamped;
                self.scroll_news.laid(ScrollTarget::Node(node_id), current);
                clamped_any = true;
                if clamped == Point::ZERO {
                    self.scrolled_nodes.remove(&node_id);
                }
            }
        }
        let (current, range) = self.scroll_state(ScrollTarget::Viewport, true);
        let clamped = range.clamp(current);
        if clamped != current {
            self.set_viewport_scroll(clamped);
            self.scroll_news.laid(ScrollTarget::Viewport, current);
            clamped_any = true;
        } else if clamped_any {
            self.update_sticky_offsets();
        }
        clamped_any
    }

    pub fn scroll_node_by<F: FnMut(DomEvent)>(
        &mut self,
        node_id: NodeId,
        x: f64,
        y: f64,
        dispatch_event: F,
    ) {
        self.scroll_node_by_has_changed(node_id, x, y, dispatch_event);
    }

    /// Scroll a node by given x and y
    /// Will bubble scrolling up to parent node once it can no longer scroll further
    /// If we're already at the root node, bubbles scrolling up to the viewport
    pub fn scroll_node_by_has_changed<F: FnMut(DomEvent)>(
        &mut self,
        node_id: NodeId,
        x: f64,
        y: f64,
        mut dispatch_event: F,
    ) -> bool {
        self.scroll(
            ScrollRequest {
                target: ScrollTarget::Node(node_id),
                // A user-facing scroll delta moves the content, i.e. the opposite direction
                // to the scroll offset.
                amount: ScrollAmount::By(Point { x: -x, y: -y }),
                overflow: ScrollOverflow::Chain,
                source: ScrollSource::User,
                behavior: ScrollBehavior::Instant,
                interrupt_animation: true,
            },
            &mut dispatch_event,
        )
    }

    pub fn scroll_viewport_by(&mut self, x: f64, y: f64) {
        self.scroll_viewport_by_has_changed(x, y);
    }

    /// Scroll the viewport by the given values
    pub fn scroll_viewport_by_has_changed(&mut self, x: f64, y: f64) -> bool {
        self.scroll(
            ScrollRequest {
                target: ScrollTarget::Viewport,
                amount: ScrollAmount::By(Point { x: -x, y: -y }),
                overflow: ScrollOverflow::Chain,
                source: ScrollSource::User,
                behavior: ScrollBehavior::Instant,
                interrupt_animation: true,
            },
            &mut |_| {},
        )
    }

    /// acrender: how long (in seconds) a smooth scroll over `distance` px takes: longer the farther
    /// it goes, as measured in Chrome
    fn smooth_scroll_duration(distance: f64) -> f64 {
        (distance.sqrt() / 48.0).min(2.0)
    }

    /// Returns the current scroll offset and the offsets that can be scrolled to for the given
    /// scroll target. `include_hidden` controls whether
    /// `overflow: hidden` axes count as scrollable (they do for programmatic scrolls,
    /// which apply to any scrolling box, but not for user scrolls).
    pub(crate) fn scroll_state(
        &self,
        target: ScrollTarget,
        include_hidden: bool,
    ) -> (Point<f64>, ScrollRange) {
        // An axis with a non-scrolling overflow value has no scrollable range, even when its
        // content overflows.
        let scrollable = |overflow| match overflow {
            Overflow::Scroll | Overflow::Auto => true,
            Overflow::Hidden => include_hidden,
            _ => false,
        };
        match self.canonical_scroll_target(target) {
            ScrollTarget::Viewport => {
                // The viewport scrolls the root element's scrollable overflow, which includes
                // both the root element itself and any content which overflows it (e.g. when
                // the root element has a fixed height but its content is taller). A document
                // without a root element has no scrollable content.
                let Some(root) = self.try_root_element() else {
                    return (self.viewport_scroll(), ScrollRange::NONE);
                };
                let port = self.scroll_port(ScrollTarget::Viewport);
                let content = Self::content_of_root(root);
                let reversed = self.viewport_is_reversed();
                // acrender: in an axis whose overflow (the one it takes from the root or the body)
                // lets it scroll
                let overflow = self.viewport_overflow();
                let extent = |overflow, reversed, start: f64, end: f64, port: f64| match (
                    scrollable(overflow),
                    reversed,
                ) {
                    (false, _) => 0.0,
                    (true, true) => (-start).max(0.0),
                    (true, false) => (end - port).max(0.0),
                };
                let extent = Point {
                    x: extent(overflow.x, reversed.x, content.x0, content.x1, port.width),
                    y: extent(overflow.y, reversed.y, content.y0, content.y1, port.height),
                };
                (self.viewport_scroll(), ScrollRange::new(extent, reversed))
            }
            ScrollTarget::Node(node_id) => {
                let Some(node) = self.nodes.get(node_id) else {
                    return (Point::ZERO, ScrollRange::NONE);
                };
                let field = node.element_data().and_then(|e| e.text_input_data());
                if let Some((input, range)) = field.zip(node.text_field_range()) {
                    return (input.scroll_offset, range);
                }

                // acrender: by its used overflow: the element whose overflow the viewport takes
                // has no scrolling box of its own
                let overflow = node.used_overflow();
                let (can_x_scroll, can_y_scroll) = (scrollable(overflow.x), scrollable(overflow.y));
                let extent = Point {
                    x: match can_x_scroll {
                        true => node.final_layout().scroll_width() as f64,
                        false => 0.0,
                    },
                    y: match can_y_scroll {
                        true => node.final_layout().scroll_height() as f64,
                        false => 0.0,
                    },
                };
                let reversed = node.final_layout().scrollable_overflow_rect.is_reversed();
                (*node.scroll_offset(), ScrollRange::new(extent, reversed))
            }
        }
    }

    /// acrender: what the root element's box and all in it take up, from the top left of the page
    fn content_of_root(root: &crate::Node) -> kurbo::Rect {
        let layout = root.final_layout();
        let overflow = layout.scrollable_overflow_rect;
        let (left, top) = (
            layout.location.x + layout.border.left,
            layout.location.y + layout.border.top,
        );
        kurbo::Rect::new(
            f64::from(layout.location.x.min(left + overflow.left())),
            f64::from(layout.location.y.min(top + overflow.top())),
            f64::from(layout.size.width.max(overflow.right())),
            f64::from(layout.size.height.max(overflow.bottom())),
        )
    }

    /// acrender: the size of the viewport's scrolling area: the viewport with what goes on past it
    pub fn viewport_scroll_size(&self) -> kurbo::Size {
        let port = self.scroll_port(ScrollTarget::Viewport);
        let Some(root) = self.try_root_element() else {
            return port;
        };
        let content = Self::content_of_root(root);
        let reversed = self.viewport_is_reversed();
        let axis = |reversed: bool, start: f64, end: f64, port: f64| match reversed {
            true => port + (-start).max(0.0),
            false => port.max(end),
        };
        kurbo::Size::new(
            axis(reversed.x, content.x0, content.x1, port.width),
            axis(reversed.y, content.y0, content.y1, port.height),
        )
    }

    /// acrender: the axes in which the page starts at the far end of the viewport: right to left as
    /// the body (or the root element, when it says so itself) is written
    pub(crate) fn viewport_is_reversed(&self) -> taffy::Point<bool> {
        let flow = self.flow_of(ScrollTarget::Viewport);
        let reversed = |axis| match axis == flow.block {
            true => flow.block_reversed,
            false => flow.inline_reversed,
        };
        taffy::Point {
            x: reversed(0),
            y: reversed(1),
        }
    }

    /// Start a smooth (animated) scroll towards the given absolute scroll offset. The
    /// animation is advanced each frame in [`BaseDocument::resolve_scroll_animation`].
    fn start_scroll_animation(&mut self, target: ScrollTarget, end: Point<f64>, by_user: bool) {
        // (one that goes there already goes on)
        if self.scroll_animation_end(target) == Some(end) {
            return;
        }
        let start = self.scroll_state(target, true).0;
        self.stop_scroll_animation(target);
        if start == end {
            return;
        }
        self.scroll_serial = self.scroll_serial.wrapping_add(1).max(1);
        self.scroll_animations.push(ScrollToState {
            target,
            start,
            end,
            start_time: None,
            duration: Self::smooth_scroll_duration(
                (end.x - start.x).abs().max((end.y - start.y).abs()),
            ),
            by_user,
            id: self.scroll_serial,
            awaited: false,
        });

        // Ensure the frame loop runs so the animation is driven to completion.
        self.shell_provider.request_redraw();
    }

    /// acrender: `target` does not go on to where the smooth scroll that is running ends
    pub(crate) fn stop_scroll_animation(&mut self, target: ScrollTarget) {
        let stopped = self
            .scroll_animations
            .extract_if(.., |of| of.target == target);
        let told = stopped.filter(|of| of.awaited).map(|of| (of.id, true));
        self.finished_scrolls.extend(told);
    }

    /// acrender: the smooth scroll of `target` that is running, for someone who waits for its end
    fn awaited_scroll(&mut self, target: ScrollTarget) -> Option<u32> {
        let target = self.canonical_scroll_target(target);
        let running = self.scroll_animations.iter_mut();
        let running = running.into_iter().find(|of| of.target == target)?;
        running.awaited = true;
        Some(running.id)
    }

    /// acrender: whether `take_finished_scrolls` has something to give
    pub fn has_finished_scrolls(&self) -> bool {
        !self.finished_scrolls.is_empty()
    }

    /// acrender: the smooth scrolls of those `scroll_to`, `scroll_by` and `scroll_into_view` told
    /// of that are over since the last call, each with whether another one cut it short
    pub fn take_finished_scrolls(&mut self) -> Vec<(u32, bool)> {
        std::mem::take(&mut self.finished_scrolls)
    }

    /// acrender: where the smooth scroll of `target` that is running ends
    pub(crate) fn scroll_animation_end(&self, target: ScrollTarget) -> Option<Point<f64>> {
        let running = self.scroll_animations.iter().find(|of| of.target == target);
        running.map(|running| running.end)
    }

    /// acrender: the smooth scroll of `target` that is running ends at `end`
    pub(crate) fn redirect_scroll_animation(&mut self, target: ScrollTarget, end: Point<f64>) {
        for running in &mut self.scroll_animations {
            if running.target == target {
                running.end = end;
            }
        }
    }

    /// acrender: a layout moved what `target` shows by `by`, and with it all of the smooth scroll
    /// that is running
    pub(crate) fn shift_scroll_animation(&mut self, target: ScrollTarget, by: Point<f64>) {
        for running in &mut self.scroll_animations {
            if running.target == target {
                for at in [&mut running.start, &mut running.end] {
                    at.x += by.x;
                    at.y += by.y;
                }
            }
        }
    }

    fn should_scroll_smoothly(&self, target: ScrollTarget, behavior: ScrollBehavior) -> bool {
        match behavior {
            ScrollBehavior::Auto => {
                let styled_node = match target {
                    ScrollTarget::Node(node_id) => self.nodes.get(node_id),
                    ScrollTarget::Viewport => self.try_root_element(),
                };
                styled_node.is_some_and(|node| {
                    node.style().is_some_and(|style| {
                        *style.groups.scroll_behavior()
                            == acss::properties::keywords::ScrollBehavior::Smooth
                    })
                })
            }
            ScrollBehavior::Instant | ScrollBehavior::Drag => false,
            ScrollBehavior::Smooth => true,
        }
    }

    /// Scroll an element to the given absolute scroll offset in CSS pixels.
    ///
    /// Unlike a user-initiated scroll, a programmatic scroll targets exactly one scroller:
    /// scroll the element cannot consume is discarded rather than transferred to an ancestor.
    ///
    /// acrender: the smooth scroll that takes it there, if one does (`take_finished_scrolls`).
    pub fn scroll_to(
        &mut self,
        node_id: NodeId,
        x: f64,
        y: f64,
        behavior: ScrollBehavior,
    ) -> Option<u32> {
        self.scroll_programmatically(node_id, ScrollAmount::To(Point { x, y }), behavior)
    }

    /// Scroll an element by the given relative offset in CSS pixels.
    /// acrender: as with `scroll_to`, the smooth scroll that takes it there.
    pub fn scroll_by(
        &mut self,
        node_id: NodeId,
        x: f64,
        y: f64,
        behavior: ScrollBehavior,
    ) -> Option<u32> {
        self.scroll_programmatically(node_id, ScrollAmount::By(Point { x, y }), behavior)
    }

    fn scroll_programmatically(
        &mut self,
        node_id: NodeId,
        amount: ScrollAmount,
        behavior: ScrollBehavior,
    ) -> Option<u32> {
        self.nodes.get(node_id)?;

        self.scroll(
            ScrollRequest {
                target: ScrollTarget::Node(node_id),
                amount,
                overflow: ScrollOverflow::Clamp,
                source: ScrollSource::Programmatic,
                behavior,
                interrupt_animation: true,
            },
            &mut |_| {},
        );
        self.awaited_scroll(ScrollTarget::Node(node_id))
    }

    /// Resolve a URL fragment (the `#...` part of a URL) to a scroll target.
    ///
    /// Returns `None` if the fragment matches no element and is not a top-of-document
    /// fragment. Otherwise returns `Some(target)`, where `target` is `Some(node_id)` for
    /// the element to scroll to, or `None` to scroll to the top of the document (matching
    /// browser behaviour for empty and `top` fragments).
    pub(crate) fn resolve_fragment_scroll_target(&self, fragment: &str) -> Option<Option<NodeId>> {
        // Fragments are percent-encoded in URLs (e.g. `%20`); decode before matching.
        let decoded = percent_encoding::percent_decode_str(fragment)
            .decode_utf8_lossy()
            .into_owned();

        if !decoded.is_empty() {
            if let Some(node_id) = self.get_fragment_target(&decoded) {
                return Some(Some(node_id));
            }
        }

        // An empty fragment, or the special "top" fragment when no matching element exists,
        // scrolls to the top of the document.
        if decoded.is_empty() || decoded.eq_ignore_ascii_case("top") {
            return Some(None);
        }

        None
    }

    fn scroll_to_fragment_with_behavior(
        &mut self,
        fragment: &str,
        behavior: ScrollBehavior,
    ) -> bool {
        match self.resolve_fragment_scroll_target(fragment) {
            Some(Some(node_id)) => {
                self.scroll_into_view(
                    node_id,
                    behavior,
                    ScrollLogicalPosition::Start,
                    ScrollLogicalPosition::Nearest,
                    ScrollContainer::All,
                );
                true
            }
            Some(None) => {
                let root_id = self.root_element().id;
                self.scroll_to(root_id, 0.0, 0.0, behavior);
                true
            }
            None => false,
        }
    }

    /// Scroll to the element targeted by the given URL fragment (the `#...` part of a URL).
    ///
    /// An empty fragment (or a `top` fragment that matches no element) scrolls to the top
    /// of the document, matching browser behaviour. Returns `true` if a scroll target was
    /// found.
    pub fn scroll_to_fragment(&mut self, fragment: &str) -> bool {
        self.scroll_to_fragment_with_behavior(fragment, ScrollBehavior::Auto)
    }

    /// Like [`BaseDocument::scroll_to_fragment`], but animates the viewport towards the
    /// target instead of jumping instantly. Returns `true` if a scroll target was found.
    pub fn scroll_to_fragment_smooth(&mut self, fragment: &str) -> bool {
        self.scroll_to_fragment_with_behavior(fragment, ScrollBehavior::Smooth)
    }

    /// Move everything that scrolls smoothly on to where it is at the time of this frame
    pub fn resolve_scroll_animation(&mut self) {
        let now = self.animation_clock;
        for mut running in std::mem::take(&mut self.scroll_animations) {
            let start_time = *running.start_time.get_or_insert(now);
            // Normalised progress through the animation, clamped to [0, 1].
            let progress = if running.duration <= 0.0 {
                1.0
            } else {
                ((now - start_time) / running.duration).clamp(0.0, 1.0)
            };
            let eased = ease_in_out_cubic(progress);
            let scale = f64::from(self.viewport.scale());
            // (to the very pixel on the way, or it would go back by what an offset may be out)
            let passes = |from: f64, to: f64| match progress < 1.0 {
                true => ((from + (to - from) * eased) * scale).round() / scale,
                false => to,
            };
            let at = self.scroll_state(running.target, true).1.clamp(Point {
                x: passes(running.start.x, running.end.x),
                y: passes(running.start.y, running.end.y),
            });
            if self.write_scroll_offset(running.target, at, &mut |_| {}) {
                self.scroll_anchors_scrolled(running.target);
            }
            if progress < 1.0 {
                self.scroll_animations.push(running);
            } else if running.awaited {
                self.finished_scrolls.push((running.id, false));
            }
        }
    }
}

#[cfg(test)]
mod tests;
