//! acrender: scroll anchoring (CSS Scroll Anchoring 1). What a reader sees keeps its place when a
//! layout changes something above it: before the layout each scrolled box picks a box it shows,
//! and after it scrolls by how far that one moved in its content.

use crate::maps::HashMap;

use acss::ComputedStyle;
use acss::properties::keywords::{Overflow, OverflowAnchor, Position};
use kurbo::{Rect, Size, Vec2};

use super::ScrollTarget;
use super::geometry::{Flow, Span, along};
use crate::BaseDocument;
use crate::node::{LinePiece, Node, TextLayout};
use crate::traits::node_id::NodeId;
use crate::util::Point;

/// How many adjustments that together went nowhere end the anchoring of a scroller until it is
/// scrolled: a page that moves its content whenever it is scrolled would go on forever
const ADJUSTMENTS: u32 = 20;
/// Less than this many px each, on average, is nowhere
const NOWHERE: f64 = 3.0;

#[derive(Default)]
pub(crate) struct ScrollAnchors {
    chosen: Vec<Anchor>,
    /// The geometry the anchors were picked in
    generation: Option<u64>,
    adjusted: Vec<Adjusted>,
    /// The scrollers a layout moved, not yet asked for
    moved: Vec<NodeId>,
}

/// The adjustments of a scroller since it was last scrolled
struct Adjusted {
    scroller: ScrollTarget,
    count: u32,
    /// How far they went
    sum: f64,
    /// What offsets in whole pixels left out of it
    left: f64,
}

struct Anchor {
    scroller: ScrollTarget,
    place: Place,
    flow: Flow,
    /// Where the anchor starts in the scroller's content, along its block axis
    at: f64,
    /// The anchor, the scroller and the boxes between them
    path: Vec<NodeId>,
    /// Whether one of those changed in a way that is meant to move it
    suppressed: bool,
}

/// What keeps its place
#[derive(Clone, Copy, Debug, PartialEq)]
enum Place {
    Box(NodeId),
    /// The `nth` piece of text of the element `of` in the lines of `root`
    Text {
        root: NodeId,
        of: NodeId,
        nth: usize,
    },
}

impl Place {
    /// The element it is, or is the text of
    fn node(self) -> NodeId {
        match self {
            Place::Box(node) | Place::Text { of: node, .. } => node,
        }
    }
}

impl ScrollAnchors {
    /// A script or a user scrolled `scroller`: another box is the anchor from now on
    pub(crate) fn scrolled(&mut self, scroller: ScrollTarget) {
        self.generation = None;
        self.adjusted
            .retain(|adjusted| adjusted.scroller != scroller);
    }

    /// The box `node` has another style: one that sizes or places it suppresses the adjustment
    fn restyled(&mut self, node: NodeId, old: Option<&ComputedStyle>, new: Option<&ComputedStyle>) {
        let mut changed = None;
        for anchor in &mut self.chosen {
            if !anchor.suppressed && anchor.path.contains(&node) {
                anchor.suppressed = *changed.get_or_insert_with(|| match (old, new) {
                    (Some(old), Some(new)) => moves(old, new),
                    _ => true,
                });
            }
        }
    }
}

/// Whether the change from `old` to `new` is one of those that suppress an adjustment
fn moves(old: &ComputedStyle, new: &ComputedStyle) -> bool {
    let (a, b) = (&old.groups, &new.groups);
    a.position() != b.position()
        || a.top() != b.top()
        || a.right() != b.right()
        || a.bottom() != b.bottom()
        || a.left() != b.left()
        || a.margin_top() != b.margin_top()
        || a.margin_right() != b.margin_right()
        || a.margin_bottom() != b.margin_bottom()
        || a.margin_left() != b.margin_left()
        || a.padding_top() != b.padding_top()
        || a.padding_right() != b.padding_right()
        || a.padding_bottom() != b.padding_bottom()
        || a.padding_left() != b.padding_left()
        || a.width() != b.width()
        || a.height() != b.height()
        || a.min_width() != b.min_width()
        || a.min_height() != b.min_height()
        || a.max_width() != b.max_width()
        || a.max_height() != b.max_height()
        || a.transform() != b.transform()
        || a.overflow_anchor() != b.overflow_anchor()
}

