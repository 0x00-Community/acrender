//! Construction of the paint tree (`Node::paint_children` and
//! `Node::stacking_context`) from the laid-out box tree.
//!
//! The pass runs once per frame after layout and builds *topology* only: which
//! node ids each node paints itself and which descendants paint as layers of
//! the nearest stacking-context root (acrender: positioned boxes and stacking
//! contexts, CSS 2.1 Appendix E). Geometry (a layer's offset from its
//! stacking-context root and the overflow clips between them) is derived at use
//! time from `final_layout()` and memoised per geometry generation, so
//! replaying a cached list for a clean subtree can never paint or hit-test a box
//! where layout no longer puts it. Painting (blitz-paint) and hit testing
//! (`Node::hit_inner`) walk the same lists, in opposite orders.

use crate::traits::node_id::NodeId;
use std::cell::{Cell, RefCell};
use std::ops::Range;
use thin_vec::ThinVec;

use crate::layout::damage::ALL_DAMAGE;
use crate::layout::damage::RestyleDamage;
use crate::node::{ElementData, has_mask_image};
use crate::tree::NodeTree;
use crate::{BaseDocument, Node};
use acss::values::shape::ClipPathOf;
use taffy::{Point, Rect};

/// Offset of the hoisted child `child_id` from the border box of its
/// stacking-context root `sc_root_id`, excluding the child's own
/// `final_layout().location`: the sum of `location - scroll_offset` of every
/// box strictly between the two on the child's positioning chain.
///
/// Walks `Node::containing_block` (the out-of-flow containing block for boxes
/// hoisted by Taffy, otherwise `layout_parent`, which is set for every layout
/// child by `resolve_layout_children`, anonymous blocks included).
pub fn hoisted_child_position(tree: &NodeTree, sc_root_id: NodeId, child_id: NodeId) -> Point<f32> {
    // acrender: hit testing can run between a removal and the next resolve
    let Some(child) = tree.get(child_id) else {
        return Point::ZERO;
    };
    let (position, reached) = chain_offset(tree, child.containing_block(), Some(sc_root_id));
    let position = add(position, fixed_scroll_cancel(tree, child_id));
    if reached {
        return position;
    }
    // acrender: a box hoisted past a stacking-context root that is not on its
    // containing-block chain (a negative z-index ::before of a fixed bar whose
    // containing block is the viewport): measure both from the document.
    let (root, _) = chain_offset(tree, Some(sc_root_id), None);
    let root = add(root, fixed_scroll_cancel(tree, sc_root_id));
    Point {
        x: position.x - root.x,
        y: position.y - root.y,
    }
}

fn add(a: Point<f32>, b: Point<f32>) -> Point<f32> {
    Point {
        x: a.x + b.x,
        y: a.y + b.y,
    }
}

/// The sum of `location - scroll_offset` from `start` up the containing-block
/// chain, stopping before `stop`; whether `stop` was reached.
fn chain_offset(
    tree: &NodeTree,
    start: Option<NodeId>,
    stop: Option<NodeId>,
) -> (Point<f32>, bool) {
    let mut position = Point::ZERO;
    let mut current = start;
    // acrender: a row or row group that is a layer is in the box of its table, as its cells are
    let part = stop.and_then(|stop| tree.get(stop));
    let part = part.filter(|part| part.is_row_or_group());
    let table = part.and_then(|part| part.layout_parent.get());
    while let Some(id) = current {
        if Some(id) == stop {
            return (position, true);
        }
        if let Some(part) = part.filter(|_| Some(id) == table) {
            let location = part.final_layout().location;
            position.x -= location.x;
            position.y -= location.y;
            return (position, true);
        }
        let Some(node) = tree.get(id) else {
            break;
        };
        let location = node.final_layout().location;
        let scroll_offset = *node.scroll_offset();
        position.x += location.x - scroll_offset.x as f32;
        position.y += location.y - scroll_offset.y as f32;
        current = node.containing_block();
    }
    (position, stop.is_none())
}

/// A fixed-position box whose containing block is the root element is
/// positioned against the viewport and does not scroll with it: the scroll the
/// chain walk applies is cancelled. A fixed box contained by a transformed
/// ancestor scrolls with it.
///
/// acrender: the root element's own containing block is the document node, so
/// "the root element" is a box whose containing block is the document or none
/// (checking for none alone never matched, and fixed boxes scrolled away)
pub(crate) fn fixed_scroll_cancel(tree: &NodeTree, id: NodeId) -> Point<f32> {
    fixed_to_viewport(tree, id).map_or(Point::ZERO, |cb| {
        let scroll_offset = *cb.scroll_offset();
        let viewport_scroll = tree.viewport_scroll();
        Point {
            x: scroll_offset.x as f32 + viewport_scroll.x as f32,
            y: scroll_offset.y as f32 + viewport_scroll.y as f32,
        }
    })
}

/// acrender: the containing block of `id` when that is the viewport's and `id` stays in place
/// while the viewport scrolls
pub(crate) fn fixed_to_viewport(tree: &NodeTree, id: NodeId) -> Option<&Node> {
    let node = tree.get(id)?;
    if node.taffy_position() != taffy::Position::Fixed {
        return None;
    }
    let cb = node.containing_block().and_then(|id| tree.get(id))?;
    // (a root element that contains it itself, with a transform or `contain: layout`, takes it along)
    if (cb.style()).is_some_and(|style| style.establishes_fixed_containing_block()) {
        return None;
    }
    cb.containing_block()
        .and_then(|id| tree.get(id))
        .is_none_or(|parent| matches!(parent.data, crate::node::NodeData::Document(_)))
        .then_some(cb)
}

