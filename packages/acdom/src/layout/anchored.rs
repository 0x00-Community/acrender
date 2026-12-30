//! acrender: anchor positioning (css-anchor-position-1). An absolutely positioned box can take its
//! place from another box, its anchor: `anchor()` and `anchor-size()` in its insets and sizes,
//! `position-area`, `anchor-center`, and `position-try-fallbacks` for where it does not fit.
//!
//! Where the anchors are is known once they are laid out. The page is laid out as if there were
//! none, each containing block noting the anchored boxes it places ([`Contained`]). Then, in tree
//! order, each gets the style its anchors give it (`acss::Engine::anchored_style`), with the area
//! of `position-area` and its alignment as plain insets, and is laid out in it; the first of its
//! options it fits in is its [`Placement`]. A box whose placement changed has its containing block
//! laid out again, which places it as any other: `BaseDocument::placed_style` is the style layout
//! reads.
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::{Overflow, PositionTryOrder, Visibility};
use acss::properties::{LogicalSide, PhysicalSide, WritingAxes};
use acss::values::align::AlignValue;
use acss::values::anchor::{NameScope, PositionAnchor, Region, Tracks, TryFallback};
use acss::values::calc::ComputedLp;
use acss::values::length::{ComputedMargin, ComputedSize, SizeOf};
use taffy::LayoutPartialTree as _;

use super::LayoutPassState;
use crate::acss_sync::{Facts, id as acss_id};
use crate::layout::damage::RestyleDamage;
use crate::node::Node;
use crate::{BaseDocument, NodeId};

/// How much of a box may stick out of its room before it does not fit, in CSS pixels
const TOLERANCE: f32 = 1.0 / 32.0;

/// Where the containing block of an anchored box places it
#[derive(Clone, Copy, Debug)]
pub(crate) struct Contained {
    /// The box whose layout places it
    owner: NodeId,
    /// The box that is the containing block, for its writing mode
    block: NodeId,
    candidate: taffy::OofCandidate,
    area: taffy::OofPositioningArea,
    direction: taffy::Direction,
    claims: taffy::ContainingBlockClaims,
}

/// The place an anchored box took
#[derive(Clone, Debug)]
pub(crate) struct Placement {
    /// The style it was worked out from
    base: Arc<ComputedStyle>,
    /// The style it is laid out in
    style: Arc<ComputedStyle>,
    /// The style a script reads: with the insets and margins as they are used
    shown: Arc<ComputedStyle>,
    /// Which of `position-try-fallbacks` it took; `None` for its own style
    option: Option<usize>,
    /// Whether it fits there
    fits: bool,
    default: DefaultAnchor,
}

/// The default anchor of a box
#[derive(Clone, Copy, Default, PartialEq, Debug)]
struct DefaultAnchor {
    node: Option<NodeId>,
    /// Whether the style of the box takes something from it
    is_used: bool,
    /// Whether the box, which stays while the page scrolls, goes along with it for its anchor,
    /// across and down
    with_page: [bool; 2],
}

/// The last place a box was shown in that it fitted in: where it stays when it fits nowhere
#[derive(Debug)]
struct Remembered {
    option: Option<usize>,
    /// The style and the version of the `@position-try` rules it was an option of
    base: Arc<ComputedStyle>,
    tries: u64,
}

/// The anchored boxes of a document
#[derive(Default)]
pub(crate) struct Anchored {
    contained: HashMap<NodeId, Contained>,
    placements: HashMap<NodeId, Placement>,
    /// The anchors each takes its place from
    asked: HashMap<NodeId, HashSet<NodeId>>,
    remembered: HashMap<NodeId, Remembered>,
    implicit: HashMap<NodeId, NodeId>,
    /// The boxes `position-visibility` hides
    hidden: HashSet<NodeId>,
    /// The generation of the geometry and the version of the `@position-try` rules they were
    /// placed for
    placed_for: (u64, u64),
    /// The version of the `@position-try` rules there are
    tries: u64,
    /// Whether the next layout is only for what has scrolled
    scrolled: bool,
}

impl BaseDocument {
    /// The anchored boxes, each with the anchors it takes its place from
    pub(crate) fn anchors_asked(&self) -> impl Iterator<Item = (NodeId, &HashSet<NodeId>)> {
        self.anchored
            .asked
            .iter()
            .map(|(&id, anchors)| (id, anchors))
    }

    /// The style `node` is laid out in: that of its place when an anchor gives it one
    pub(crate) fn placed_style<'a>(&'a self, node: &'a Node) -> Option<&'a Arc<ComputedStyle>> {
        let style = node.style()?;
        if self.anchored.placements.is_empty() {
            return Some(style);
        }
        let placed = self.anchored.placements.get(&node.id);
        let placed = placed.filter(|placed| Arc::ptr_eq(&placed.base, style));
        Some(placed.map_or(style, |placed| &placed.style))
    }

    /// The element that anchors `node` where it names no other (the button that opened a popover)
    pub fn set_implicit_anchor(&mut self, node: NodeId, anchor: Option<NodeId>) {
        let was = match anchor {
            Some(anchor) => self.anchored.implicit.insert(node, anchor),
            None => self.anchored.implicit.remove(&node),
        };
        if was != anchor {
            self.anchored.placed_for.0 = 0;
        }
    }

    /// Whether anchored boxes may have to move with nothing else to lay out: something scrolled or
    /// was transformed (`damage`), or the `@position-try` rules are others
    pub(crate) fn anchors_moved(&mut self, damage: RestyleDamage) -> bool {
        if self.anchored.contained.is_empty() {
            return false;
        }
        let (now, was) = (self.anchors_now(), self.anchored.placed_for);
        let moved = was != now || damage.contains(RestyleDamage::RECALCULATE_OVERFLOW);
        self.anchored.scrolled = moved && was.0 != 0 && was.1 == now.1;
        moved
    }

    /// Places the anchored boxes again after something was scrolled
    pub(crate) fn follow_anchors(&mut self) {
        if !self.anchored.contained.is_empty() {
            self.anchored.scrolled = true;
            self.resolve_layout();
        }
    }

    /// Whether the layout that begins is only for what has scrolled
    pub(crate) fn only_scrolled(&mut self) -> bool {
        std::mem::take(&mut self.anchored.scrolled)
    }

    /// The page is shown as it is laid out: the anchored boxes that fit where they are return
    /// there while they fit nowhere. To be called once for each frame, when its layout is over
    /// (css-anchor-position-1 "last successful position option").
    pub fn anchored_boxes_shown(&mut self) {
        let tries = self.anchored.placed_for.1;
        let anchored = &mut self.anchored;
        for (&node, placement) in anchored.placements.iter().filter(|(_, p)| p.fits) {
            let now = Remembered {
                option: placement.option,
                base: placement.base.clone(),
                tries,
            };
            anchored.remembered.insert(node, now);
        }
    }

    /// The option the box `node`, whose style is `base`, was last shown in and fitted in
    fn remembered_option(&self, node: NodeId, base: &ComputedStyle) -> Option<Option<usize>> {
        let last = self.anchored.remembered.get(&node)?;
        let options = |style: &ComputedStyle| style.groups.position_try_fallbacks().clone();
        let is_same = last.tries == self.anchored.tries && options(&last.base) == options(base);
        is_same.then_some(last.option)
    }

    /// The axes in which the box around `node` that stays while the page scrolls goes along with it
    /// all the same, for its anchor
    pub(crate) fn follows_page(&self, node: NodeId) -> Option<[bool; 2]> {
        let up = |id: &NodeId| self.nodes.get(*id)?.containing_block();
        let still = std::iter::successors(Some(node), up)
            .find(|&id| super::paint_tree::fixed_to_viewport(&self.nodes, id).is_some())?;
        let follows = self.anchored.placements.get(&still)?.default.with_page;
        (follows != [false; 2]).then_some(follows)
    }

    /// The style a script reads of `node`, when an anchor gives it its place
    pub(crate) fn shown_style(&self, node: &Node) -> Option<Arc<ComputedStyle>> {
        let placed = self.anchored.placements.get(&node.id)?;
        let is_current = node.style().is_some_and(|s| Arc::ptr_eq(s, &placed.base));
        is_current.then(|| placed.shown.clone())
    }

    fn anchors_now(&mut self) -> (u64, u64) {
        let tries = self.acss.engine.get_mut().position_tries_version();
        self.anchored.tries = tries;
        (self.nodes.geometry_generation(), tries)
    }

    /// The anchored boxes are placed for the page as it is now
    pub(crate) fn note_anchors_placed(&mut self) {
        if !self.anchored.contained.is_empty() {
            self.anchored.placed_for = self.anchors_now();
        }
    }

    /// Whether `position-visibility` hides `node` and all that is in it
    pub(crate) fn is_hidden_by_anchor(&self, node: NodeId) -> bool {
        self.anchored.hidden.contains(&node)
    }