/// What a scroller's anchor is looked for in: the offsets it shows
struct View {
    scroller: ScrollTarget,
    flow: Flow,
    shown: Rect,
}

/// Whether a box and what is in it have no part in anchoring
fn excluded(style: &ComputedStyle) -> bool {
    style.is_display_none() || *style.groups.overflow_anchor() == OverflowAnchor::None
}

/// The lines of an inline root in the content of a scroller
struct Lines<'a> {
    text: &'a TextLayout,
    /// Where the content box of the root is
    corner: Vec2,
}

impl Lines<'_> {
    fn rect_of(&self, piece: &LinePiece) -> Rect {
        let scale = self.text.layout.scale();
        let shift = self.text.shift_of(piece.node);
        let rect = self.text.line_space().rect_to_box(taffy::Rect {
            left: piece.x0 / scale + shift.x,
            right: piece.x1 / scale + shift.x,
            top: piece.top / scale + shift.y,
            bottom: piece.bottom / scale + shift.y,
        });
        let rect = rect.map(f64::from);
        Rect::new(rect.left, rect.top, rect.right, rect.bottom).abs() + self.corner
    }
}

/// How much of a box the scroller shows
#[derive(PartialEq)]
enum Shown {
    Whole,
    Part,
    None,
}

impl BaseDocument {
    /// The scrollers a layout moved (scroll anchoring, scroll snapping) since the last call; the
    /// root element stands for the viewport
    pub fn take_scrolled_by_layout(&mut self) -> Vec<NodeId> {
        std::mem::take(&mut self.scroll_anchors.moved)
    }

    /// Moves `target` to `offset` for a layout, which tells no one but `take_scrolled_by_layout`
    pub(crate) fn move_scroller(&mut self, target: ScrollTarget, offset: Point<f64>) {
        let node = match target {
            ScrollTarget::Node(id) => Some(id),
            ScrollTarget::Viewport => self.try_root_element().map(|root| root.id),
        };
        if self.write_scroll_offset(target, offset, &mut |_| {}) {
            self.scroll_anchors.moved.extend(node);
        }
    }

    /// Picks the anchor of every scroller that is not at its start, from the last layout
    pub(crate) fn pick_scroll_anchors(&mut self) {
        let generation = self.nodes.geometry_generation();
        let still_there = |anchor: &Anchor| {
            anchor.path.iter().all(|id| {
                self.nodes
                    .get(*id)
                    .is_some_and(|node| node.flags.is_in_document())
            })
        };
        if self.scroll_anchors.generation == Some(generation)
            && self.scroll_anchors.chosen.iter().all(still_there)
        {
            return;
        }
        self.scroll_anchors.generation = Some(generation);
        let mut scrollers: Vec<ScrollTarget> = self
            .scrolled_nodes
            .iter()
            .map(|id| ScrollTarget::Node(*id))
            .collect();
        if self.viewport_scroll() != Point::ZERO {
            scrollers.push(ScrollTarget::Viewport);
        }
        let chosen = scrollers
            .into_iter()
            .filter_map(|scroller| self.scroll_anchor_of(scroller))
            .collect();
        self.scroll_anchors.chosen = chosen;
    }