/// acrender: a box that paints as a layer of its nearest stacking context (CSS 2.1 Appendix E
/// steps 3, 8 and 9): a stacking-context root (`z_index` is its z-index, `0` for `auto`) or a
/// positioned box with `z-index: auto` (`z_index` `0`), which paints as if it were one but leaves
/// its positioned descendants and stacking contexts to the same stacking context.
#[derive(Debug, Clone)]
pub struct HoistedPaintChild {
    pub node_id: NodeId,
    pub z_index: i32,
    /// acrender: the entry paints (and hit-tests) only the overlay scrollbars of `node_id`, a
    /// scroll container that is not a stacking context, right after the layers it contains
    /// (`z_index` is the highest of theirs, at least 0): they show above its positioned content,
    /// as in Chromium (`Node::hoisted_scrollbars`)
    pub scrollbars: bool,
    /// acrender: for a positioned inline span (which has no box of its own), the inline root in
    /// whose lines it draws: it is placed there, and painted and hit as its part of them (see
    /// `TextLayout::span_layers`)
    pub inline_root: Option<NodeId>,
    /// acrender: the spans with `opacity` below 1, a filter or a `mix-blend-mode`, or with
    /// something in them that blends with no more than is in them, whose groups start at this
    /// entry, outermost first, each with how many entries its group holds (this one and those
    /// after it): a stacking-context span and what stacks in it (see `stack_span_contexts`),
    /// painted as one picture
    pub groups: ThinVec<(NodeId, u32)>,
    /// `(geometry generation, offset from the stacking-context root)`, see
    /// [`Self::position`]. Generation `0` is never current.
    position: Cell<(u64, Point<f32>)>,
    /// `(geometry generation, clips)`, see [`Self::clips`].
    clips: RefCell<(u64, ThinVec<LayerClip>)>,
}

/// acrender: an overflow clip a layer paints and hit-tests through: the clipping box and the offset
/// of its border box from the stacking-context root's (as [`HoistedPaintChild::position`] plus the
/// box's own location).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerClip {
    pub node_id: NodeId,
    pub offset: Point<f32>,
    /// The box shows no further than this, whether it clips its overflow or not: a float that is
    /// cut off (see [`Node::cut_to`]), or a box with a `clip`
    pub cut_to: Option<kurbo::Rect>,
    /// The box clips its overflow
    pub overflow: bool,
}

impl LayerClip {
    fn new(
        tree: &NodeTree,
        sc_root_id: NodeId,
        node_id: NodeId,
        cut_to: Option<kurbo::Rect>,
        overflow: bool,
    ) -> Self {
        let position = hoisted_child_position(tree, sc_root_id, node_id);
        let location = tree.get(node_id).map(|node| node.final_layout().location);
        Self {
            node_id,
            offset: add(position, location.unwrap_or(Point::ZERO)),
            cut_to,
            overflow,
        }
    }
}

impl HoistedPaintChild {
    /// acrender: the entry of the positioned inline span `node_id`, drawn in the lines of
    /// `inline_root`
    fn span(node_id: NodeId, z_index: i32, inline_root: NodeId) -> Self {
        Self {
            inline_root: Some(inline_root),
            ..Self::new(node_id, z_index)
        }
    }

    /// acrender: the box the child is placed in, whose offset from the stacking-context root is
    /// worked out up from there: its containing block, or a span's inline root
    fn placed_in(&self, tree: &NodeTree) -> Option<NodeId> {
        self.inline_root.or_else(|| {
            tree.get(self.node_id)
                .and_then(|node| node.containing_block())
        })
    }

    fn new(node_id: NodeId, z_index: i32) -> Self {
        Self {
            node_id,
            z_index,
            scrollbars: false,
            inline_root: None,
            groups: ThinVec::new(),
            position: Cell::new((0, Point::ZERO)),
            clips: RefCell::new((0, ThinVec::new())),
        }
    }