    /// Finds the boxes `position-visibility` hides where they are now
    fn hide_anchored_boxes(&mut self, boxes: &[NodeId]) {
        let was = std::mem::take(&mut self.anchored.hidden);
        for &node in boxes {
            if self.is_to_be_hidden(node) {
                self.anchored.hidden.insert(node);
            }
        }
        let changed: Vec<NodeId> = was
            .symmetric_difference(&self.anchored.hidden)
            .copied()
            .collect();
        for node in changed {
            let mut current = Some(node);
            while let Some(node) = current.and_then(|id| self.nodes.get_mut(id)) {
                node.insert_damage(RestyleDamage::REBUILD_STACKING_CONTEXT);
                current = node.layout_parent.get();
            }
        }
    }

    fn is_to_be_hidden(&self, node: NodeId) -> bool {
        let style = self.nodes.get(node).and_then(|node| node.style());
        let (Some(placement), Some(style)) = (self.anchored.placements.get(&node), style) else {
            return false;
        };
        let when = style.groups.position_visibility();
        let DefaultAnchor {
            node: anchor,
            is_used,
            ..
        } = placement.default;
        let block = self.nodes[node].containing_block();
        (when.no_overflow && !placement.fits)
            || (when.anchor_valid && is_used && anchor.is_none())
            || (when.anchor_visible
                && anchor.is_some_and(|anchor| !self.is_anchor_seen(anchor, block)))
    }

    /// Whether anything of `anchor` is to be seen from the containing block `block` (`None` for
    /// the viewport's): it is not hidden, nor cut off by the boxes between them
    fn is_anchor_seen(&self, anchor: NodeId, block: Option<NodeId>) -> bool {
        let node = &self.nodes[anchor];
        let is_visible = node
            .style()
            .is_some_and(|style| *style.groups.visibility() == Visibility::Visible);
        let up = |id: &NodeId| self.nodes.get(*id)?.layout_parent.get();
        let is_hidden = |id| self.anchored.hidden.contains(&id);
        if !is_visible || std::iter::successors(Some(anchor), up).any(is_hidden) {
            return false;
        }
        let Some(mut seen) = self.untransformed_box(anchor) else {
            return false;
        };
        seen = self.transformed(anchor, seen);
        let root = self.try_root_element().map(|root| root.id);
        let around = |id: &NodeId| self.nodes.get(*id)?.containing_block();
        for id in std::iter::successors(around(&anchor), around) {
            if Some(id) == block {
                break;
            }
            if Some(id) == root {
                break;
            }
            let (at, layout) = self.physical_unrounded_geometry(id);
            let Some(clip) = self.nodes[id].overflow_clip_rect_in(&layout) else {
                seen = self.transformed(id, seen);
                continue;
            };
            seen = Area {
                left: seen.left.max(at.x + clip.x0 as f32),
                top: seen.top.max(at.y + clip.y0 as f32),
                right: seen.right.min(at.x + clip.x1 as f32),
                bottom: seen.bottom.min(at.y + clip.y1 as f32),
            };
            if seen.width() <= 0.0 || seen.height() <= 0.0 {
                return false;
            }
            seen = self.transformed(id, seen);
        }
        true
    }

    /// The boxes in the flow of whose layout `node` is, up to the root
    fn forget_layouts_around(&mut self, node: NodeId) {
        let mut current = Some(node);
        while let Some(id) = current.filter(|&id| self.nodes.contains_key(id)) {
            self.nodes[id].clear_layout_cache();
            current = self.nodes[id].layout_parent.get();
        }
    }

    /// The border box of `node` in the page, before rounding, as the transforms of the boxes in the
    /// containing block `block` show it (`None` for the viewport's)
    fn anchor_box(&self, node: NodeId, block: Option<NodeId>) -> Option<Area> {
        let up = |id: &NodeId| self.nodes.get(*id)?.containing_block();
        let mut area = self.untransformed_box(node)?;
        for id in std::iter::successors(Some(node), up).take_while(|&id| Some(id) != block) {
            area = self.transformed(id, area);
        }
        Some(area)
    }

    /// What `area`, in the space of what is in `node`, takes in that around it
    fn transformed(&self, node: NodeId, area: Area) -> Area {
        let node = &self.nodes[node];
        let Some(style) = node.style().filter(|_| node.has_transform()) else {
            return area;
        };
        let (at, layout) = self.physical_unrounded_geometry(node.id);
        let reference = node.transform_reference_in(&layout);
        let offset = self.offset_of(node, reference);
        let transform = crate::acss_to_kurbo::resolve_2d_transform(style, reference, offset);
        let Some(transform) = transform else {
            return area;
        };
        let rect = kurbo::Rect::new(
            f64::from(area.left - at.x),
            f64::from(area.top - at.y),
            f64::from(area.right - at.x),
            f64::from(area.bottom - at.y),
        );
        let rect = transform.transform_rect_bbox(rect);
        Area {
            left: rect.x0 as f32 + at.x,
            top: rect.y0 as f32 + at.y,
            right: rect.x1 as f32 + at.x,
            bottom: rect.y1 as f32 + at.y,
        }
    }

    fn untransformed_box(&self, node: NodeId) -> Option<Area> {
        if let Some(rects) = self.inline_fragment_rects(node) {
            let scroll = self.viewport_scroll();
            let areas = rects.map(|rect| Area {
                left: (rect.x + scroll.x) as f32,
                top: (rect.y + scroll.y) as f32,
                right: (rect.x + scroll.x + rect.width) as f32,
                bottom: (rect.y + scroll.y + rect.height) as f32,
            });
            return areas.reduce(|a, b| Area {
                left: a.left.min(b.left),
                top: a.top.min(b.top),
                right: a.right.max(b.right),
                bottom: a.bottom.max(b.bottom),
            });
        }
        let (at, layout) = self.physical_unrounded_geometry(node);
        Some(Area {
            left: at.x,
            top: at.y,
            right: at.x + layout.size.width,
            bottom: at.y + layout.size.height,
        })
    }

    /// Whether the layout of `node` is over when that of the anchored box `of`, whose containing
    /// block is that of `owner` or the viewport's (`of_viewport`), begins (css-anchor-position-1
    /// "acceptable anchor element")
    fn is_laid_out_before(
        &self,
        node: NodeId,
        of: NodeId,
        owner: NodeId,
        of_viewport: bool,
    ) -> bool {
        if node == owner {
            return of_viewport;
        }
        if self.is_skipped_apart_from(node, of) {
            return false;
        }
        let up = |id: &NodeId| self.nodes.get(*id)?.containing_block();
        let mut outermost = node;
        for id in std::iter::successors(Some(node), up) {
            if id == of {
                return false;
            }
            if id == owner {
                break;
            }
            outermost = id;
        }
        if up(&outermost).is_none_or(|id| id != owner) {
            return false;
        }
        if !self.nodes[outermost].is_out_of_flow() {
            return true;
        }
        // (what is in the top layer is laid out after everything else, in the order it was shown)
        let layer = |id: NodeId| {
            let up = |id: &NodeId| self.nodes.get(*id)?.parent_or_host();
            let own = std::iter::successors(Some(id), up)
                .find(|&id| self.nodes.get(id).is_some_and(|n| n.is_in_top_layer()))?;
            self.top_layer.iter().position(|&id| id == own)
        };
        match layer(outermost).cmp(&layer(of)) {
            std::cmp::Ordering::Equal => self.tree_order(outermost, of).is_lt(),
            order => order.is_lt(),
        }
    }
}

/// A rectangle in physical CSS pixels
#[derive(Clone, Copy, PartialEq, Debug, Default)]
struct Area {
    left: f32,
    top: f32,
    right: f32,
    bottom: f32,
}

impl Area {
    fn moved(self, x: f32, y: f32) -> Area {
        Area {
            left: self.left + x,
            top: self.top + y,
            right: self.right + x,
            bottom: self.bottom + y,
        }
    }

    fn width(self) -> f32 {
        self.right - self.left
    }

    fn height(self) -> f32 {
        self.bottom - self.top
    }

    /// Its edges across: those of `x`, or of `y`
    fn along(self, horizontal: bool) -> [f32; 2] {
        match horizontal {
            true => [self.left, self.right],
            false => [self.top, self.bottom],
        }
    }

    /// What `position-area` names of the containing block `self` around `anchor`
    fn region(self, anchor: Area, region: Region) -> Area {
        let part = |tracks: Tracks, horizontal: bool| {
            let ([start, end], [from, to]) = (self.along(horizontal), anchor.along(horizontal));
            let lines = [start.min(from), from, to, end.max(to)];
            [tracks.from, tracks.to].map(|line| lines[usize::from(line.min(3))])
        };
        let ([left, right], [top, bottom]) = (part(region.x, true), part(region.y, false));
        Area {
            left,
            top,
            right,
            bottom,
        }
    }
}

/// The elements with an `anchor-name`, in tree order
struct Names(Vec<(NodeId, NodeId)>);