    fn scroll_anchor_of(&self, scroller: ScrollTarget) -> Option<Anchor> {
        let gave_up = |of: &Adjusted| {
            of.scroller == scroller
                && of.count >= ADJUSTMENTS
                && of.sum.abs() / f64::from(of.count) < NOWHERE
        };
        if self.scroll_anchors.adjusted.iter().any(gave_up) {
            return None;
        }
        let style = self.scroller_style(scroller)?;
        let of_viewport = self
            .nodes
            .viewport_overflow_element()
            .filter(|_| scroller == ScrollTarget::Viewport)
            .and_then(|id| self.nodes.get(id)?.style());
        if excluded(style) || of_viewport.is_some_and(|style| excluded(style)) {
            return None;
        }
        let flow = self.flow_of(scroller);
        let offset = along(self.scroll_state(scroller, true).0, flow.block);
        if offset == 0.0 {
            return None;
        }
        let offset = self.scroll_state(scroller, true).0;
        let view = View {
            scroller,
            flow,
            shown: self.scroll_region(scroller) + Vec2::new(offset.x, offset.y),
        };
        let root = match scroller {
            ScrollTarget::Node(id) => id,
            ScrollTarget::Viewport => self.try_root_element()?.id,
        };
        let place = self
            .shown_editor(root, &view)
            .map(Place::Box)
            .or_else(|| self.anchor_in(root, &view))?;
        let mut at = place.node();
        let mut path = vec![at];
        if let Place::Text { root, .. } = place {
            while at != root {
                at = self.nodes.get(at)?.layout_parent.get()?;
                path.push(at);
            }
        }
        while at != root {
            at = self.placed_in(at)?;
            path.push(at);
        }
        // (the anonymous ones come and go with the layout)
        path.retain(|id| self.nodes.get(*id).is_some_and(|node| !node.is_anonymous()));
        Some(Anchor {
            scroller,
            place,
            flow,
            at: self.start_of(self.place_rect(place, &view)?, &view),
            path,
            suppressed: false,
        })
    }

    /// The first thing in `parent` that `view` shows: what it shows all of, or the innermost it
    /// shows part of
    fn anchor_in(&self, parent: NodeId, view: &View) -> Option<Place> {
        let node = self.nodes.get(parent)?;
        if node.leaves_contents_out() {
            return None;
        }
        if node.flags.is_inline_root() {
            return self.anchor_in_lines(node, view);
        }
        let children = node.layout_children.borrow();
        let mut found = children
            .iter()
            .flatten()
            .find_map(|&child| self.anchor_at(child, parent, view));
        // the boxes placed in this one that the walk of its children did not come by
        if found.is_none() {
            let hoisted = node.hoisted_children.borrow();
            found = hoisted
                .iter()
                .filter(|id| !children.iter().flatten().any(|child| child == *id))
                .find_map(|&child| self.anchor_at(child, parent, view));
        }
        found
    }

    /// `node`, or something in it, for an anchor; `parent` is the box it is laid out in
    fn anchor_at(&self, node: NodeId, parent: NodeId, view: &View) -> Option<Place> {
        let child = self
            .nodes
            .get(node)
            .filter(|node| node.flags.is_in_document() || node.is_anonymous())?;
        if self.is_excluded(node, parent) || !self.can_anchor(node, view.scroller) {
            return None;
        }
        let inside = || crate::with_stack(|| self.anchor_in(node, view));
        if child.is_anonymous() {
            return inside();
        }
        match self.shown_in(self.reach_of(node, view)?, view) {
            Shown::None => None,
            Shown::Whole => Some(Place::Box(node)),
            Shown::Part if self.scrolls_itself(child) => Some(Place::Box(node)),
            Shown::Part => inside().or(Some(Place::Box(node))),
        }
    }

    /// Whether what is in `node` moves in it
    fn scrolls_itself(&self, node: &Node) -> bool {
        let still = |range: super::ScrollRange| range.min == range.max;
        node.is_scroll_container() && !still(self.scroll_state(ScrollTarget::Node(node.id), true).1)
    }