    /// acrender: the boxes between the stacking-context root `sc_root_id` and the child whose
    /// overflow clip applies to it, outermost first: the ones on its containing-block chain (an
    /// overflow clip applies to the boxes it contains, not to every descendant). None for a child
    /// adopted from a containing block outside the root ([`Self::escapes_overflow_of`]). The root's
    /// own clip is not among them. Computed at most once per geometry generation.
    pub fn clips(&self, tree: &NodeTree, sc_root_id: NodeId) -> std::cell::Ref<'_, [LayerClip]> {
        let generation = tree.geometry_generation();
        if self.clips.borrow().0 != generation {
            let mut clips = ThinVec::new();
            let mut current = self.placed_in(tree);
            let mut inner = tree.get(self.node_id);
            let mut reached = false;
            let part = tree.get(sc_root_id).filter(|root| root.is_row_or_group());
            let table = part.and_then(|part| part.layout_parent.get());
            while let Some(id) = current {
                // (a `clip` cuts off all that is in the box, what is fixed too)
                let up = |inner: &Node| inner.layout_parent.get().or(inner.parent);
                let fixed = inner.filter(|inner| inner.taffy_position() == taffy::Position::Fixed);
                let passed = std::iter::successors(fixed.and_then(up), |id| up(tree.get(*id)?))
                    .take_while(|between| *between != id && *between != sc_root_id)
                    .filter_map(|between| Some((between, tree.get(between)?.clip_rect()?)));
                for (between, cut) in passed {
                    clips.push(LayerClip::new(tree, sc_root_id, between, Some(cut), false));
                }
                if id == sc_root_id || Some(id) == table {
                    reached = true;
                    break;
                }
                let Some(node) = tree.get(id) else {
                    break;
                };
                let is_clipped = inner.is_none_or(|inner| !inner.is_unclipped_by(node));
                let overflow = node.overflow_clip().is_some() && is_clipped;
                let cuts = [node.cut_to(), node.clip_rect()].into_iter().flatten();
                let cut_to = cuts.reduce(|a, b| a.intersect(b));
                if cut_to.is_some() || overflow {
                    clips.push(LayerClip::new(tree, sc_root_id, id, cut_to, overflow));
                }
                inner = Some(node);
                current = node.containing_block();
            }
            if !reached {
                clips.clear();
            }
            clips.reverse();
            *self.clips.borrow_mut() = (generation, clips);
        }
        std::cell::Ref::map(self.clips.borrow(), |(_, clips)| clips.as_slice())
    }

    /// acrender: whether the point `(x, y)`, in the stacking-context root's unscrolled border-box
    /// space plus its scroll (where its layers are placed), is inside every clip of [`Self::clips`]
    /// (their padding boxes, as painted). A clipping box removed since the lists were built (hit
    /// testing runs between a mutation and the next resolve) contains nothing.
    pub fn clips_contain(&self, tree: &NodeTree, sc_root_id: NodeId, x: f32, y: f32) -> bool {
        self.clips(tree, sc_root_id).iter().all(|clip| {
            let Some(node) = tree.get(clip.node_id) else {
                return false;
            };
            let (x, y) = (x - clip.offset.x, y - clip.offset.y);
            let at = (f64::from(x), f64::from(y));
            clip.cut_to.is_none_or(|shown| shown.contains(at))
                && (!clip.overflow || node.shows_overflow_at(x, y))
        })
    }

    /// The child's offset from the border box of its stacking-context root
    /// (`sc_root_id`), excluding the child's own `final_layout().location`.
    /// Computed at most once per geometry generation.
    pub fn position(&self, tree: &NodeTree, sc_root_id: NodeId) -> Point<f32> {
        let generation = tree.geometry_generation();
        let (stamp, cached) = self.position.get();
        if stamp == generation {
            return cached;
        }
        let position = match self.inline_root {
            Some(root) => {
                let (position, reached) = chain_offset(tree, Some(root), Some(sc_root_id));
                match reached {
                    true => position,
                    false => hoisted_child_position(tree, sc_root_id, root),
                }
            }
            None => hoisted_child_position(tree, sc_root_id, self.node_id),
        };
        self.position.set((generation, position));
        position
    }

    /// acrender: whether the child was adopted by the stacking-context root `sc_root_id` from a
    /// containing block outside it (a fixed box whose containing block is the viewport, nested in
    /// a scrolling fixed menu). It paints in that stacking context, but the root's overflow clip
    /// and scroll belong to the root's own containing-block chain, not the child's.
    pub fn escapes_overflow_of(&self, tree: &NodeTree, sc_root_id: NodeId) -> bool {
        !chain_offset(tree, self.placed_in(tree), Some(sc_root_id)).1
    }

    /// Whether the overflow clip of `sc_root_id` leaves the child out: it escapes it
    /// ([`Self::escapes_overflow_of`]), or it is in a caption of that table or the legend of that
    /// fieldset
    pub fn is_outside_clip_of(&self, tree: &NodeTree, sc_root_id: NodeId) -> bool {
        let is_left_out = || {
            let table = tree.get(sc_root_id).filter(|n| n.may_leave_out_of_clip())?;
            let up = |node: &&Node| tree.get(node.containing_block()?);
            let mut around = std::iter::successors(tree.get(self.node_id), up);
            let around = around.by_ref().take_while(|node| node.id != sc_root_id);
            Some(around.last()?.is_unclipped_by(table))
        };
        self.escapes_overflow_of(tree, sc_root_id) || is_left_out() == Some(true)
    }

    /// Whether it, or a layer it lets out itself, escapes `sc_root_id`
    fn is_let_out(&self, tree: &NodeTree, sc_root_id: NodeId) -> bool {
        let inner = || tree.get(self.node_id)?.stacking_context.as_ref();
        self.escapes_overflow_of(tree, sc_root_id)
            || inner().is_some_and(|inner| inner.lets_out(tree, self.node_id))
    }

    /// acrender: the area the child paints, in CSS pixels relative to the border box of its
    /// stacking-context root `sc_root_id` (unscrolled): its scrollable overflow and its ink,
    /// transformed, or a span's part of its inline root's lines; `None` for an entry whose node was removed since the
    /// lists were built. `scale` is the device pixel ratio `scrollable_overflow` is stored in.
    pub fn area(&self, tree: &NodeTree, sc_root_id: NodeId, scale: f64) -> Option<Rect<f32>> {
        self.area_or_ink(tree, sc_root_id, scale, false)
    }

    /// acrender: the area the child may paint, as [`area`](Self::area) but its ink: its ink
    /// overflow, or a span's ink in its inline root's lines (`SpanLayers::ink`); what an effect
    /// layer of a span holding it bounds itself by
    pub fn ink_area(&self, tree: &NodeTree, sc_root_id: NodeId, scale: f64) -> Option<Rect<f32>> {
        self.area_or_ink(tree, sc_root_id, scale, true)
    }

    fn area_or_ink(
        &self,
        tree: &NodeTree,
        sc_root_id: NodeId,
        scale: f64,
        ink: bool,
    ) -> Option<Rect<f32>> {
        let node = tree.get(self.node_id)?;
        let position = self.position(tree, sc_root_id);
        // acrender: a positioned inline span draws its part of its inline root's lines
        if let Some(root) = self.inline_root {
            let text = tree
                .get(root)?
                .element_data()?
                .inline_layout_data
                .as_deref()?;
            let bounds = text.span_layers.ink.get(&self.node_id).map(|r| Rect {
                left: r.x0 as f32,
                top: r.y0 as f32,
                right: r.x1 as f32,
                bottom: r.y1 as f32,
            });
            let bounds = bounds.or_else(|| text.span_layers.bounds.get(&self.node_id).copied())?;
            let stuck = text.stuck.get(&self.node_id).copied();
            let stuck = stuck.unwrap_or(taffy::Point::ZERO);
            let bounds = crate::layout::inline::moved_by(bounds, stuck);
            let bounds = text.line_space().rect_to_box(bounds);
            let corner = text.content_corner();
            let (x, y) = (position.x + corner.x, position.y + corner.y);
            return Some(Rect {
                left: x + bounds.left,
                top: y + bounds.top,
                right: x + bounds.right,
                bottom: y + bounds.bottom,
            });
        }
        let location = node.final_layout().location;
        // a box in the space of another one has no place of its own in the plane around it: that
        // one answers for it
        if node.space_of_other().is_some() {
            return None;
        }
        let mut overflow = match ink {
            true => *node.filtered_ink(),
            // the boxes of the inline elements in its lines can be past its scrollable overflow
            false => (node.scrollable_overflow()).union(*node.ink_overflow()),
        };
        if let Some(transform) = node.transform().as_deref() {
            overflow = transform.transform_rect_bbox(overflow);
        } else if let Some(space) = node.space() {
            overflow = space.ink()?;
        }
        let left = position.x + location.x;
        let top = position.y + location.y;
        let mut rect = Rect {
            left: left + (overflow.x0 / scale) as f32,
            top: top + (overflow.y0 / scale) as f32,
            right: left + (overflow.x1 / scale) as f32,
            bottom: top + (overflow.y1 / scale) as f32,
        };
        // acrender: a box the child's own stacking context adopted from outside it (a fixed
        // submenu of a fixed menu) lies outside the child's overflow but is hit through it
        if node.transform().is_none()
            && node.space().is_none()
            && let Some(inner) = &node.stacking_context
            && let Some(nested) = match ink {
                true => inner.escaping_ink(tree, self.node_id, scale),
                false => (inner.lets_out(tree, self.node_id))
                    .then(|| inner.hoisted_content_bbox(tree, self.node_id, scale)),
            }
        {
            let scroll = node.scroll_offset();
            rect.left = rect.left.min(left + nested.left - scroll.x as f32);
            rect.top = rect.top.min(top + nested.top - scroll.y as f32);
            rect.right = rect.right.max(left + nested.right - scroll.x as f32);
            rect.bottom = rect.bottom.max(top + nested.bottom - scroll.y as f32);
        }
        Some(rect)
    }

    /// Whether [`Self::position`] is memoised for the current geometry generation.
    pub fn position_is_cached(&self, tree: &NodeTree) -> bool {
        self.position.get().0 == tree.geometry_generation()
    }
}