impl Names {
    fn of(doc: &BaseDocument) -> Names {
        let mut named: Vec<NodeId> = doc
            .nodes
            .iter()
            .filter(|(_, node)| {
                node.flags.is_in_document()
                    && node.style().is_some_and(|style| {
                        !style.groups.anchor_name().0.is_empty() && !style.is_display_none()
                    })
            })
            .map(|(id, _)| id)
            .collect();
        named.sort_by(|&a, &b| doc.tree_order(a, b));
        Names(
            named
                .into_iter()
                .map(|id| (id, doc.tree_root(id)))
                .collect(),
        )
    }

    /// The anchor `name` is for the box `of`, which is `element` or one of its pseudo-elements
    fn find(
        &self,
        doc: &BaseDocument,
        name: &str,
        [of, element]: [NodeId; 2],
        source: &Source<'_>,
    ) -> Option<NodeId> {
        let tree = doc.tree_root(element);
        let scope = scope_of(doc, element, name);
        let named = |id: NodeId| {
            let style = doc.nodes[id].style();
            style.is_some_and(|style| style.groups.anchor_name().0.iter().any(|n| **n == *name))
        };
        let mut found = self.0.iter().rev().filter(|&&(id, root)| {
            root == tree
                && named(id)
                && scope_of(doc, id, name) == scope
                && doc.is_laid_out_before(id, of, source.owner, source.block.is_none())
        });
        found.next().map(|&(id, _)| id)
    }
}

/// The element around `node`, or itself, whose `anchor-scope` keeps `name` to what is in it
fn scope_of(doc: &BaseDocument, node: NodeId, name: &str) -> Option<NodeId> {
    let up = |id: &NodeId| doc.nodes.get(*id)?.parent_or_host();
    std::iter::successors(Some(node), up).find(|&id| {
        let style = doc.nodes.get(id).and_then(|node| node.style());
        style.is_some_and(|style| match style.groups.anchor_scope() {
            NameScope::None => false,
            NameScope::All => true,
            NameScope::Names(names) => names.iter().any(|n| **n == *name),
        })
    })
}

/// What the engine asks about the anchors of a box
struct Source<'a> {
    doc: &'a BaseDocument,
    names: &'a Names,
    node: NodeId,
    /// The box that places it
    owner: NodeId,
    /// Its containing block, unless that is the viewport's
    block: Option<NodeId>,
    /// Where the containing block is the viewport's and scrolls with the page: whether it scrolls
    /// to the left and up. A box may stick out there as far as it likes
    endless: Option<taffy::Point<bool>>,
    /// The containing block, from its own corner
    whole: Area,
    /// All that it scrolls, where it is a scroll container: the containing block of a box with a
    /// default anchor
    scrolled: Option<Area>,
    /// That corner, in the page
    corner: [f32; 2],
    /// Where the containing block is the viewport's and stays while the page scrolls: all of the
    /// page, from that corner. What an anchor carries there can be scrolled to
    page: Option<Area>,
    zoom: f32,
    settled: RefCell<Settled>,
    /// Whether the box follows what its default anchor is scrolled in, across and down: it is
    /// placed by it in that axis
    follows: Cell<[bool; 2]>,
    /// Whether another anchor was asked where it is
    asked_others: Cell<bool>,
    /// The anchors that were asked where they are
    asked: RefCell<HashSet<NodeId>>,
}

#[derive(Clone, Copy, Default, Debug)]
struct Settled {
    default: DefaultAnchor,
    /// The box of the default anchor
    anchor: Option<Area>,
    /// The containing block
    room: Area,
    /// What `position-area` names of it
    region: Option<(Region, Area)>,
}

impl Source<'_> {
    /// Where a box that is larger than its room is kept: its containing block
    fn reach(&self) -> Area {
        let mut area = self.settled.borrow().room;
        if let Some(reversed) = self.endless {
            match reversed.x {
                true => area.left = f32::NEG_INFINITY,
                false => area.right = f32::INFINITY,
            }
            match reversed.y {
                true => area.top = f32::NEG_INFINITY,
                false => area.bottom = f32::INFINITY,
            }
        }
        let anchor = self.settled.borrow().default.node;
        if let (Some(page), Some(anchor)) = (self.page, anchor)
            && self.scrollers_of(anchor).contains(&None)
        {
            area = Area {
                left: area.left.min(page.left),
                top: area.top.min(page.top),
                right: area.right.max(page.right),
                bottom: area.bottom.max(page.bottom),
            };
        }
        area
    }

    fn implicit_anchor(&self) -> Option<NodeId> {
        // a pseudo-element has the element it is of
        let anchor = match self.doc.styled_as(&self.doc.nodes[self.node])? {
            (element, Some(acss::Pseudo::Before | acss::Pseudo::After)) => return Some(element),
            (element, Some(_)) => element,
            (element, None) => self.doc.anchored.implicit.get(&element).copied()?,
        };
        let valid = self.doc.nodes.get(anchor)?.flags.is_in_document()
            && self
                .doc
                .is_laid_out_before(anchor, self.node, self.owner, self.block.is_none());
        valid.then_some(anchor)
    }

    fn named(&self, name: &str) -> Option<NodeId> {
        // A pseudo-element's names are its element's, which is laid out with it unless it is beside that
        let (element, pseudo) = self.doc.styled_as(&self.doc.nodes[self.node])?;
        let of = match pseudo {
            Some(acss::Pseudo::Before | acss::Pseudo::After) => element,
            _ => self.node,
        };
        self.names.find(self.doc, name, [of, element], self)
    }

    fn place_of(&self, anchor: NodeId) -> Option<Area> {
        let [x, y] = self.corner;
        self.asked.borrow_mut().insert(anchor);
        Some(self.doc.anchor_box(anchor, self.block)?.moved(-x, -y))
    }

    /// What is scrolled between `anchor` and the containing block of the box, `None` for the page
    fn scrollers_of(&self, anchor: NodeId) -> Vec<Option<NodeId>> {
        let nodes = &self.doc.nodes;
        let up = |id: &NodeId| nodes.get(*id)?.containing_block();
        let around =
            std::iter::successors(up(&anchor), up).take_while(|&id| Some(id) != self.block);
        let boxes = around.filter(|&id| nodes[id].is_scroll_container());
        let mut scrollers: Vec<_> = boxes.map(Some).collect();
        let is_still = || {
            std::iter::successors(Some(anchor), up)
                .any(|id| super::paint_tree::fixed_to_viewport(nodes, id).is_some())
        };
        if self.page.is_some() && !is_still() {
            scrollers.push(None);
        }
        scrollers
    }

    /// The nearest box that scrolls `anchor` along an axis, `Some(None)` for the page
    fn scroller_of(&self, anchor: NodeId, horizontal: bool) -> Option<Option<NodeId>> {
        self.scrollers_of(anchor).into_iter().find(|scroller| {
            scroller.is_none_or(|id| {
                let overflow = self.doc.nodes[id].used_overflow();
                let overflow = if horizontal { overflow.x } else { overflow.y };
                !matches!(overflow, Overflow::Visible | Overflow::Clip)
            })
        })
    }

    /// Where `anchor`, which is not the default anchor, is along an axis with nothing scrolled but
    /// what the box follows its default anchor in (css-anchor-position-1 §3.4)
    fn unscrolled(&self, anchor: NodeId, area: Area, horizontal: bool) -> Area {
        let default = self.settled.borrow().default.node;
        // (one scrolled in the same box is as good as the default anchor)
        if default.is_some_and(|node| {
            self.scroller_of(node, horizontal) == self.scroller_of(anchor, horizontal)
        }) {
            self.follow(horizontal);
        }
        let follows = self.follows.get()[usize::from(!horizontal)];
        let followed = default
            .filter(|_| follows)
            .map(|node| self.scrollers_of(node));
        let followed = followed.unwrap_or_default();
        let mut by = [0.0; 2];
        for scroller in self.scrollers_of(anchor) {
            if followed.contains(&scroller) {
                continue;
            }
            let offset = match scroller {
                Some(id) => *self.doc.nodes[id].scroll_offset(),
                None => self.doc.viewport_scroll(),
            };
            by = [by[0] + offset.x as f32, by[1] + offset.y as f32];
        }
        match horizontal {
            true => area.moved(by[0], 0.0),
            false => area.moved(0.0, by[1]),
        }
    }

    /// Notes that the box is placed by its default anchor along an axis
    fn follow(&self, horizontal: bool) {
        let mut follows = self.follows.get();
        follows[usize::from(!horizontal)] = true;
        self.follows.set(follows);
    }

    /// The default anchor `value` says
    fn default_anchor(&self, value: &PositionAnchor, is_used: bool) -> Option<NodeId> {
        match value {
            PositionAnchor::Named(name) => self.named(name),
            PositionAnchor::Auto | PositionAnchor::MatchParent => self.implicit_anchor(),
            PositionAnchor::Normal if is_used => self.implicit_anchor(),
            PositionAnchor::Normal | PositionAnchor::None => None,
        }
    }

    /// The anchor `name`, for a place along the axis `placed`, or for its size
    fn asked(&self, name: Option<&str>, placed: Option<bool>) -> Option<Area> {
        let default = self.settled.borrow().default.node;
        let named = match name {
            Some(name) => Some(self.named(name)?),
            None => None,
        };
        if let Some(anchor) = named.filter(|_| named != default) {
            let area = self.place_of(anchor)?;
            let Some(horizontal) = placed else {
                return Some(area);
            };
            self.asked_others.set(true);
            return Some(self.unscrolled(anchor, area, horizontal));
        }
        if let Some(horizontal) = placed {
            self.follow(horizontal);
        }
        let mut settled = self.settled.borrow_mut();
        settled.default.is_used = true;
        settled.anchor
    }
}

