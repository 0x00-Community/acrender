//! acrender: what the user does with what goes with scroll containers (css-overflow-5): which markers
//! and buttons the focus stops at, and where they take their container to.

use acss::properties::keywords::Visibility;
use acss::values::scroll::SnapAlign;
use acss::{Pseudo, ScrollSide, State};

use super::{
    ScrollAmount, ScrollBehavior, ScrollContainer, ScrollLogicalPosition, ScrollOverflow,
    ScrollRequest, ScrollSource, ScrollTarget,
};
use crate::BaseDocument;
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// The markers of a group
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MarkerGroup {
    /// The scroll container the group is of
    pub scroller: NodeId,
    /// The elements they are of, in order
    pub elements: Vec<NodeId>,
    /// Of which of them the current one is
    pub current: Option<NodeId>,
    /// They work like tabs: only the current one is stopped at, and it keeps the focus
    pub tabs: bool,
}

impl BaseDocument {
    /// The group of markers of `scroller`
    pub fn marker_group(&self, scroller: NodeId) -> Option<MarkerGroup> {
        self.scroll_part_of(scroller, Pseudo::ScrollMarkerGroup)?;
        let style = self.nodes.get(scroller)?.style()?;
        let elements = self.marked_in(scroller);
        let is_current = |element: &&NodeId| {
            self.part_is(**element, Pseudo::ScrollMarker, State::TARGET_CURRENT)
        };
        Some(MarkerGroup {
            scroller,
            current: elements.iter().find(is_current).copied(),
            tabs: style.groups.scroll_marker_group().tabs == Some(true),
            elements,
        })
    }

    /// The scroll container whose group the marker of `element` is in
    pub fn marked_by(&self, element: NodeId) -> Option<NodeId> {
        let marker = self.scroll_part_of(element, Pseudo::ScrollMarker)?;
        let group = self.nodes.get(marker)?.parent?;
        Some(self.scroll_part(group)?.0)
    }

    /// The scroll container that `part` goes with
    pub(crate) fn container_of_part(&self, part: NodeId) -> Option<NodeId> {
        match self.scroll_part(part)? {
            (element, Pseudo::ScrollMarker) => self.marked_by(element),
            (element, _) => Some(element),
        }
    }

    /// Whether `pseudo` of `element` is a marker or a button that can have the focus
    pub fn scroll_part_takes_focus(&self, element: NodeId, pseudo: Pseudo) -> bool {
        let part = self.scroll_part_of(element, pseudo);
        let Some(part) = part.and_then(|part| self.nodes.get(part)) else {
            return false;
        };
        let shown = part
            .style()
            .is_some_and(|style| *style.groups.visibility() == Visibility::Visible);
        shown
            && pseudo != Pseudo::ScrollMarkerGroup
            && !part.is_inert()
            && !self.part_is(element, pseudo, State::DISABLED)
    }

    /// Scrolls so that `element` is seen as its `scroll-snap-align` says, or at the start, in the
    /// container whose group has its marker, but nothing around that. Whether it has a marker
    pub fn activate_scroll_marker(&mut self, element: NodeId) -> bool {
        let Some(container) = self.marked_by(element) else {
            return false;
        };
        let scroller = self.scroller_of_container(container);
        if !self.scrollers_around(element).contains(&scroller) {
            return true;
        }
        let align = self.nodes.get(element).and_then(|node| node.style());
        let align = align.map(|style| *style.groups.scroll_snap_align());
        let position = |align: Option<SnapAlign>| match align {
            Some(SnapAlign::Center) => ScrollLogicalPosition::Center,
            Some(SnapAlign::End) => ScrollLogicalPosition::End,
            _ => ScrollLogicalPosition::Start,
        };
        self.scroll_into_view(
            element,
            ScrollBehavior::Auto,
            position(align.map(|align| align.block)),
            position(align.map(|align| align.inline)),
            match scroller {
                ScrollTarget::Node(id) => ScrollContainer::UpTo(id),
                ScrollTarget::Viewport => ScrollContainer::All,
            },
        );
        true
    }

    /// Scrolls `element` by a page to the `side` one of its buttons is for. Whether it has that
    /// button and can be scrolled at all
    pub fn activate_scroll_button(&mut self, element: NodeId, side: ScrollSide) -> bool {
        let button = self.scroll_part_of(element, Pseudo::ScrollButton(side));
        let button = button.filter(|_| self.is_scroll_container_of_parts(element));
        let Some((scroller, side)) = button.and_then(|_| self.scrolled_by(element, side)) else {
            return false;
        };
        let at = self.scroll_state(scroller, true).0;
        let to = self.button_course(scroller, side).to;
        self.scroll(
            ScrollRequest {
                target: scroller,
                amount: ScrollAmount::By(Point {
                    x: to.x - at.x,
                    y: to.y - at.y,
                }),
                overflow: ScrollOverflow::Clamp,
                source: ScrollSource::Programmatic,
                behavior: ScrollBehavior::Auto,
                interrupt_animation: true,
            },
            &mut |_| {},
        );
        true
    }
}