impl crate::Node {
    /// What the layers in a containing block outside this stacking context paint, in the space of
    /// [`Self::ink_overflow`]
    fn escaping_ink(&self) -> Option<kurbo::Rect> {
        let context = self.stacking_context.as_ref()?;
        let scale = self.layout_data().overflow_of.1;
        let area = context.escaping_ink(self.tree(), self.id, scale)?;
        let scroll = self.scroll_offset();
        let area = kurbo::Rect::new(
            area.left.into(),
            area.top.into(),
            area.right.into(),
            area.bottom.into(),
        );
        Some((area - kurbo::Vec2::new(scroll.x, scroll.y)).scale_from_origin(scale))
    }

    /// [`Self::ink_overflow`] and what the layers painted in this stacking context paint outside
    /// it: what an effect on the box is given
    pub fn layer_ink(&self) -> kurbo::Rect {
        let ink = *self.ink_overflow();
        self.escaping_ink().map_or(ink, |out| ink.union(out))
    }

    /// The same as the box's own `filter` spreads it, where any of it is seen. A box with a filter
    /// is the containing block of all in it: it lets no layer out.
    pub fn seen_ink(&self) -> kurbo::Rect {
        let ink = *self.filtered_ink();
        self.escaping_ink().map_or(ink, |out| ink.union(out))
    }
}

#[derive(Debug)]
pub struct StackingContext {
    pub children: ThinVec<HoistedPaintChild>,
    /// The number of hoisted point children with negative z_index
    pub negative_z_count: u32,
    /// `(geometry generation, bounding box of the hoisted children)`, see
    /// [`Self::hoisted_content_bbox`].
    hoisted_content_bbox: Cell<(u64, Rect<f32>)>,
    /// The same of [`Self::lets_out`]
    lets_out: Cell<(u64, bool)>,
}