impl acss::AnchorSource for Source<'_> {
    fn settle(&self, anchor: &PositionAnchor, area: Option<Region>) {
        let node = self.default_anchor(anchor, area.is_some());
        let anchor = node.and_then(|node| self.place_of(node));
        let room = anchor.and(self.scrolled).unwrap_or(self.whole);
        let region = anchor
            .zip(area)
            .map(|(anchor, area)| (area, room.region(anchor, area)));
        *self.settled.borrow_mut() = Settled {
            default: DefaultAnchor {
                node,
                ..DefaultAnchor::default()
            },
            anchor,
            room,
            region,
        };
    }

    fn side(
        &self,
        name: Option<&str>,
        inset: PhysicalSide,
        from: PhysicalSide,
        percent: f32,
    ) -> Option<f32> {
        let along = |side| matches!(side, PhysicalSide::Left | PhysicalSide::Right);
        let anchor = self.asked(name, Some(along(inset)))?;
        let settled = *self.settled.borrow();
        let around = settled.region.map_or(settled.room, |(_, region)| region);
        let ends = |side| matches!(side, PhysicalSide::Right | PhysicalSide::Bottom);
        let [start, end] = anchor.along(along(from));
        let part = (end - start) * percent / 100.0;
        let at = if ends(from) { end - part } else { start + part };
        let [first, last] = around.along(along(inset));
        let far = if ends(inset) { last - at } else { at - first };
        Some(far / self.zoom)
    }

    fn size(&self, name: Option<&str>, horizontal: bool) -> Option<f32> {
        let anchor = self.asked(name, None)?;
        let size = if horizontal {
            anchor.width()
        } else {
            anchor.height()
        };
        Some(size / self.zoom)
    }
}

/// One of the places a box may take
struct Choice {
    option: Option<usize>,
    style: Arc<ComputedStyle>,
    /// The style a script reads when the box is there
    shown: Arc<ComputedStyle>,
    /// The containing block less the insets
    room: Area,
    /// The containing block
    block: Area,
    /// Where it is to be in it, across and down, once its size is known
    aims: [Option<Aim>; 2],
    default: DefaultAnchor,
}

/// Where a box is to be along an axis
#[derive(Clone, Copy, Debug)]
struct Aim {
    to: AimedAt,
    /// Whether it may leave its containing block for that
    is_unsafe: bool,
    /// Whether the axis runs up or to the left
    is_reversed: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum AimedAt {
    /// Its middle there: that of its anchor
    Middle(f32),
    Start,
    Center,
    End,
}

impl Aim {
    /// Where along the containing block `block` the margin box of `size` begins in `room`
    fn start_of(self, size: f32, room: [f32; 2], block: [f32; 2]) -> f32 {
        let at = match (self.to, self.is_reversed) {
            (AimedAt::Middle(at), _) => at - size / 2.0,
            (AimedAt::Center, _) => (room[0] + room[1] - size) / 2.0,
            (AimedAt::Start, false) | (AimedAt::End, true) => room[0],
            (AimedAt::End, false) | (AimedAt::Start, true) => room[1] - size,
        };
        if self.is_unsafe {
            return at;
        }
        let (first, last) = match size > room[1] - room[0] {
            false => (room[0], room[1]),
            true => (room[0].min(block[0]), room[1].max(block[1])),
        };
        match (size > last - first, self.is_reversed) {
            (true, true) => last - size,
            (true, false) => first,
            (false, _) => at.min(last - size).max(first),
        }
    }
}

fn px(value: f32) -> ComputedLp {
    ComputedLp::Px(value)
}

/// The percentages of `value` as those of `basis`
fn of_basis(value: &mut ComputedMargin, basis: f32) {
    if let ComputedMargin::Lp(length) = value {
        *length = px(length.resolve(basis));
    }
}

fn size_of_basis(value: &mut ComputedSize, basis: f32) {
    if let SizeOf::Lp(length) | SizeOf::FitContentFn(length) = value {
        *length = px(length.resolve(basis));
    }
}

/// Puts the area, the alignment and the insets the anchor of a box gives it in `style`, as plain
/// insets of the containing block `source` tells of, written in `container`. Returns what they
/// leave of it, where the box is to be in that once its size is known, and the style a script
/// reads: `style` with the insets it was given
fn settle_insets(
    style: &mut ComputedStyle,
    source: &Source<'_>,
    container: WritingAxes,
) -> (Area, [Option<Aim>; 2], ComputedStyle) {
    let zoom = source.zoom;
    let settled = *source.settled.borrow();
    let room = settled.room;
    let scrolls = room != source.whole;
    let region = settled.region.map(|(_, area)| area);
    let groups = &mut style.groups;
    if let Some(area) = region.or(scrolls.then_some(room)) {
        // What is a part of the containing block is one of the area
        let (width, height) = (area.width() / zoom, area.height() / zoom);
        let inline = if container.vertical { height } else { width };
        let size = Arc::make_mut(&mut groups.size);
        for value in [&mut size.width, &mut size.min_width, &mut size.max_width] {
            size_of_basis(value, width);
        }
        for value in [&mut size.height, &mut size.min_height, &mut size.max_height] {
            size_of_basis(value, height);
        }
        let margin = Arc::make_mut(&mut groups.margin);
        for value in [
            &mut margin.margin_top,
            &mut margin.margin_right,
            &mut margin.margin_bottom,
            &mut margin.margin_left,
        ] {
            of_basis(value, inline);
        }
        let padding = Arc::make_mut(&mut groups.padding);
        for value in [
            &mut padding.padding_top,
            &mut padding.padding_right,
            &mut padding.padding_bottom,
            &mut padding.padding_left,
        ] {
            *value = px(value.resolve(inline));
        }
    }
    let mut left_over = room;
    let mut aims = [None; 2];
    let mut shown = [None; 2];
    for horizontal in [true, false] {
        let block = horizontal == container.vertical;
        let flex = &groups.flex;
        let align = if block {
            flex.align_self
        } else {
            flex.justify_self
        };
        let is_normal = matches!(align.value, "normal" | "auto");
        let tracks = settled
            .region
            .map(|(region, _)| if horizontal { region.x } else { region.y });
        let inset = &groups.inset;
        let values = match horizontal {
            true => [&inset.left, &inset.right],
            false => [&inset.top, &inset.bottom],
        };
        let around = region.unwrap_or(room).along(horizontal);
        let basis = (around[1] - around[0]) / zoom;
        let given = values.map(|value| match value {
            ComputedMargin::Auto => None,
            ComputedMargin::Lp(length) => Some(length.resolve(basis) * zoom),
        });
        // (a box with one inset is at that edge)
        let is_at_edge = given[0].is_some() != given[1].is_some();
        let is_centred = is_normal && tracks == Some(Tracks::ALL) && !is_at_edge;
        let by_anchor = settled.anchor.is_some() && (align.value == "anchor-center" || is_centred);
        let whole = source.whole.along(horizontal);
        let settles = region.is_some() || by_anchor;
        let [start, end] = [
            around[0] + given[0].unwrap_or(0.0),
            around[1] - given[1].unwrap_or(0.0),
        ];
        if !settles && align.value == "anchor-center" {
            let to = AlignValue {
                overflow: align.overflow,
                value: "center",
            };
            let flex = Arc::make_mut(&mut groups.flex);
            match block {
                true => flex.align_self = to,
                false => flex.justify_self = to,
            }
        }
        if !settles && scrolls {
            let inset = Arc::make_mut(&mut groups.inset);
            let [first, last] = match horizontal {
                true => [&mut inset.left, &mut inset.right],
                false => [&mut inset.top, &mut inset.bottom],
            };
            let set = |value: f32| ComputedMargin::Lp(px(value / zoom));
            if given[0].is_some() {
                *first = set(start - whole[0]);
            }
            if given[1].is_some() {
                *last = set(whole[1] - end);
            }
        }
        if settles {
            shown[usize::from(!horizontal)] = Some(given.map(|given| given.unwrap_or(0.0)));
            let mut to = align;
            let side = match horizontal {
                true => PhysicalSide::Left,
                false => PhysicalSide::Top,
            };
            let logical = if block {
                LogicalSide::BlockStart
            } else {
                LogicalSide::InlineStart
            };
            if by_anchor {
                let anchor = settled.anchor.unwrap_or_default().along(horizontal);
                aims[usize::from(!horizontal)] = Some(Aim {
                    to: AimedAt::Middle((anchor[0] + anchor[1]) / 2.0),
                    is_unsafe: align.overflow == Some("unsafe"),
                    is_reversed: container.physical(logical) != side,
                });
                to = AlignValue {
                    overflow: align.overflow,
                    value: "center",
                };
            } else if align.value == "anchor-center" {
                to.value = "center";
            } else if is_normal {
                let towards_end = match (given[0], given[1], tracks) {
                    (Some(_), None, _) => Some(false),
                    (None, Some(_), _) => Some(true),
                    (_, _, Some(Tracks { from: 0, .. })) => Some(true),
                    (_, _, Some(Tracks { to: 3, .. })) => Some(false),
                    _ => None,
                };
                let from_start = container.physical(logical) == side;
                to.value = match towards_end {
                    None => "center",
                    Some(end) if end == from_start => "end",
                    Some(_) => "start",
                };
            }
            // (layout keeps a box in the containing block it knows, not in all that scrolls)
            let aimed_at = match to.value {
                "start" => Some(AimedAt::Start),
                "center" => Some(AimedAt::Center),
                "end" => Some(AimedAt::End),
                _ => None,
            };
            if let Some(to) = aimed_at.filter(|_| {
                (scrolls || source.endless.is_some() || source.page.is_some()) && !by_anchor
            }) {
                aims[usize::from(!horizontal)] = Some(Aim {
                    to,
                    is_unsafe: align.overflow == Some("unsafe"),
                    is_reversed: container.physical(logical) != side,
                });
            }
            let flex = Arc::make_mut(&mut groups.flex);
            match block {
                true => flex.align_self = to,
                false => flex.justify_self = to,
            }
            let inset = Arc::make_mut(&mut groups.inset);
            let set = |value: f32| ComputedMargin::Lp(px(value / zoom));
            let margin = Arc::make_mut(&mut groups.margin);
            let (insets, margins) = match horizontal {
                true => (
                    [&mut inset.left, &mut inset.right],
                    [&mut margin.margin_left, &mut margin.margin_right],
                ),
                false => (
                    [&mut inset.top, &mut inset.bottom],
                    [&mut margin.margin_top, &mut margin.margin_bottom],
                ),
            };
            let [first, last] = insets;
            (*first, *last) = (set(start - whole[0]), set(whole[1] - end));
            for margin in margins {
                if matches!(margin, ComputedMargin::Auto) {
                    *margin = set(0.0);
                }
            }
        }
        match horizontal {
            true => (left_over.left, left_over.right) = (start, end),
            false => (left_over.top, left_over.bottom) = (start, end),
        }
    }
    let mut read = style.clone();
    let inset = Arc::make_mut(&mut read.groups.inset);
    let sides = [
        [&mut inset.left, &mut inset.right],
        [&mut inset.top, &mut inset.bottom],
    ];
    for (side, given) in sides.into_iter().zip(shown) {
        for (value, given) in side.into_iter().zip(given.into_iter().flatten()) {
            *value = ComputedMargin::Lp(px(given / zoom));
        }
    }
    (left_over, aims, read)
}

impl LayoutPassState<'_> {
    /// Notes the anchored boxes in `candidates` that `owner` is about to place in `area`, for the
    /// containing block `block` (`owner` itself, or a span or a row in it)
    pub(super) fn note_anchored_boxes(
        &mut self,
        [owner, block]: [NodeId; 2],
        candidates: &[taffy::OofCandidate],
        area: taffy::OofPositioningArea,
        claims: taffy::ContainingBlockClaims,
    ) {
        if candidates.is_empty() {
            return;
        }
        let direction = taffy::CoreStyle::direction(&self.child_layout_style(&self.nodes[block]));
        for candidate in candidates {
            let node = crate::dom_node_id(candidate.node);
            let claimed = match candidate.position {
                taffy::Position::Fixed => claims.fixed,
                _ => claims.absolute,
            };
            let is_anchored = || self.nodes[node].style().is_some_and(|s| s.is_anchored());
            if claimed && is_anchored() {
                let contained = Contained {
                    owner,
                    block,
                    candidate: *candidate,
                    area,
                    direction,
                    claims,
                };
                self.doc.anchored.contained.insert(node, contained);
            }
        }
    }

