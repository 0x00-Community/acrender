//! acrender: scrolling an element into view (CSSOM View): every scroller around it, from the
//! innermost to the viewport, goes to where the element is aligned in what it shows.

use kurbo::{Rect, Vec2};

use super::geometry::{Flow, Span, along, between};
use super::{
    ScrollAmount, ScrollBehavior, ScrollLogicalPosition, ScrollOverflow, ScrollRequest,
    ScrollSource, ScrollTarget,
};
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// Which of the scrollers around an element show it
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ScrollContainer {
    #[default]
    All,
    Nearest,
    /// Those in this one, and it
    UpTo(NodeId),
}

/// The offset at which what is at `area` in the content is aligned as `position` says in the part
/// `region` of the scrollport; `current` is the offset now
fn aligned(current: f64, region: Span, area: Span, position: ScrollLogicalPosition) -> f64 {
    let (start, end) = (area.start - region.start, area.end - region.end);
    match position {
        ScrollLogicalPosition::Start => start,
        ScrollLogicalPosition::End => end,
        ScrollLogicalPosition::Center => (start + end) / 2.0,
        ScrollLogicalPosition::Nearest => {
            // all of it is seen, or it is all that is seen
            match (start - current) * (end - current) <= 0.0 {
                true => current,
                false if (start - current).abs() < (end - current).abs() => start,
                false => end,
            }
        }
        ScrollLogicalPosition::CenterIfHidden => {
            let hidden = area.end - region.start <= current || area.start - region.end >= current;
            let position = match hidden {
                true => ScrollLogicalPosition::Center,
                false => ScrollLogicalPosition::Nearest,
            };
            aligned(current, region, area, position)
        }
    }
}

fn reversed(position: ScrollLogicalPosition) -> ScrollLogicalPosition {
    match position {
        ScrollLogicalPosition::Start => ScrollLogicalPosition::End,
        ScrollLogicalPosition::End => ScrollLogicalPosition::Start,
        other => other,
    }
}

/// What `port` shows of `area`, or the edge of it `area` is past
fn kept_in(area: Rect, port: Rect) -> Rect {
    Rect::new(
        between(area.x0, port.x0, port.x1),
        between(area.y0, port.y0, port.y1),
        between(area.x1, port.x0, port.x1),
        between(area.y1, port.y0, port.y1),
    )
}

impl BaseDocument {
    /// The padding box of the scroller `node` in the content of `scroller`, which is around it
    fn port_in_scroller(&self, node: NodeId, scroller: ScrollTarget) -> Option<Rect> {
        let rect = self.box_in_scroller(node, scroller)?;
        let (_, layout) = self.physical_unrounded_geometry(node);
        let border = layout.border;
        Some(Rect::new(
            rect.x0 + f64::from(border.left),
            rect.y0 + f64::from(border.top),
            rect.x1 - f64::from(border.right),
            rect.y1 - f64::from(border.bottom),
        ))
    }