impl StackingContext {
    /// Build a sorted stacking context from the hoisted entries collected for it.
    fn from_children(children: ThinVec<HoistedPaintChild>) -> Self {
        let mut sc = Self {
            children,
            negative_z_count: 0,
            hoisted_content_bbox: Cell::new((0, Rect::ZERO)),
            lets_out: Cell::new((0, false)),
        };
        sc.sort();
        sc
    }

    /// Bounding box (in CSS pixels relative to the stacking-context root
    /// `sc_root_id`, unscrolled) of the scrollable overflow of all hoisted
    /// children, including their transforms. `scale` is the device pixel
    /// ratio `scrollable_overflow` is stored in. Computed at most once per
    /// geometry generation.
    pub fn hoisted_content_bbox(
        &self,
        tree: &NodeTree,
        sc_root_id: NodeId,
        scale: f64,
    ) -> Rect<f32> {
        let generation = tree.geometry_generation();
        let (stamp, cached) = self.hoisted_content_bbox.get();
        if stamp == generation {
            return cached;
        }

        let child_rect = |child: &HoistedPaintChild| child.area(tree, sc_root_id, scale);
        let mut rects = self.children.iter().filter_map(child_rect);
        let mut area = rects.next().unwrap_or(Rect::ZERO);
        for pos in rects {
            area.left = area.left.min(pos.left);
            area.top = area.top.min(pos.top);
            area.right = area.right.max(pos.right);
            area.bottom = area.bottom.max(pos.bottom);
        }
        self.hoisted_content_bbox.set((generation, area));
        area
    }

    /// Whether some of its layers are in a containing block outside its root `sc_root_id`, whose
    /// overflow has nothing of them
    fn lets_out(&self, tree: &NodeTree, sc_root_id: NodeId) -> bool {
        let generation = tree.geometry_generation();
        let (stamp, cached) = self.lets_out.get();
        if stamp == generation {
            return cached;
        }
        let any = (self.children.iter()).any(|child| child.is_let_out(tree, sc_root_id));
        self.lets_out.set((generation, any));
        any
    }

    /// The ink of those layers, as [`HoistedPaintChild::ink_area`] gives it
    fn escaping_ink(&self, tree: &NodeTree, sc_root_id: NodeId, scale: f64) -> Option<Rect<f32>> {
        if !self.lets_out(tree, sc_root_id) {
            return None;
        }
        let out = (self.children.iter()).filter(|child| child.is_let_out(tree, sc_root_id));
        let areas = out.filter_map(|child| child.ink_area(tree, sc_root_id, scale));
        areas.reduce(|a, b| Rect {
            left: a.left.min(b.left),
            top: a.top.min(b.top),
            right: a.right.max(b.right),
            bottom: a.bottom.max(b.bottom),
        })
    }

    /// acrender: drop a removed node
    pub(crate) fn forget(&mut self, node_id: NodeId) {
        self.children.retain(|c| c.node_id != node_id);
        self.negative_z_count = self.children.iter().take_while(|c| c.z_index < 0).count() as u32;
    }

    pub fn sort(&mut self) {
        self.children.sort_by_key(|c| c.z_index);
        self.negative_z_count = self.children.iter().take_while(|c| c.z_index < 0).count() as u32;
    }

    pub fn neg_z_range(&self) -> Range<usize> {
        0..(self.negative_z_count as usize)
    }

    pub fn pos_z_range(&self) -> Range<usize> {
        (self.negative_z_count as usize)..self.children.len()
    }

    /// acrender: the layers with negative z-index, or the others (z-index auto / 0 in tree order,
    /// then the positive ones), in paint order
    pub fn layers(&self, negative: bool) -> &[HoistedPaintChild] {
        match negative {
            true => &self.children[self.neg_z_range()],
            false => &self.children[self.pos_z_range()],
        }
    }

    pub fn neg_z_hoisted_children(
        &self,
    ) -> impl ExactSizeIterator<Item = &HoistedPaintChild> + DoubleEndedIterator {
        self.children[self.neg_z_range()].iter()
    }

    pub fn pos_z_hoisted_children(
        &self,
    ) -> impl ExactSizeIterator<Item = &HoistedPaintChild> + DoubleEndedIterator {
        self.children[self.pos_z_range()].iter()
    }
}

impl BaseDocument {
    /// Rebuild `paint_children` and `stacking_context` for the tree rooted at
    /// `root_id` from the laid-out box tree.
    ///
    /// acrender: each node's layout children are placed either in its `paint_children` (in-flow
    /// blocks and floats, painted by the node) or, when they paint as layers (positioned boxes and
    /// stacking-context roots, see [`HoistedPaintChild`]), in the nearest ancestor stacking
    /// context, in tree order. An out-of-flow box is visited at its layout parent like any other
    /// box: its containing block places it ([`hoisted_child_position`]) and decides which overflow
    /// clips apply ([`HoistedPaintChild::clips`]), its ancestors decide where it paints.
    ///
    /// Subtrees whose stored damage lacks `REBUILD_STACKING_CONTEXT` are skipped: their
    /// own lists are still valid and the entries they contributed to the
    /// enclosing stacking context are replayed from `Node::sc_contribution_cache`.
    pub(crate) fn build_paint_tree(&mut self, root_id: NodeId) {
        self.build_paint_tree_impl(root_id, None);
    }