    /// Places the anchored boxes where their anchors are now. When something has `only_scrolled`,
    /// a box stays with the option it has as long as it fits. Returns whether any moved
    pub(crate) fn move_anchored_boxes(&mut self, only_scrolled: bool) -> bool {
        if self.anchored.contained.is_empty() && self.anchored.hidden.is_empty() {
            return false;
        }
        let mut boxes: Vec<NodeId> = self.anchored.contained.keys().copied().collect();
        boxes.retain(|&id| self.is_still_anchored(id));
        let known = |id: &NodeId| boxes.contains(id);
        let mut anchored = std::mem::take(&mut self.doc.anchored);
        anchored.contained.retain(|id, _| known(id));
        anchored.placements.retain(|id, _| known(id));
        anchored.asked.retain(|id, _| known(id));
        anchored.remembered.retain(|id, _| known(id));
        self.doc.anchored = anchored;
        boxes.sort_by(|&a, &b| self.doc.tree_order(a, b));
        let names = Names::of(self.doc);
        let mut moved = false;
        for &id in &boxes {
            moved |= self.place_anchored_box(id, &names, only_scrolled);
        }
        if !moved {
            self.doc.hide_anchored_boxes(&boxes);
        }
        moved
    }

    fn is_still_anchored(&self, id: NodeId) -> bool {
        let Some(contained) = self.anchored.contained.get(&id) else {
            return false;
        };
        let Some(node) = self.nodes.get(id) else {
            return false;
        };
        node.flags.is_in_document()
            && node.is_out_of_flow()
            && node.oof_containing_block.get() == Some(contained.owner)
            && self.nodes.contains_key(contained.owner)
            && self.nodes.contains_key(contained.block)
            && node.style().is_some_and(|style| style.is_anchored())
    }

    fn place_anchored_box(&mut self, id: NodeId, names: &Names, only_scrolled: bool) -> bool {
        let Some(mut contained) = self.anchored.contained.get(&id).copied() else {
            return false;
        };
        if self.is_of_viewport(&contained) {
            let at = self.nodes[contained.owner].unrounded_layout().location;
            contained.area.offset = taffy::Point { x: -at.x, y: -at.y };
        }
        let Some(base) = self.nodes[id].style().cloned() else {
            return false;
        };
        let was = self.anchored.placements.get(&id).cloned();
        let was = was.filter(|was| Arc::ptr_eq(&was.base, &base));
        let (choices, asked) = self.choices_of(id, &contained, names);
        self.doc.anchored.asked.insert(id, asked);
        if choices.is_empty() {
            return false;
        }
        let of = |option: Option<usize>| choices.iter().position(|c| c.option == option);
        let (mut taken, mut tried) = (None, None);
        let current = was.as_ref().filter(|_| only_scrolled);
        let current = current.map(|was| was.option);
        // (it stays where it was last shown as long as it fits there)
        let current = current.or_else(|| self.doc.remembered_option(id, &base));
        let current = current.and_then(of);
        if choices.len() > 1 {
            for index in current.into_iter().chain(0..choices.len()) {
                self.try_placement(id, &contained, &choices[index]);
                tried = Some(index);
                if self.anchored.placements.get(&id).is_some_and(|p| p.fits) {
                    taken = Some(index);
                    break;
                }
            }
        }
        let taken = taken.unwrap_or_else(|| {
            let last = self.doc.remembered_option(id, &base);
            last.and_then(of).or_else(|| of(None)).unwrap_or(0)
        });
        let choice = &choices[taken];
        let is_known = tried.is_none()
            && choice.aims.iter().all(Option::is_none)
            && was
                .as_ref()
                .is_some_and(|was| was.style.groups == choice.style.groups);
        if is_known {
            if let Some(placement) = self.doc.anchored.placements.get_mut(&id) {
                placement.default = choice.default;
            }
            return false;
        }
        if tried != Some(taken) {
            self.try_placement(id, &contained, choice);
        }
        let now = self.anchored.placements.get(&id);
        let same = was
            .zip(now)
            .is_some_and(|(was, now)| was.style.groups == now.style.groups);
        if !same {
            self.doc.forget_layouts_around(contained.owner);
        }
        !same
    }