    /// The first text or box in the lines of `root` that `view` shows
    fn anchor_in_lines(&self, root: &Node, view: &View) -> Option<Place> {
        let mut first: Option<(f64, Place)> = None;
        let mut offer = |rect: Rect, place: Place| {
            let start =
                self.start_of(rect, view) * if view.flow.block_reversed { -1.0 } else { 1.0 };
            if first.is_none_or(|(before, _)| start < before) {
                first = Some((start, place));
            }
        };
        let lines = self.lines_of(root, view);
        let mut counts: HashMap<NodeId, usize> = HashMap::default();
        for (lines, piece) in lines
            .iter()
            .flat_map(|lines| lines.text.pieces.iter().map(move |piece| (lines, piece)))
            .filter(|(_, piece)| piece.run)
        {
            let count = counts.entry(piece.node).or_default();
            let nth = *count;
            *count += 1;
            let rect = lines.rect_of(piece);
            if self.shown_in(rect, view) == Shown::None || self.is_excluded(piece.node, root.id) {
                continue;
            }
            offer(
                rect,
                Place::Text {
                    root: root.id,
                    of: piece.node,
                    nth,
                },
            );
        }
        for &child in root.layout_children.borrow().iter().flatten() {
            if let Some(place) = self.anchor_at(child, root.id, view)
                && let Some(rect) = self.reach_of(child, view)
            {
                offer(rect, place);
            }
        }
        first.map(|(_, place)| place)
    }

    /// Whether `node`, or an element between it and `parent`, is kept out of anchoring
    fn is_excluded(&self, node: NodeId, parent: NodeId) -> bool {
        let mut current = Some(node);
        while let Some(node) = current.filter(|id| *id != parent) {
            let Some(node) = self.nodes.get(node) else {
                return true;
            };
            if node.style().is_some_and(|style| excluded(style)) {
                return true;
            }
            current = node.parent;
        }
        false
    }

    /// The text field or editable element with the focus, if `root` shows it: what is typed in
    /// stays where it is
    fn shown_editor(&self, root: NodeId, view: &View) -> Option<NodeId> {
        let node = self.nodes.get(self.focus_node_id?)?;
        let element = node.element_data()?;
        let editable = element.text_input_data().is_some() || element.own_editable() == Some(true);
        let inside = node.id != root && self.scroller_of(node.id) == Some(view.scroller);
        let shown = self.shown_in(self.reach_of(node.id, view)?, view);
        (editable && inside && shown != Shown::None).then_some(node.id)
    }

    /// Whether `node` moves with the content of `scroller`
    fn can_anchor(&self, node: NodeId, scroller: ScrollTarget) -> bool {
        self.nodes
            .get(node)
            .and_then(|node| node.style())
            .is_some_and(|style| match style.groups.position() {
                Position::Fixed | Position::Sticky => false,
                Position::Absolute => self.scroller_of(node) == Some(scroller),
                Position::Static | Position::Relative => true,
            })
    }

    /// Where a box or a text that takes `rect` starts, from where the content of the scroller does
    fn start_of(&self, rect: Rect, view: &View) -> f64 {
        let span = Span::of(rect, view.flow.block);
        match view.flow.block_reversed {
            true => {
                let port = self.scroll_port(view.scroller).to_rect();
                span.end - Span::of(port, view.flow.block).end
            }
            false => span.start,
        }
    }

    /// Where the content of `view`'s scroller is in the page
    fn origin_of(&self, view: &View) -> Vec2 {
        let (page, origin) = (self.viewport_scroll(), self.content_origin(view.scroller));
        origin.map_or(Vec2::ZERO, |at| Vec2::new(at.x + page.x, at.y + page.y))
    }