    /// acrender: goes on from the rows and row groups `open` of a table, which are layers
    /// (`layout::part_layers`), to those of `path`, the ones the next box is in. `entries` are
    /// those of the stacking context at the end of `open`; each part that is a stacking context
    /// keeps the entries around it
    fn enter_parts(
        &mut self,
        open: &mut Vec<(NodeId, Option<ThinVec<HoistedPaintChild>>)>,
        path: &[NodeId],
        entries: &mut ThinVec<HoistedPaintChild>,
    ) {
        let same = open.iter().zip(path).take_while(|(a, b)| a.0 == **b);
        let same = same.count();
        while open.len() > same {
            if let Some((part, Some(around))) = open.pop() {
                let own = std::mem::replace(entries, around);
                self.nodes[part].stacking_context =
                    Some(Box::new(StackingContext::from_children(own)));
            }
        }
        for &part in &path[same..] {
            let node = &self.nodes[part];
            let is_sc_root = node.is_stacking_context_root(false);
            let z_index = match is_sc_root {
                true => node.used_z_index(false),
                false => 0,
            };
            entries.push(HoistedPaintChild::new(part, z_index));
            open.push((part, is_sc_root.then(|| std::mem::take(entries))));
        }
    }

    /// acrender: the parts of the table `table_id` that are layers; none of them has a stacking
    /// context yet
    fn reset_parts(&mut self, table_id: NodeId) -> Option<super::part_layers::PartLayers> {
        let parts: Vec<NodeId> = self.nodes[table_id].table_context()?.parts().collect();
        for part in parts {
            if let Some(node) = self.nodes.get_mut(part) {
                node.stacking_context = None;
            }
        }
        self.part_layers_of(table_id)
    }