    /// The places the box `id` may take, in the order they are tried
    fn choices_of(
        &self,
        id: NodeId,
        contained: &Contained,
        names: &Names,
    ) -> (Vec<Choice>, HashSet<NodeId>) {
        let doc: &BaseDocument = self.doc;
        let node = &doc.nodes[id];
        let Some(base) = node.style() else {
            return Default::default();
        };
        let Some((subject, pseudo)) = doc.styled_as(node) else {
            return Default::default();
        };
        let container = doc.nodes[contained.block].style();
        let container = container.map_or_else(WritingAxes::default, |style| style.axes);
        let (corner, room) = self.containing_area(id, contained);
        let of_viewport = self.is_of_viewport(contained);
        let is_fixed = matches!(contained.candidate.position, taffy::Position::Fixed);
        let scrolled = self.scrolled_area(id, contained, of_viewport);
        let source = Source {
            doc,
            names,
            node: id,
            owner: contained.owner,
            block: (!of_viewport).then_some(contained.owner),
            endless: (of_viewport && !is_fixed).then(|| doc.viewport_is_reversed()),
            whole: room,
            scrolled,
            corner,
            page: (of_viewport && is_fixed).then(|| {
                let (at, size) = (doc.viewport_scroll(), doc.viewport_scroll_size());
                let reversed = doc.viewport_is_reversed();
                let axis = |reversed: bool, at: f64, size: f64, port: f32| match reversed {
                    true => [port - (size + at) as f32, port - at as f32],
                    false => [-at as f32, (size - at) as f32],
                };
                let [left, right] = axis(reversed.x, at.x, size.width, room.right);
                let [top, bottom] = axis(reversed.y, at.y, size.height, room.bottom);
                Area {
                    left,
                    top,
                    right,
                    bottom,
                }
            }),
            zoom: base.effective_zoom().max(f32::MIN_POSITIVE),
            settled: RefCell::default(),
            follows: Cell::default(),
            asked_others: Cell::default(),
            asked: RefCell::default(),
        };
        let fallbacks = &base.groups.position_try_fallbacks().0;
        let choice = |option: Option<usize>, fallback: Option<&TryFallback>| {
            let asked = acss::AnchoredBox {
                container,
                fallback,
                source: &source,
            };
            let style_of = || {
                let mut engine = doc.acss.engine.borrow_mut();
                engine.anchored_style(&Facts(doc), (acss_id(subject), pseudo), &asked)
            };
            source.follows.take();
            source.asked_others.take();
            let mut style = style_of()?;
            let groups = &style.groups;
            for (align, block) in [(groups.align_self(), true), (groups.justify_self(), false)] {
                if groups.position_area().area().is_some() || align.value == "anchor-center" {
                    source.follow(block == container.vertical);
                }
            }
            // (what the box follows is known once all of its style is)
            if source.asked_others.get() && source.follows.get() != [false; 2] {
                style = style_of()?;
            }
            let mut default = source.settled.borrow().default;
            let groups = &style.groups;
            default.is_used |= groups.position_area().area().is_some()
                || [groups.align_self(), groups.justify_self()]
                    .iter()
                    .any(|align| align.value == "anchor-center");
            let is_carried = |node| source.scrollers_of(node).contains(&None);
            if source.page.is_some() && default.node.is_some_and(is_carried) {
                default.with_page = source.follows.get();
            }
            let mut style = Arc::unwrap_or_clone(style);
            let (room, aims, shown) = settle_insets(&mut style, &source, container);
            Some(Choice {
                option,
                style: Arc::new(style),
                shown: Arc::new(shown),
                room,
                block: source.reach(),
                aims,
                default,
            })
        };
        let options = fallbacks
            .iter()
            .enumerate()
            .filter_map(|(index, fallback)| choice(Some(index), Some(fallback)));
        let mut choices: Vec<Choice> = choice(None, None).into_iter().chain(options).collect();
        let size: Option<fn(Area) -> f32> = match (base.groups.position_try_order(), container) {
            (PositionTryOrder::Normal, _) => None,
            (PositionTryOrder::MostWidth, _) => Some(Area::width),
            (PositionTryOrder::MostHeight, _) => Some(Area::height),
            (PositionTryOrder::MostInlineSize, axes) if axes.vertical => Some(Area::height),
            (PositionTryOrder::MostInlineSize, _) => Some(Area::width),
            (PositionTryOrder::MostBlockSize, axes) if axes.vertical => Some(Area::width),
            (PositionTryOrder::MostBlockSize, _) => Some(Area::height),
        };
        if let Some(size) = size {
            choices.sort_by(|a, b| size(b.room).total_cmp(&size(a.room)));
        }
        (choices, source.asked.into_inner())
    }

    /// Whether the containing block of what is `contained` is that of the root element, or the
    /// viewport's
    fn is_of_viewport(&self, contained: &Contained) -> bool {
        Some(contained.owner) == self.doc.try_root_element().map(|root| root.id)
            && !self.claims_as_a_box(contained)
    }

    /// Whether the root element places what is `contained` as its own box, not for the viewport
    fn claims_as_a_box(&self, contained: &Contained) -> bool {
        let root = crate::taffy_node_id(contained.owner);
        let claims = self.get_core_container_style(root);
        let claims = taffy::CoreStyle::is_containing_block(&claims);
        match contained.candidate.position {
            taffy::Position::Fixed => claims.fixed,
            _ => claims.absolute,
        }
    }

    /// Where the box `id` is placed: in a grid, the area it names
    fn area_of(&self, id: NodeId, contained: &Contained) -> taffy::OofPositioningArea {
        use taffy::{GridItemStyle as _, LayoutContainingBlock as _};
        let (owner, node) = (contained.owner, crate::taffy_node_id(id));
        let info = self.get_detailed_layout_info(crate::taffy_node_id(owner));
        let (at, size) = (contained.area.offset, contained.area.size);
        let whole = taffy::Rect {
            left: at.x,
            right: at.x + size.width,
            top: at.y,
            bottom: at.y + size.height,
        };
        let style = self.get_oof_item_style(node);
        let (row, column) = (style.grid_row(), style.grid_column());
        let direction = contained.direction;
        let area = match info {
            taffy::DetailedLayoutInfo::Grid(grid) => {
                grid.resolve_absolute_grid_area(row, column, direction, whole)
            }
            taffy::DetailedLayoutInfo::GridLanes(lanes) => {
                lanes.resolve_absolute_grid_area(row, column, direction, whole)
            }
            _ => return contained.area,
        };
        taffy::OofPositioningArea {
            size: taffy::Size {
                width: area.right - area.left,
                height: area.bottom - area.top,
            },
            offset: taffy::Point {
                x: area.left,
                y: area.top,
            },
        }
    }

    /// All that the containing block of the box `id` scrolls, from its corner, when it scrolls
    /// anything
    fn scrolled_area(&self, id: NodeId, contained: &Contained, of_viewport: bool) -> Option<Area> {
        let is_fixed = matches!(contained.candidate.position, taffy::Position::Fixed);
        let owner = &self.nodes[contained.owner];
        if contained.block != contained.owner
            || self.area_of(id, contained) != contained.area
            || (is_fixed && of_viewport)
            || !(of_viewport || owner.is_scroll_container())
        {
            return None;
        }
        let area = contained.area;
        let flow = match of_viewport {
            false => self.area_of_flow(contained.owner),
            true => {
                let layout = owner.unrounded_layout();
                let is_reversed = layout.scrollable_overflow_rect.is_reversed();
                let (margin, size) = (layout.margin, layout.size);
                let mut flow = taffy::Rect {
                    left: -margin.left,
                    top: -margin.top,
                    right: size.width + margin.right,
                    bottom: size.height + margin.bottom,
                };
                if !is_reversed.x {
                    flow.left = area.offset.x;
                }
                if !is_reversed.y {
                    flow.top = area.offset.y;
                }
                flow
            }
        };
        let (left, top) = (flow.left.min(area.offset.x), flow.top.min(area.offset.y));
        let right = flow.right.max(area.offset.x + area.size.width);
        let bottom = flow.bottom.max(area.offset.y + area.size.height);
        let flow = taffy::OofPositioningArea {
            size: taffy::Size {
                width: right - left,
                height: bottom - top,
            },
            offset: taffy::Point { x: left, y: top },
        };
        let size = self.doc.physical_unrounded_geometry(contained.owner).1.size;
        let place = |area| self.physical_in(contained.owner, size, area);
        let (whole, flow) = (place(area), place(flow));
        let left = flow.location.x - whole.location.x;
        let top = flow.location.y - whole.location.y;
        Some(Area {
            left,
            top,
            right: left + flow.size.width,
            bottom: top + flow.size.height,
        })
    }

    /// The corner in the page, and the size, of the area `contained` in
    fn containing_area(&self, id: NodeId, contained: &Contained) -> ([f32; 2], Area) {
        let (at, owner) = self.doc.physical_unrounded_geometry(contained.owner);
        let area = self.physical_in(contained.owner, owner.size, self.area_of(id, contained));
        let scrolled = self.nodes[contained.owner].scroll_offset();
        let cancel = super::paint_tree::fixed_scroll_cancel(&self.nodes, id);
        let corner = [
            at.x + area.location.x - scrolled.x as f32 + cancel.x,
            at.y + area.location.y - scrolled.y as f32 + cancel.y,
        ];
        let room = Area {
            left: 0.0,
            top: 0.0,
            right: area.size.width,
            bottom: area.size.height,
        };
        (corner, room)
    }

    /// `area`, in the axes of the layout of the box `owner` of the physical size `size`, as a
    /// physical layout
    fn physical_in(
        &self,
        owner: NodeId,
        size: taffy::Size<f32>,
        area: taffy::OofPositioningArea,
    ) -> taffy::Layout {
        let layout = taffy::Layout {
            location: area.offset,
            size: area.size,
            ..taffy::Layout::new()
        };
        self.physical_of(owner, size, layout)
    }