    /// What `place` takes of the content of the scroller of `view`
    fn place_rect(&self, place: Place, view: &View) -> Option<Rect> {
        match place {
            Place::Box(id) => {
                self.nodes.get(id)?.try_layout_data()?;
                let (at, layout) = self.physical_unrounded_geometry(id);
                let size = Size::new(f64::from(layout.size.width), f64::from(layout.size.height));
                let at = (f64::from(at.x), f64::from(at.y));
                Some(Rect::from_origin_size(at, size) - self.origin_of(view))
            }
            Place::Text { root, of, nth } => {
                let rect_in = |root: &Node| {
                    let lines = self.lines_of(root, view)?;
                    let piece = lines.text.pieces.iter().filter(|piece| piece.run);
                    let piece = piece.filter(|piece| piece.node == of).nth(nth)?;
                    Some(lines.rect_of(piece))
                };
                // (a layout may have made the anonymous box the lines were in anew)
                let same = self.nodes.get(root).and_then(rect_in);
                same.or_else(|| rect_in(self.lines_around(of)?))
            }
        }
    }

    /// The inline root `node` is laid out in, unless it is not laid out
    fn lines_around(&self, node: NodeId) -> Option<&Node> {
        let mut node = self.nodes.get(node)?;
        while !node.flags.is_inline_root() {
            node = self.nodes.get(node.layout_parent.get()?)?;
        }
        Some(node)
    }