    /// `stacking_context` is the entry list of the nearest ancestor stacking
    /// context, or `None` when `node_id` is itself a stacking-context root.
    fn build_paint_tree_impl(
        &mut self,
        node_id: NodeId,
        stacking_context: Option<&mut ThinVec<HoistedPaintChild>>,
    ) {
        {
            let node = &self.nodes[node_id];
            // `propagate_damage_flags` stores the union of a node's own and
            // its descendants' damage on the node, so the absence of
            // `REBUILD_STACKING_CONTEXT` (which every heavier level implies)
            // means nothing in the subtree can have changed a paint list.
            // Anonymous boxes are never skipped: damage marking walks the DOM
            // parent chain, which bypasses them.
            //
            // Whether a node is a stacking-context root also depends on its
            // parent (z-indexed flex/grid items), which does not damage the
            // node itself, so the role the caller resolved must match the one
            // this node was last built with.
            let role_unchanged = node.stacking_context.is_some() == stacking_context.is_none();
            let clean = role_unchanged
                && !node
                    .damage()
                    .unwrap_or(ALL_DAMAGE)
                    .contains(RestyleDamage::REBUILD_STACKING_CONTEXT)
                && !node.is_anonymous();
            if clean {
                if let Some(stacking_context) = stacking_context {
                    stacking_context.extend(node.sc_contribution_cache.borrow().iter().cloned());
                }
                return;
            }
        }

        let Some(display) = self.nodes[node_id].display_style() else {
            return;
        };

        // Entries collected from this subtree go directly into the storage
        // that will hold them afterwards: the node's own stacking context for
        // a root, otherwise its contribution cache (from which they are copied
        // into the enclosing stacking context below).
        let mut entries = {
            let node = &mut self.nodes[node_id];
            let mut entries = match stacking_context {
                None => node
                    .stacking_context
                    .take()
                    .map(|sc| sc.children)
                    .unwrap_or_default(),
                Some(_) => std::mem::take(&mut *node.sc_contribution_cache.borrow_mut()),
            };
            entries.clear();
            entries
        };

        let skipped = self.nodes[node_id].hides_contents();
        let is_left_out = self.nodes[node_id].leaves_contents_out();
        let children = match is_left_out {
            true => None,
            false => self.nodes[node_id].layout_children.borrow_mut().take(),
        };
        if let Some(children) = children {
            let is_flex_or_grid = display.inside().holds_items();

            let mut paint_children = self.nodes[node_id]
                .paint_children
                .borrow_mut()
                .take()
                .unwrap_or_default();
            paint_children.clear();
            paint_children.reserve(children.len());

            // acrender: layout children are in (order-modified) tree order. An entry is
            // pushed before its subtree is visited: a layer that is not a
            // stacking-context root shares the list with its descendants'.
            // the rows and row groups of a table that are layers, and those the walk is in
            let is_table = self.nodes[node_id].flags.is_table_root();
            let parts = match is_table {
                true => self.reset_parts(node_id),
                false => None,
            };
            let mut open = Vec::new();
            // acrender: the positioned inline spans of an inline root are layers (see
            // `TextLayout::span_layers`), put among its boxes in tree order, and the boxes in them
            // are layers too, after them, not painted with the lines
            let layered = match skipped {
                true => None,
                false => self.span_layer_entries(node_id, &children),
            };
            // acrender: where each child's entries start and the span it is in, when a span is a
            // stacking context (`stack_span_contexts`)
            let mut child_starts: Vec<(usize, Option<NodeId>)> = Vec::new();
            let span_contexts = layered.as_ref().is_some_and(|(spans, _)| {
                spans
                    .iter()
                    .any(|&(span, _, _)| self.nodes[span].is_stacking_context_root(false))
            });
            let mut next_span = 0;
            let mut flush = |entries: &mut ThinVec<HoistedPaintChild>, before: Option<u32>| {
                if let Some((spans, _)) = &layered {
                    while let Some(&(span, place, z_index)) = spans.get(next_span)
                        && before.is_none_or(|before| place < before)
                    {
                        entries.push(HoistedPaintChild::span(span, z_index, node_id));
                        next_span += 1;
                    }
                }
            };
            for (index, &child_id) in children.iter().enumerate() {
                let (place, in_span) = match &layered {
                    Some((_, boxes)) => boxes[index],
                    None => (None, false),
                };
                if place.is_some() {
                    flush(&mut entries, place);
                }
                if span_contexts {
                    child_starts.push((entries.len(), self.span_of(node_id, child_id)));
                }
                // acrender: nothing of what `position-visibility` hides or `content-visibility` skips
                // is painted, its lists are kept
                let child = &self.nodes[child_id];
                // of a `::backdrop` its element counts, whose own contents it is not in
                let shown = child.parent.filter(|_| child.is_anonymous());
                let shown = shown.map_or(child, |element| &self.nodes[element]);
                let skipped = skipped || child.is_in_top_layer() && shown.is_skipped();
                // what is cut off neither, but for the boxes out of flow in it that are placed by
                // another
                if !skipped && self.is_suppressed(child_id) {
                    let mut hidden = ThinVec::new();
                    crate::with_stack(|| self.build_paint_tree_impl(child_id, Some(&mut hidden)));
                    hidden.retain(|entry| !self.is_in_suppressed(entry.node_id));
                    entries.append(&mut hidden);
                    continue;
                }
                if skipped || self.is_hidden_by_anchor(child_id) {
                    let mut hidden = ThinVec::new();
                    crate::with_stack(|| self.build_paint_tree_impl(child_id, Some(&mut hidden)));
                    continue;
                }
                let child = &self.nodes[child_id];
                let is_sc_root = child.is_stacking_context_root(is_flex_or_grid);
                if let Some(parts) = &parts {
                    let path = parts.path_to(&self.nodes, child_id);
                    self.enter_parts(&mut open, &path, &mut entries);
                }
                let child = &self.nodes[child_id];
                // acrender: a <foreignObject> paints with the shapes around it, not as a layer
                if self.is_in_svg_tree(child) {
                    paint_children.push(child_id);
                } else if child.paints_as_layer(is_sc_root) || !open.is_empty() {
                    let z_index = match is_sc_root {
                        true => child.used_z_index(is_flex_or_grid),
                        false => 0,
                    };
                    entries.push(HoistedPaintChild::new(child_id, z_index));
                } else if in_span {
                    entries.push(HoistedPaintChild::new(child_id, 0));
                } else {
                    paint_children.push(child_id);
                }
                let first_descendant = entries.len();
                // (the controls of a video are part of its picture: what is over it is over them)
                let is_video = child.element_data().is_some_and(ElementData::is_video);
                let into = match is_sc_root || is_video {
                    true => None,
                    false => Some(&mut entries),
                };
                crate::with_stack(|| self.build_paint_tree_impl(child_id, into));

                // acrender: a scroll container that is not a stacking context paints its overlay
                // scrollbars after the layers it contains (those whose containing-block chain
                // passes through it), not under them: the entry follows them in tree order and
                // takes the highest z-index among them, so the z-sort keeps it after the last
                let child = &self.nodes[child_id];
                let contained_z = match !is_sc_root && child.is_scroll_container() {
                    true => entries[first_descendant..]
                        .iter()
                        .filter(|entry| {
                            !entry.scrollbars && self.contains_box(child_id, entry.node_id)
                        })
                        .map(|entry| entry.z_index)
                        .max(),
                    false => None,
                };
                child.hoisted_scrollbars.set(contained_z.is_some());
                if let Some(z_index) = contained_z {
                    let mut entry = HoistedPaintChild::new(child_id, z_index.max(0));
                    entry.scrollbars = true;
                    entries.push(entry);
                }
            }

            self.enter_parts(&mut open, &[], &mut entries);
            flush(&mut entries, None);
            if span_contexts && let Some((spans, _)) = &layered {
                self.stack_span_contexts(node_id, spans, &child_starts, &mut entries);
            }

            let node = &self.nodes[node_id];
            *node.paint_children.borrow_mut() = Some(paint_children);
            *node.layout_children.borrow_mut() = Some(children);
        } else if !skipped && let Some((spans, _)) = self.span_layer_entries(node_id, &[]) {
            for &(span, _, z_index) in &spans {
                entries.push(HoistedPaintChild::span(span, z_index, node_id));
            }
            self.stack_span_contexts(node_id, &spans, &[], &mut entries);
        }

        let node = &mut self.nodes[node_id];
        if let Some(stacking_context) = stacking_context {
            node.stacking_context = None;
            stacking_context.extend(entries.iter().cloned());
            *node.sc_contribution_cache.borrow_mut() = entries;
        } else {
            node.sc_contribution_cache.borrow_mut().clear();
            node.stacking_context = Some(Box::new(StackingContext::from_children(entries)));
        }
    }
}