    #[cfg(feature = "writing-mode")]
    fn physical_of(
        &self,
        owner: NodeId,
        size: taffy::Size<f32>,
        layout: taffy::Layout,
    ) -> taffy::Layout {
        super::writing_mode::physical_layout(layout, self.layout_wm_of(owner), size)
    }

    #[cfg(not(feature = "writing-mode"))]
    fn physical_of(&self, _: NodeId, _: taffy::Size<f32>, layout: taffy::Layout) -> taffy::Layout {
        layout
    }

    /// Lays the box `id` out in the place `choice`
    fn try_placement(&mut self, id: NodeId, contained: &Contained, choice: &Choice) {
        self.nodes[id].clear_layout_cache();
        self.lay_out_in(id, contained, choice, choice.style.clone());
        if choice.aims.iter().all(Option::is_none) {
            return;
        }
        // How large it is says how far its middle is from its edges
        let Some(zoom) = self.nodes[id].style().map(|style| style.effective_zoom()) else {
            return;
        };
        let margin_box = self.margin_box(id, contained);
        let mut style = Arc::unwrap_or_clone(choice.style.clone());
        for (horizontal, aim) in [true, false].into_iter().zip(choice.aims) {
            let Some(aim) = aim else {
                continue;
            };
            let edges = choice.room.along(horizontal);
            let [first, last] = margin_box.along(horizontal);
            let start = aim.start_of(last - first, edges, choice.block.along(horizontal));
            let by = start + (last - first) / 2.0 - (edges[0] + edges[1]) / 2.0;
            let inset = Arc::make_mut(&mut style.groups.inset);
            let [start, end] = match horizontal {
                true => [&mut inset.left, &mut inset.right],
                false => [&mut inset.top, &mut inset.bottom],
            };
            for (value, by) in [(start, by), (end, -by)] {
                if let ComputedMargin::Lp(length) = value {
                    *length = px(length.resolve(0.0) + by / zoom);
                }
            }
            let vertical = self.nodes[contained.block]
                .style()
                .is_some_and(|style| style.axes.vertical);
            let to = AlignValue {
                overflow: Some("unsafe"),
                value: "center",
            };
            let flex = Arc::make_mut(&mut style.groups.flex);
            match horizontal == vertical {
                true => flex.align_self = to,
                false => flex.justify_self = to,
            }
        }
        self.lay_out_in(id, contained, choice, Arc::new(style));
    }

    /// Lays the box `id` out in `style`, that of the place `choice`
    fn lay_out_in(
        &mut self,
        id: NodeId,
        contained: &Contained,
        choice: &Choice,
        style: Arc<ComputedStyle>,
    ) {
        let Some(base) = self.nodes[id].style().cloned() else {
            return;
        };
        let placement = Placement {
            base,
            style,
            shown: choice.shown.clone(),
            option: choice.option,
            fits: false,
            default: choice.default,
        };
        self.doc.anchored.placements.insert(id, placement);
        let owner = crate::taffy_node_id(contained.owner);
        #[cfg(feature = "writing-mode")]
        let around = {
            let own = self.layout_wm_of(contained.owner);
            std::mem::replace(&mut self.layout_wm, own)
        };
        let mut output = taffy::LayoutOutput::HIDDEN;
        output.oof_candidates.push(contained.candidate);
        self.size_positioned_boxes(owner, &output, contained.area, contained.claims);
        taffy::compute_oof_layout_for_area(
            self,
            owner,
            &[contained.candidate],
            contained.area,
            contained.direction,
            contained.claims,
        );
        #[cfg(feature = "writing-mode")]
        {
            self.layout_wm = around;
        }
        let fits = self.fits(id, contained, choice);
        if let Some(placement) = self.doc.anchored.placements.get_mut(&id) {
            placement.fits = fits;
        }
    }

    /// Whether the margin box of `id`, laid out in the place `choice`, is in the room it has
    fn fits(&self, id: NodeId, contained: &Contained, choice: &Choice) -> bool {
        let (place, room) = (self.margin_box(id, contained), choice.room);
        place.left >= room.left - TOLERANCE
            && place.top >= room.top - TOLERANCE
            && place.right <= room.right + TOLERANCE
            && place.bottom <= room.bottom + TOLERANCE
    }