    /// The lines of `root`, in the content of the scroller of `view`; none when they are stacked
    /// across its block axis
    fn lines_of<'a>(&self, root: &'a Node, view: &View) -> Option<Lines<'a>> {
        let text = root.element_data()?.inline_layout_data.as_deref()?;
        let flow = root.style().map(|style| Flow::of(style))?;
        if flow.block != view.flow.block {
            return None;
        }
        let (at, layout) = self.physical_unrounded_geometry(root.id);
        let (border, padding) = (layout.border, layout.padding);
        let corner = Vec2::new(
            f64::from(at.x + border.left + padding.left),
            f64::from(at.y + border.top + padding.top),
        );
        let origin = self.origin_of(view);
        let scroll = *root.scroll_offset();
        let away = Vec2::new(origin.x + scroll.x, origin.y + scroll.y);
        Some(Lines {
            text,
            corner: corner - away,
        })
    }

    /// What the box `node` and all that overflows it take of the content of the scroller of `view`
    fn reach_of(&self, id: NodeId, view: &View) -> Option<Rect> {
        let own = self.place_rect(Place::Box(id), view)?;
        let node = self.nodes.get(id)?;
        let contained = taffy::CoreStyle::contain(&self.layout_style_of(node));
        if node.clips_overflow() || contained.contains_scrollable_overflow() {
            return Some(own);
        }
        let (_, layout) = self.physical_unrounded_geometry(id);
        let overflow = layout.scrollable_overflow_rect;
        let border = Vec2::new(f64::from(layout.border.left), f64::from(layout.border.top));
        let overflow = Rect::new(
            f64::from(overflow.left()),
            f64::from(overflow.top()),
            f64::from(overflow.right()),
            f64::from(overflow.bottom()),
        );
        Some(own.union(overflow + own.origin().to_vec2() + border))
    }

    /// How much of `rect` `view` shows
    fn shown_in(&self, rect: Rect, view: &View) -> Shown {
        if rect.width() <= 0.0 || rect.height() <= 0.0 {
            return Shown::None;
        }
        let shown = rect.intersect(view.shown);
        match shown.width() > 0.0 && shown.height() > 0.0 {
            false => Shown::None,
            true if shown == rect => Shown::Whole,
            true => Shown::Part,
        }
    }

    /// After a layout: every scroller whose anchor moved in its content moves with it.
    /// Whether any did
    pub(crate) fn follow_scroll_anchors(&mut self) -> bool {
        let mut any_moved = false;
        let mut chosen = std::mem::take(&mut self.scroll_anchors.chosen);
        chosen.retain_mut(|anchor| {
            let view = View {
                scroller: anchor.scroller,
                flow: anchor.flow,
                shown: Rect::ZERO,
            };
            let shown = self
                .nodes
                .get(anchor.place.node())
                .and_then(|node| node.style())
                .is_some_and(|style| !style.is_display_none());
            let scrolls = match anchor.scroller {
                ScrollTarget::Node(id) => self.is_scroll_container_of_parts(id),
                ScrollTarget::Viewport => true,
            };
            let place = self.place_rect(anchor.place, &view);
            let Some(rect) = place.filter(|_| shown && scrolls) else {
                return false;
            };
            let at = self.start_of(rect, &view);
            let by = at - anchor.at;
            anchor.at = at;
            if std::mem::take(&mut anchor.suppressed) || by.abs() < 1.0 / 64.0 {
                return true;
            }
            let of_it = |adjusted: &Adjusted| adjusted.scroller == anchor.scroller;
            let adjusted = &mut self.scroll_anchors.adjusted;
            let index = adjusted.iter().position(of_it).unwrap_or_else(|| {
                adjusted.push(Adjusted {
                    scroller: anchor.scroller,
                    count: 0,
                    sum: 0.0,
                    left: 0.0,
                });
                adjusted.len() - 1
            });
            let left = std::mem::take(&mut adjusted[index].left);
            let (before, range) = self.scroll_state(anchor.scroller, true);
            let mut wanted = before;
            match anchor.flow.block {
                0 => wanted.x += by + left,
                _ => wanted.y += by + left,
            }
            let wanted = range.clamp(wanted);
            let offset = self.on_whole_pixels(wanted);
            self.scroll_anchors.adjusted[index].left =
                along(wanted, anchor.flow.block) - along(offset, anchor.flow.block);
            if offset == before {
                return true;
            }
            any_moved = true;
            self.move_scroller(anchor.scroller, offset);
            self.shift_scroll_animation(
                anchor.scroller,
                Point {
                    x: offset.x - before.x,
                    y: offset.y - before.y,
                },
            );
            let adjusted = &mut self.scroll_anchors.adjusted[index];
            adjusted.count += 1;
            adjusted.sum += by;
            true
        });
        self.scroll_anchors.chosen = chosen;
        any_moved
    }

    /// The box `node` has another style. One that goes in or out of the flow moves what is after it
    /// on purpose, as one of the anchor's own boxes does with a new place or size
    pub(crate) fn scroll_anchors_restyled(
        &mut self,
        node: NodeId,
        old: Option<&ComputedStyle>,
        new: Option<&ComputedStyle>,
    ) {
        if self.scroll_anchors.chosen.is_empty() {
            return;
        }
        self.scroll_anchors.restyled(node, old, new);
        let in_flow = |style: Option<&ComputedStyle>| {
            style.map(|style| {
                !matches!(
                    style.groups.position(),
                    Position::Absolute | Position::Fixed
                )
            })
        };
        let (Some(before), Some(after)) = (in_flow(old), in_flow(new)) else {
            return;
        };
        if before == after {
            return;
        }
        // of every scroller around it, up to the first a user scrolls
        let mut above = self.nodes.get(node).and_then(|node| node.parent);
        loop {
            let node = above.and_then(|id| self.nodes.get(id));
            let scroller = node.map_or(ScrollTarget::Viewport, |node| ScrollTarget::Node(node.id));
            for anchor in &mut self.scroll_anchors.chosen {
                anchor.suppressed |= anchor.scroller == scroller;
            }
            let by_user = |node: &Node| {
                let overflow = node.used_overflow();
                [overflow.x, overflow.y]
                    .iter()
                    .any(|axis| matches!(axis, Overflow::Auto | Overflow::Scroll))
            };
            match node {
                Some(node) if !by_user(node) => above = node.parent,
                _ => break,
            }
        }
    }

    /// A user or a script moved `target`
    pub(crate) fn scroll_anchors_scrolled(&mut self, target: ScrollTarget) {
        let target = self.canonical_scroll_target(target);
        self.scroll_anchors.scrolled(target);
    }
}
