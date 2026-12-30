//! acrender: the scrolls of the keyboard: by a line, by a page, to an end.

use super::geometry::{along, between};
use super::snap::{Course, SnapAim};
use super::{ScrollRange, ScrollTarget};
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// How far a key scrolls
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScrollStep {
    /// An arrow key
    Line,
    /// Space and the page keys
    Page,
    /// Home and End
    End,
}

/// As in Chrome
const LINE: f64 = 40.0;
/// The least part of what is seen that a page is, and how much of it (device px) at most is still seen
/// after
const PAGE: f64 = 0.875;
const OVERLAP: f64 = 40.0;

/// How far a page is where so much is seen on a screen of `scale`: whole device pixels, so that as many
/// pages back end where the first began
pub(super) fn page(port: f64, scale: f64) -> f64 {
    let port = port * scale;
    (port * PAGE).max(port - OVERLAP).floor() / scale
}

impl BaseDocument {
    /// Whether `node` is a box a user can scroll some way: not the viewport, nor a text field
    pub fn is_scrollable(&self, node: NodeId) -> bool {
        let (along_x, along_y) = self.scrollable_axes(node);
        along_x || along_y
    }

    /// Whether a user can scroll the box of `node` sideways, and up and down
    pub fn scrollable_axes(&self, node: NodeId) -> (bool, bool) {
        let scrolls = self.nodes.get(node).is_some_and(|node| {
            node.is_scroll_container() && node.style().is_some_and(|style| !style.is_display_none())
        });
        let target = ScrollTarget::Node(node);
        let range = self.scroll_state(target, false).1;
        let scrolls = scrolls
            && self.text_field_scroll(node).is_none()
            && self.canonical_scroll_target(target) == target;
        (
            scrolls && range.max.x - range.min.x >= 0.5,
            scrolls && range.max.y - range.min.y >= 0.5,
        )
    }

    /// A key scrolls by `step`, in the axis `vertical` says and `forward` or back, the first
    /// scroller at or around `from` that has any way to go there. Whether there was one
    pub fn scroll_by_step(
        &mut self,
        from: NodeId,
        vertical: bool,
        forward: bool,
        step: ScrollStep,
    ) -> bool {
        let axis = usize::from(vertical);
        let mut next = Some(ScrollTarget::Node(from));
        while let Some(target) = next {
            let target = self.canonical_scroll_target(target);
            if self.step_target(target, vertical, forward, step) {
                return true;
            }
            if self.keeps_overscroll(target)[axis] {
                return false;
            }
            next = self.next_scroller_in_chain(target);
        }
        false
    }

    /// Where `target` is scrolled to once the scroll that the user started is over, and how far it
    /// can go
    pub(crate) fn scroll_ahead(&self, target: ScrollTarget) -> (Point<f64>, ScrollRange) {
        let (current, range) = self.scroll_state(target, false);
        let running = self
            .scroll_animations
            .iter()
            .find(|of| of.target == target && of.by_user)
            .map(|of| of.end);
        (running.unwrap_or(current), range)
    }

    /// Scrolls `target`, and nothing around it, by `step`. Whether it could go that way
    pub(crate) fn step_target(
        &mut self,
        target: ScrollTarget,
        vertical: bool,
        forward: bool,
        step: ScrollStep,
    ) -> bool {
        let axis = usize::from(vertical);
        let (from, range) = self.scroll_ahead(target);
        let at = along(from, axis);
        let (least, most) = (along(range.min, axis), along(range.max, axis));
        if (forward && at < most - 0.5) || (!forward && at > least + 0.5) {
            let port = self.scroll_port(target);
            let port = if vertical { port.height } else { port.width };
            let by = match step {
                ScrollStep::Line => LINE,
                ScrollStep::Page => page(port, self.viewport.scale().into()),
                ScrollStep::End => most - least,
            };
            let end = between(at + if forward { by } else { -by }, least, most);
            let to = match vertical {
                true => Point { x: from.x, y: end },
                false => Point { x: end, y: from.y },
            };
            let end = self.snap(
                target,
                Course {
                    from,
                    to,
                    moves: [!vertical, vertical],
                    aim: match step {
                        ScrollStep::Line => SnapAim::Next,
                        ScrollStep::Page => SnapAim::Past,
                        ScrollStep::End => SnapAim::End,
                    },
                },
            );
            self.initial_scrolls.scrolled(target);
            if step != ScrollStep::End {
                self.scroll_states.went(target, from, end);
            }
            self.start_scroll_animation(target, end, true);
            return true;
        }
        false
    }
}

#[cfg(test)]
mod tests {
    use super::page;

    /// Chrome 159
    #[test]
    fn a_page_is_whole_device_pixels() {
        for (port, want) in [
            (100.0, 87.0),
            (101.0, 88.0),
            (300.0, 262.0),
            (403.0, 363.0),
            (1000.0, 960.0),
        ] {
            assert_eq!(page(port, 1.0), want, "{port}");
        }
        assert_eq!(page(100.0, 2.0), 87.5);
        assert_eq!(page(1000.0, 2.0), 980.0);
    }
}