    /// Scroll everything around `node_id` that scrolls, or only the innermost, so that it has the
    /// requested alignment in its block and its inline axis. The smooth scrolls that take it there
    /// (`take_finished_scrolls`)
    pub fn scroll_into_view(
        &mut self,
        node_id: NodeId,
        behavior: ScrollBehavior,
        block: ScrollLogicalPosition,
        inline: ScrollLogicalPosition,
        container: ScrollContainer,
    ) -> Vec<u32> {
        let mut started = Vec::new();
        let Some(node) = self.nodes.get(node_id) else {
            return started;
        };
        if node.is_in_hidden_contents()
            || node.is_element() && node.style().is_none_or(|style| style.is_display_none())
        {
            return started;
        }
        let mut positions = [inline, block];
        if let Some(style) = node.style() {
            let flow = Flow::of(style);
            positions[flow.block] = match flow.block_reversed {
                true => reversed(block),
                false => block,
            };
            positions[1 - flow.block] = match flow.inline_reversed {
                true => reversed(inline),
                false => inline,
            };
        }
        // how far the animations started here are still to move the element
        let mut pending = Vec2::ZERO;
        // the scrollers in between, each with what was pending once it scrolled
        let mut within: Vec<(NodeId, Vec2)> = Vec::new();
        let mut inside = node_id;
        loop {
            let (scroller, moves) = match self.scroller_of(inside) {
                Some(scroller) => (self.canonical_scroll_target(scroller), [true; 2]),
                // what stays while the page scrolls may be placed by an anchor that does not
                None => match self.follows_page(inside) {
                    Some(moves) => (ScrollTarget::Viewport, moves),
                    None => break,
                },
            };
            let Some(mut area) = self.box_in_scroller(node_id, scroller) else {
                break;
            };
            area = area - pending;
            for (id, then) in &within {
                if let Some(port) = self.port_in_scroller(*id, scroller) {
                    area = kept_in(area, port - (pending - *then));
                }
            }
            let area = self.with_scroll_margin(node_id, area);
            let region = self.scroll_region(scroller);
            let current = self.scroll_state(scroller, true).0;
            let to = |axis: usize| {
                if !moves[axis] {
                    return along(current, axis);
                }
                aligned(
                    along(current, axis),
                    Span::of(region, axis),
                    Span::of(area, axis),
                    positions[axis],
                )
            };
            let amount = ScrollAmount::To(Point { x: to(0), y: to(1) });
            self.scroll(
                ScrollRequest {
                    target: scroller,
                    amount,
                    overflow: ScrollOverflow::Clamp,
                    source: ScrollSource::Programmatic,
                    behavior,
                    interrupt_animation: true,
                },
                &mut |_| {},
            );
            self.marker_states.aimed_at(scroller, node_id);
            started.extend(self.awaited_scroll(scroller));
            let last = match container {
                ScrollContainer::All => false,
                ScrollContainer::Nearest => true,
                ScrollContainer::UpTo(id) => scroller == ScrollTarget::Node(id),
            };
            if last {
                break;
            }
            if let Some(end) = self.scroll_animation_end(scroller) {
                let now = self.scroll_state(scroller, true).0;
                pending.x += end.x - now.x;
                pending.y += end.y - now.y;
            }
            match scroller {
                ScrollTarget::Node(id) => {
                    within.push((id, pending));
                    inside = id;
                }
                ScrollTarget::Viewport => break,
            }
        }
        started
    }

    /// Scroll `node_id` and everything around it that scrolls so that `rect` (of the window, in
    /// CSS pixels), which is in it, is seen: as little as that takes, and at once
    pub fn scroll_rect_into_view(&mut self, node_id: NodeId, mut rect: Rect) {
        let own = self.nodes.get(node_id).filter(|n| n.is_scroll_container());
        let mut next = own.map(|n| ScrollTarget::Node(n.id));
        let mut inside = node_id;
        loop {
            let found = next.take().or_else(|| self.scroller_of(inside));
            let (scroller, moves) = match found {
                Some(scroller) => (self.canonical_scroll_target(scroller), [true; 2]),
                None => match self.follows_page(inside) {
                    Some(moves) => (ScrollTarget::Viewport, moves),
                    None => return,
                },
            };
            let Some(origin) = self.content_origin(scroller) else {
                return;
            };
            let area = rect - Vec2::new(origin.x, origin.y);
            let region = self.scroll_region(scroller);
            let current = self.scroll_state(scroller, true).0;
            let to = |axis: usize| match moves[axis] {
                true => aligned(
                    along(current, axis),
                    Span::of(region, axis),
                    Span::of(area, axis),
                    ScrollLogicalPosition::Nearest,
                ),
                false => along(current, axis),
            };
            let amount = ScrollAmount::To(Point { x: to(0), y: to(1) });
            self.scroll(
                ScrollRequest {
                    target: scroller,
                    amount,
                    overflow: ScrollOverflow::Clamp,
                    source: ScrollSource::Programmatic,
                    behavior: ScrollBehavior::Instant,
                    interrupt_animation: true,
                },
                &mut |_| {},
            );
            let now = self.scroll_state(scroller, true).0;
            rect = rect - Vec2::new(now.x - current.x, now.y - current.y);
            match scroller {
                ScrollTarget::Node(id) => inside = id,
                ScrollTarget::Viewport => return,
            }
        }
    }
}