    /// The margin box of `id` as laid out, in the containing block `contained` in
    fn margin_box(&self, id: NodeId, contained: &Contained) -> Area {
        let owner = self.doc.physical_unrounded_geometry(contained.owner).1;
        let area = self.physical_in(contained.owner, owner.size, self.area_of(id, contained));
        let layout = *self.nodes[id].unrounded_layout();
        let layout = self.physical_of(contained.owner, owner.size, layout);
        let (at, margin) = (layout.location, layout.margin);
        let left = at.x - area.location.x - margin.left;
        let top = at.y - area.location.y - margin.top;
        Area {
            left,
            top,
            right: left + layout.size.width + margin.left + margin.right,
            bottom: top + layout.size.height + margin.top + margin.bottom,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    const CSS: &str = "body { margin: 0 } #block { position: relative; width: 400px; height: 300px }
        #anchor { anchor-name: --a; position: absolute; left: 100px; top: 120px; width: 60px; height: 40px }
        #box { position: absolute; position-anchor: --a; width: 50px; height: 30px }";

    fn page(css: &str, body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!("<style>{CSS} {css}</style>{body}");
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    const BODY: &str = "<div id=block><div id=anchor></div><div id=box></div></div>";

    fn rect(doc: &BaseDocument, id: &str) -> [f64; 4] {
        let node = doc.get_element_by_id(id).unwrap();
        let rect = doc.get_client_bounding_rect(node).unwrap();
        [rect.x, rect.y, rect.width, rect.height]
    }

    fn placed(css: &str) -> [f64; 4] {
        rect(&page(&format!("#box {{ {css} }}"), BODY), "box")
    }

    #[test]
    fn insets_and_sizes_are_of_the_anchor() {
        assert_eq!(
            placed("top: anchor(bottom); left: anchor(left)"),
            [100.0, 160.0, 50.0, 30.0]
        );
        assert_eq!(
            placed("bottom: anchor(top); right: anchor(--a 50%)"),
            [80.0, 90.0, 50.0, 30.0]
        );
        let wide = placed("top: 0; left: calc(anchor(right) + 5px); width: anchor-size(width)");
        assert_eq!(wide, [165.0, 0.0, 60.0, 30.0]);
        let without = placed("top: anchor(--none bottom, 7px); left: anchor(--none left)");
        assert_eq!(without, [0.0, 7.0, 50.0, 30.0]);
    }

    #[test]
    fn a_limit_that_stretches_is_the_room_between_the_insets() {
        let body = "<div id=block><div id=anchor></div><div id=box><p></div></div>";
        for (css, expected) in [
            ("max-height: stretch; top: 20px", [0.0, 20.0, 50.0, 280.0]),
            (
                "max-height: stretch; bottom: 20px; margin: 5px",
                [5.0, 5.0, 50.0, 270.0],
            ),
            (
                "max-height: stretch; position-area: bottom",
                [105.0, 160.0, 50.0, 140.0],
            ),
            (
                "max-height: stretch; position: fixed; top: 50px",
                [0.0, 50.0, 50.0, 550.0],
            ),
            (
                "min-width: stretch; left: 30px; top: 0; max-height: 10px",
                [30.0, 0.0, 370.0, 10.0],
            ),
        ] {
            let css = format!("p {{ margin: 0; height: 900px }} #box {{ height: auto; {css} }}");
            assert_eq!(rect(&page(&css, body), "box"), expected, "{css}");
        }
    }

    #[test]
    fn an_area_is_around_the_anchor() {
        assert_eq!(placed("position-area: bottom"), [105.0, 160.0, 50.0, 30.0]);
        assert_eq!(placed("position-area: top left"), [50.0, 90.0, 50.0, 30.0]);
        assert_eq!(
            placed("position-area: right span-bottom"),
            [160.0, 120.0, 50.0, 30.0]
        );
        assert_eq!(
            placed("position-area: bottom; width: 100%"),
            [0.0, 160.0, 400.0, 30.0]
        );
        assert_eq!(
            placed("position-area: center; align-self: stretch; height: auto"),
            [105.0, 120.0, 50.0, 40.0]
        );
        assert_eq!(
            placed("justify-self: anchor-center; top: 0; left: 0; right: 0"),
            [105.0, 0.0, 50.0, 30.0]
        );
        let wide = placed("justify-self: anchor-center; top: 0; left: 0; right: 0; width: 300px");
        assert_eq!(
            wide,
            [0.0, 0.0, 300.0, 30.0],
            "it stays in its containing block"
        );
        assert_eq!(
            placed("position-area: top; left: 20px"),
            [20.0, 90.0, 50.0, 30.0]
        );
    }

    #[test]
    fn a_box_takes_the_first_place_it_fits_in() {
        let tall = "position-area: bottom; height: 130px; position-try-fallbacks:";
        assert_eq!(
            placed("position-area: bottom; height: 130px"),
            [105.0, 160.0, 50.0, 130.0]
        );
        assert_eq!(
            placed(&format!("{tall} flip-block")),
            [105.0, 160.0, 50.0, 130.0],
            "fits"
        );
        let taller = tall.replace("130", "145");
        assert_eq!(
            placed(&format!("{taller} flip-block")),
            [105.0, 155.0, 50.0, 145.0],
            "fits nowhere"
        );
        assert_eq!(
            placed(&format!("{taller} flip-block, right span-all")),
            [160.0, 67.5, 50.0, 145.0]
        );
        let doc = page(
            "#box { top: anchor(bottom); left: 0; height: 145px; position-try-fallbacks: --side }
             @position-try --side { inset: 10px auto auto anchor(right); width: 90px }",
            BODY,
        );
        assert_eq!(rect(&doc, "box"), [160.0, 10.0, 90.0, 145.0]);
    }

    #[test]
    fn a_page_from_right_to_left() {
        let css = "body { margin: 0 } html { direction: rtl; width: 1600px; height: 900px }
             #a { anchor-name: --a; position: absolute; left: 400px; top: 100px; width: 40px; height: 40px }
             #f, #g { width: 30px; height: 20px; position-anchor: --a; position-area: bottom right }
             #f { position: fixed } #g { position: absolute }";
        let doc = page(css, "<div id=a></div><div id=f></div><div id=g></div>");
        assert_eq!(rect(&doc, "a"), [400.0, 100.0, 40.0, 40.0]);
        assert_eq!(rect(&doc, "f"), [440.0, 140.0, 30.0, 20.0]);
        assert_eq!(rect(&doc, "g"), [440.0, 140.0, 30.0, 20.0]);
    }

    #[test]
    fn a_box_follows_its_anchor() {
        let body = "<div id=block><div id=scroller style='width: 200px; height: 200px; overflow: scroll'>
            <div style='height: 500px'><div id=in style='anchor-name: --in; width: 20px; height: 20px'></div></div>
            </div><div id=box></div></div>";
        let mut doc = page(
            "#box { position-anchor: --in; position-area: bottom }",
            body,
        );
        let was = rect(&doc, "box");
        assert_eq!(was[1], 20.0);
        let scroller = doc.get_element_by_id("scroller").unwrap();
        doc.scroll_node_by(scroller, 0.0, -15.0, |_| {});
        doc.resolve(0.0);
        assert_eq!(rect(&doc, "box")[1], 5.0);
        let anchor = doc.get_element_by_id("in").unwrap();
        doc.mutate().set_style_property(anchor, "height", "50px");
        doc.resolve(0.0);
        assert_eq!(rect(&doc, "box")[1], 35.0);
    }

    #[test]
    fn a_box_whose_anchor_is_no_longer_asked_goes_back() {
        let mut doc = page(
            "#box { left: anchor(--in right); width: 20px; height: 20px }
             #box.x { left: auto; right: anchor(--none left) }",
            "<div id=in style='anchor-name: --in; width: 40px; height: 40px'></div><div id=box></div>",
        );
        assert_eq!(rect(&doc, "box")[0], 40.0);
        let class = markup5ever::QualName::new(None, markup5ever::ns!(), "class".into());
        let anchored = doc.get_element_by_id("box").unwrap();
        doc.mutate().set_attribute(anchored, class, "x");
        doc.resolve(0.0);
        assert_eq!(rect(&doc, "box")[0], 0.0);
    }

    #[test]
    fn only_what_a_default_anchor_places_goes_along_with_what_is_scrolled() {
        let body = "<div id=scroller style='width: 200px; height: 200px; overflow: scroll; position: relative'>
            <div style='width: 500px; height: 500px'></div><div id=in class=in></div></div>
            <div id=still></div><div id=other></div><div id=default></div>";
        let css = ".in { anchor-name: --in; position: absolute; left: 50px; top: 60px; width: 20px; height: 20px }
            #still, #other, #default { position: fixed; width: 10px; height: 10px; top: anchor(--in top); left: anchor(--in left) }
            #other { position-anchor: --none } #default { position-anchor: --in }";
        let mut doc = page(css, body);
        let place = |doc: &BaseDocument| ["still", "other", "default"].map(|id| rect(doc, id)[1]);
        assert_eq!(place(&doc), [60.0; 3]);
        let scroller = doc.get_element_by_id("scroller").unwrap();
        doc.scroll_node_by(scroller, 0.0, -15.0, |_| {});
        doc.resolve(0.0);
        assert_eq!(place(&doc), [60.0, 60.0, 45.0]);
    }

    #[test]
    fn a_box_stays_where_it_was_shown_while_it_fits_there() {
        let css =
            "#box { position-area: top; position-try-fallbacks: bottom } #anchor { top: 10px }";
        let mut doc = page(css, BODY);
        let anchor = doc.get_element_by_id("anchor").unwrap();
        let place = |doc: &mut BaseDocument, top: &str| {
            doc.mutate().set_style_property(anchor, "top", top);
            doc.resolve(0.0);
            rect(doc, "box")[1]
        };
        assert_eq!(place(&mut doc, "10px"), 50.0);
        // (nothing was shown yet)
        assert_eq!(place(&mut doc, "120px"), 90.0);
        assert_eq!(place(&mut doc, "10px"), 50.0);
        doc.anchored_boxes_shown();
        assert_eq!(place(&mut doc, "120px"), 160.0);
        assert_eq!(place(&mut doc, "250px"), 220.0);
    }

    #[test]
    fn a_box_is_hidden_as_its_position_visibility_says() {
        let body = "<div id=block><div id=scroller style='width: 200px; height: 200px; overflow: scroll'>
            <div style='height: 500px'><div id=in style='anchor-name: --in; width: 20px; height: 20px'></div></div>
            </div><div id=box></div></div>";
        let mut doc = page(
            "#box { position-anchor: --in; position-area: bottom }",
            body,
        );
        let node = doc.get_element_by_id("box").unwrap();
        assert!(!doc.is_hidden_by_anchor(node));
        let scroller = doc.get_element_by_id("scroller").unwrap();
        doc.scroll_node_by(scroller, 0.0, -100.0, |_| {});
        doc.resolve(0.0);
        assert!(doc.is_hidden_by_anchor(node));
        doc.mutate()
            .set_style_property(node, "position-visibility", "always");
        doc.resolve(0.0);
        assert!(!doc.is_hidden_by_anchor(node));
        for (visibility, hidden) in [("no-overflow", true), ("anchor-valid", false)] {
            doc.mutate()
                .set_style_property(node, "position-visibility", visibility);
            doc.mutate().set_style_property(node, "width", "900px");
            doc.resolve(0.0);
            assert_eq!(doc.is_hidden_by_anchor(node), hidden, "{visibility}");
        }
    }

    #[test]
    fn a_transformed_anchor_is_where_it_is_seen() {
        let css = "#anchor { transform: translate(50px, 10px) scale(2) } #box { position-area: bottom right }";
        assert_eq!(rect(&page(css, BODY), "box"), [240.0, 190.0, 50.0, 30.0]);
    }

    #[test]
    fn a_box_larger_than_its_room_is_kept_in_what_can_be_scrolled_to() {
        let css = "body { height: 1000px } #b { anchor-name: --b; position: absolute; top: 500px; left: 0; width: 20px; height: 20px }
            #x, #y { position-anchor: --b; position-area: bottom; width: 20px; height: 200px } #x { position: absolute } #y { position: fixed }";
        let body = "<div id=b></div><div id=x></div><div id=y></div>";
        let place = |doc: &BaseDocument| ["x", "y"].map(|id| rect(doc, id)[1]);
        assert_eq!(place(&page(css, body)), [520.0, 520.0]);
        let css = css.replace("1000px", "auto");
        assert_eq!(place(&page(&css, body)), [520.0, 520.0]);
        let doc = page(&css, "<div id=b></div><div id=y></div>");
        assert_eq!(rect(&doc, "y")[1], 400.0);
    }

    #[cfg(feature = "writing-mode")]
    #[test]
    fn a_vertical_block_places_its_boxes_around_anchors() {
        for mode in ["vertical-rl", "vertical-lr"] {
            let css = format!(
                "#block {{ writing-mode: {mode} }} #box {{ left: anchor(right); top: anchor(top) }}"
            );
            let doc = page(&css, BODY);
            assert_eq!(rect(&doc, "box"), [160.0, 120.0, 50.0, 30.0], "{mode}");
            let css = format!("#block {{ writing-mode: {mode} }} #box {{ position-area: left }}");
            assert_eq!(
                rect(&page(&css, BODY), "box"),
                [50.0, 125.0, 50.0, 30.0],
                "{mode}"
            );
        }
        let body =
            "<div id=block><span id=in style='anchor-name: --a'>ab</span><div id=box></div></div>";
        let doc = page(
            "#block { writing-mode: vertical-rl } #box { left: anchor(right); top: anchor(top) }",
            body,
        );
        let anchor = rect(&doc, "in");
        assert_eq!(rect(&doc, "box")[..2], [anchor[0] + anchor[2], anchor[1]]);
    }
}