impl BaseDocument {
    /// acrender: for the inline root `root_id`, when it has positioned spans (see
    /// `TextLayout::span_layers`): the spans in tree order, each with its place in the walk of the
    /// root's inline content and the z-index it stacks by (its own when it is a stacking context,
    /// else 0, as a positioned box with `z-index: auto`), and for each of `children` (the root's
    /// layout children) its place in that walk and whether it is in a positioned span (it then
    /// paints as a layer after that span, with z-index 0, as part of what the span paints)
    #[allow(clippy::type_complexity)]
    fn span_layer_entries(
        &self,
        root_id: NodeId,
        children: &[NodeId],
    ) -> Option<(Vec<(NodeId, u32, i32)>, Vec<(Option<u32>, bool)>)> {
        let text = self.nodes[root_id]
            .element_data()?
            .inline_layout_data
            .as_deref()?;
        let layers = &text.span_layers;
        if layers.spans.is_empty() {
            return None;
        }
        let spans = layers
            .spans
            .iter()
            .map(|&(span, place)| {
                let node = &self.nodes[span];
                let z_index = match node.is_stacking_context_root(false) {
                    true => node.used_z_index(false),
                    false => 0,
                };
                (span, place, z_index)
            })
            .collect();
        let boxes = children
            .iter()
            .map(|child| {
                (
                    layers.boxes.get(child).copied(),
                    text.layer_of(*child).is_some(),
                )
            })
            .collect();
        Some((spans, boxes))
    }

    /// acrender: the innermost positioned span of the inline root `root_id`'s lines that `id`
    /// is in (`id` itself when it is one)
    fn span_of(&self, root_id: NodeId, id: NodeId) -> Option<NodeId> {
        self.nodes[root_id]
            .element_data()?
            .inline_layout_data
            .as_deref()?
            .layer_of(id)
    }

    /// acrender: a positioned span that is a stacking context (CSS 2.1 Appendix E, a z-index)
    /// paints the layers in it inside it, as Chrome does: the entries after its own in `entries`
    /// that are in it (the positioned spans in it and the entries of the boxes in it, which
    /// follow it in tree order) are put in order by their own z-index, those below 0 before the
    /// span's own entry (its background paints after them, Appendix E step 6), and all take its
    /// z-index, so that they stack as one layer of the enclosing stacking context. Innermost
    /// spans first, so that one in another is a single layer of the outer one by then.
    /// `child_starts` holds where the entries of each of the root's layout children start and
    /// the span the child is in; `spans` is `span_layer_entries`'s.
    fn stack_span_contexts(
        &self,
        root_id: NodeId,
        spans: &[(NodeId, u32, i32)],
        child_starts: &[(usize, Option<NodeId>)],
        entries: &mut [HoistedPaintChild],
    ) {
        let fades = |span: NodeId| {
            let node = &self.nodes[span];
            let style = node.style();
            node.blend_mode().is_some()
                || style.is_some_and(|style| {
                    style.groups.opacity().0 < 1.0
                        || !style.groups.filter().0.is_empty()
                        || !style.groups.backdrop_filter().0.is_empty()
                        || !matches!(style.groups.clip_path(), ClipPathOf::None)
                        || has_mask_image(&style.groups)
                })
        };
        let blends = |entry: &HoistedPaintChild| {
            let blended = |id: NodeId| self.nodes[id].blend_mode().is_some();
            entry.groups.iter().any(|&(span, _)| blended(span))
                || (entry.inline_root.is_none() && blended(entry.node_id))
        };
        let contexts: crate::maps::HashMap<NodeId, i32> = spans
            .iter()
            .filter(|&&(span, _, _)| self.nodes[span].is_stacking_context_root(false))
            .map(|&(span, _, z_index)| (span, z_index))
            .collect();
        if contexts.is_empty() {
            return;
        }
        // The spans open at each entry, outermost first, with where their entries start; a
        // span closes at the first entry that is not in it
        let mut open: Vec<(NodeId, usize)> = Vec::new();
        let mut groups: Vec<(usize, usize, i32)> = Vec::new();
        let mut child = 0;
        for index in 0..=entries.len() {
            let (owner, span) = match entries.get(index) {
                None => (None, None),
                Some(entry) if entry.inline_root == Some(root_id) => {
                    let parent = self.nodes[entry.node_id].parent;
                    let owner = parent.and_then(|parent| self.span_of(root_id, parent));
                    (owner, Some(entry.node_id))
                }
                Some(_) => {
                    while child_starts
                        .get(child + 1)
                        .is_some_and(|&(start, _)| start <= index)
                    {
                        child += 1;
                    }
                    let owner = child_starts
                        .get(child)
                        .filter(|&&(start, _)| start <= index)
                        .and_then(|&(_, owner)| owner);
                    (owner, None)
                }
            };
            while let Some(&(top, start)) = open.last()
                && Some(top) != owner
            {
                open.pop();
                if let Some(&z_index) = contexts.get(&top) {
                    groups.push((start, index, z_index));
                }
            }
            if let Some(span) = span {
                open.push((span, index));
            }
        }
        for (start, end, z_index) in groups {
            let inner = &mut entries[start + 1..end];
            inner.sort_by_key(|entry| entry.z_index);
            let below = inner.iter().take_while(|entry| entry.z_index < 0).count();
            entries[start..start + 1 + below].rotate_left(1);
            for entry in &mut entries[start..end] {
                entry.z_index = z_index;
            }
            // acrender: the outer spans' groups come later (innermost first), and go first
            let span = entries[start + below].node_id;
            if fades(span) || entries[start..end].iter().any(blends) {
                entries[start]
                    .groups
                    .insert(0, (span, (end - start) as u32));
            }
        }
    }

    /// acrender: whether `id`'s containing-block chain passes through `container`
    fn contains_box(&self, container: NodeId, id: NodeId) -> bool {
        let mut current = self.nodes.get(id).and_then(|n| n.containing_block());
        while let Some(block) = current {
            if block == container {
                return true;
            }
            current = self.nodes.get(block).and_then(|n| n.containing_block());
        }
        false
    }
}
