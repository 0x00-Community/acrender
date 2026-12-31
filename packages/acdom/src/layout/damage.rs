use crate::traits::node_id::NodeId;

use crate::layout::display::{Display, DisplayInside, DisplayOutside};
use crate::net::ResourceHandler;
use crate::node::{InlineEdge, Node, NodeFlags};
use crate::tree::NodeTree;
use crate::{
    BaseDocument, net::ImageHandler, node::ImageResourceData, node::Status, util::ImageLayerKind,
};
use acss::ComputedStyle;
use acss::properties::Affects;
use acss::properties::keywords::Position;
use acss::values::image::ImageOf;
use acss::values::text::OverflowSide;
use thin_vec::ThinVec;

bitflags::bitflags! {
    /// acrender: what a style or DOM change requires of a box. The low bits are levels, each
    /// including the ones below (repaint < rebuild the stacking context < recalculate overflow <
    /// relayout); the bits above are blitz's box construction and reordering.
    #[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
    pub struct RestyleDamage: u16 {
        const REPAINT = 0b0001;
        const REBUILD_STACKING_CONTEXT = 0b0011;
        const RECALCULATE_OVERFLOW = 0b0111;
        const RELAYOUT = 0b1111;
    }
}

// Blitz-specific damage bits, in increasing order of severity above
// `RestyleDamage::RELAYOUT` (0b1111).

pub(crate) const ONLY_RELAYOUT: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0000_1000);

/// The node's `order` changed: its flex/grid container must re-collect its
/// `layout_children` (which sorts them). Consumed by the container in
/// `propagate_damage_flags`, which marks itself `CONSTRUCT_BOX` without
/// forwarding that further up. Deliberately not part of `ALL_DAMAGE`.
pub(crate) const REORDER_CHILDREN: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0001_0000);

/// acrender: a table, or a row, row group, column or cell, changed in what the table keeps of it
/// (`layout::table::TableContext`: sizes, borders, spacing): the table is constructed again.
/// Handed up to it in `propagate_damage_flags`, and no further. Not part of `ALL_DAMAGE`.
pub(crate) const REBUILD_TABLE: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0001_0000_0000);

pub(crate) const CONSTRUCT_BOX: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0010_0000);
pub(crate) const CONSTRUCT_FC: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_0100_0000);
pub(crate) const CONSTRUCT_DESCENDENT: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_1000_0000);

pub(crate) const ALL_DAMAGE: RestyleDamage =
    RestyleDamage::from_bits_retain(0b_0000_0000_1110_1111);

/// acrender: a node on the way down of [`BaseDocument::propagate_damage_flags`]
struct DamageFrame {
    node_id: NodeId,
    own_damage: RestyleDamage,
    /// Its children, taken out of it until it is left
    children: ThinVec<NodeId>,
    /// Those beside the child that came last, from the last one
    beside: Vec<NodeId>,
    /// How many of its children, then `::before`, `::after`, `::backdrop` and `::marker`, have been gone through
    visited: usize,
    /// The damage its children gave it so far
    from_children: RestyleDamage,
}

impl DamageFrame {
    /// The next of the node's children, `::before`, `::after`, `::backdrop` and `::marker` to go
    /// through, in that order
    fn next_child(&mut self, nodes: &NodeTree) -> Option<NodeId> {
        let node = &nodes[self.node_id];
        let count = self.children.len();
        if let Some(beside) = self.beside.pop() {
            return Some(beside);
        }
        while self.visited < count + 4 {
            let at = self.visited;
            self.visited += 1;
            let child = match at {
                at if at < count => {
                    let child = self.children[at];
                    // acrender: with the first letter of a text, and what goes with a scroll container
                    if nodes.has_boxes_beside() {
                        nodes.put_with_beside(self.node_id, child, &mut self.beside);
                        self.beside.reverse();
                        self.beside.pop()
                    } else {
                        Some(child)
                    }
                }
                at if at == count => node.before(),
                at if at == count + 1 => node.after(),
                at if at == count + 2 => node.backdrop(),
                _ => node.marker(),
            };
            if child.is_some() {
                return child;
            }
        }
        None
    }
}

impl BaseDocument {
    /// Union `RestyleDamage` up the tree and clear the layout caches of every
    /// node whose subtree needs relayout.
    ///
    /// Damage is stored on (styled) DOM nodes, so this pass walks the DOM tree
    /// (`children` + `::before`/`::after`): `display:contents` nodes and the
    /// inline descendants of inline roots carry damage but are not layout
    /// children. Owned anonymous boxes are refreshed through `anonymous_blocks`,
    /// without revisiting their DOM children. Damage inside an anonymous box
    /// also invalidates its cache by walking `layout_parent` upward, and gives
    /// it the overflow damage when there is some (acrender).
    pub(crate) fn propagate_damage_flags(&mut self, node_id: NodeId) -> RestyleDamage {
        // acrender: a node's damage is what its own and its children's make, so the walk is
        // post-order; it keeps its own stack of the nodes on the way down rather than recursing,
        // as a page can nest elements deeper than a thread's stack holds frames (10,000 nested
        // spans overflowed a test thread's 2 MiB)
        let mut path: Vec<DamageFrame> = Vec::new();
        let mut next = node_id;
        loop {
            let mut done = match self.enter_damage(next) {
                Ok(frame) => {
                    path.push(frame);
                    None
                }
                Err(damage) => Some(damage),
            };
            loop {
                let Some(frame) = path.last_mut() else {
                    return done.unwrap_or_default();
                };
                if let Some(damage) = done.take() {
                    frame.from_children |= damage;
                }
                if let Some(child) = frame.next_child(&self.nodes) {
                    next = child;
                    break;
                }
                let frame = path.pop().expect("the frame just looked at");
                done = Some(self.leave_damage(frame));
            }
        }
    }

    /// The first half of [`propagate_damage_flags`](Self::propagate_damage_flags) at `node_id`:
    /// its own damage, and its children to go through; or, when its subtree has no damage, what it
    /// gives its parent
    fn enter_damage(&mut self, node_id: NodeId) -> Result<DamageFrame, RestyleDamage> {
        let Some(own_damage) = self.nodes[node_id].damage() else {
            return Err(RestyleDamage::empty());
        };

        if !own_damage.is_empty() {
            self.repaint_inline_root(node_id);
        }

        // Skip subtrees which contain no damage. Anonymous nodes are never
        // skipped themselves because damage marking walks the DOM parent
        // chain, which bypasses anonymous boxes: a damaged node's flagged
        // ancestors may reach it only through an unflagged anonymous wrapper.
        {
            let node = &self.nodes[node_id];
            if own_damage.is_empty() && !node.has_damaged_descendants() && !node.is_anonymous() {
                return Err(RestyleDamage::empty());
            }
        }

        // The children are taken out while they are gone through and put back after
        let [mut beside, after] = self.nodes.beside_all_in(node_id);
        beside.extend(after);
        Ok(DamageFrame {
            node_id,
            beside,
            own_damage,
            children: std::mem::take(&mut self.nodes[node_id].children),
            visited: 0,
            from_children: RestyleDamage::empty(),
        })
    }

    /// The second half of [`propagate_damage_flags`](Self::propagate_damage_flags), once the
    /// children of `frame`'s node have given it their damage: stores the node's and gives what it
    /// passes on to its parent
    fn leave_damage(&mut self, frame: DamageFrame) -> RestyleDamage {
        let DamageFrame {
            node_id,
            own_damage,
            children,
            from_children: mut damage_from_children,
            ..
        } = frame;
        let mut damage = own_damage;

        // A child's `order` changed: this container re-collects (and so re-sorts)
        // its layout children. Only the direct parent consumes the flag, and the
        // resulting `CONSTRUCT_BOX` is not forwarded further up: the container's
        // own box is unchanged, so ancestors need only `RELAYOUT` (always set
        // alongside `REORDER_CHILDREN`) plus `CONSTRUCT_DESCENDENT` so that a
        // traversal gated on it still reaches this container.
        let reorder = damage_from_children.contains(REORDER_CHILDREN)
            && self.nodes[node_id]
                .display_constructed_as()
                .inside()
                .holds_items();
        damage_from_children.remove(REORDER_CHILDREN);
        // acrender: what a table keeps of its parts changed: those hand it to their table, or to the
        // box that holds an anonymous one
        let part_changed = damage_from_children.contains(REBUILD_TABLE);
        let itself_changed = own_damage.contains(REBUILD_TABLE);
        damage_from_children.remove(REBUILD_TABLE);
        damage.remove(REBUILD_TABLE);
        damage |= damage_from_children;
        let mut table_part = false;
        let mut rebuild_table = false;
        if part_changed || itself_changed {
            let display = self.nodes[node_id].display_style().unwrap_or_default();
            match display.inside() {
                DisplayInside::Table => rebuild_table = true,
                DisplayInside::TableCell => {
                    table_part = itself_changed;
                    if part_changed {
                        damage.insert(CONSTRUCT_BOX);
                    }
                }
                inside if inside.is_table_part() || inside == DisplayInside::Contents => {
                    table_part = true;
                }
                _ if part_changed => damage.insert(CONSTRUCT_BOX),
                _ => {}
            }
        }

        // acrender: a select's rows are built from its options (layout::select): a change below it
        // (an option's text, label or state) rebuilds its box
        if !damage_from_children.is_empty()
            && self.nodes[node_id]
                .data
                .is_element_with_tag_name(&markup5ever::local_name!("select"))
        {
            damage.insert(CONSTRUCT_BOX);
        }

        // Put children back
        self.nodes[node_id].children = children;

        if damage.contains(CONSTRUCT_BOX) {
            damage.insert(RestyleDamage::RELAYOUT);
        }

        // Compute damage to propagate to parent
        let mut damage_for_parent = damage; // & RestyleDamage::RELAYOUT;

        // acrender: a change inside an inline `<svg>` (an animated face sets `d` every frame) rebuilds
        // just the `<svg>` (below). Its box and size come from the `<svg>` element alone, so its
        // ancestors only repaint; upstream passed the descendants' damage on, reconstructing and
        // relaying out every ancestor up to the root.
        #[cfg(feature = "svg")]
        let is_svg = self.is_outer_svg(node_id);
        #[cfg(feature = "svg")]
        if is_svg {
            damage_for_parent = own_damage | (damage_from_children & RestyleDamage::REPAINT);
            let boxes = self.nodes[node_id]
                .layout_children
                .borrow()
                .as_ref()
                .is_some_and(|c| !c.is_empty());
            if own_damage.contains(CONSTRUCT_BOX) || (boxes && !damage.is_empty()) {
                damage_for_parent.insert(RestyleDamage::RELAYOUT);
            }
            // The `<svg>` is rebuilt (below): resolve_layout_children has to get down to it
            if !damage.is_empty() {
                damage_for_parent.insert(CONSTRUCT_DESCENDENT);
            }
        }

        if reorder || rebuild_table {
            damage.insert(CONSTRUCT_BOX);
            damage_for_parent.insert(CONSTRUCT_DESCENDENT);
        }
        if table_part {
            damage_for_parent.insert(REBUILD_TABLE);
        }

        // An inline `<svg>` is rendered from a snapshot of its subtree (with
        // `currentColor` resolved) taken during box construction, so it must be
        // rebuilt whenever the style of the `<svg>` or any descendant changes.
        #[cfg(feature = "svg")]
        if !damage.is_empty() && is_svg {
            damage.insert(CONSTRUCT_BOX);
        }

        // Reconstruction replaces the anonymous boxes with freshly styled ones.
        if !own_damage.is_empty() && !damage.intersects(CONSTRUCT_BOX | CONSTRUCT_FC) {
            let anonymous_damage = self.anonymous_block_damage(node_id);
            damage |= anonymous_damage;
            damage_for_parent |= anonymous_damage;
        }

        let node = &mut self.nodes[node_id];

        // If the node or any of it's children have been mutated or their layout styles
        // have changed, then we should clear it's layout cache.
        let mut invalidate_anonymous_ancestors = false;
        if damage.intersects(ONLY_RELAYOUT | CONSTRUCT_BOX) {
            node.invalidate_layout_cache();
            invalidate_anonymous_ancestors = true;
            damage.remove(ONLY_RELAYOUT);
        }

        // Store damage for current node
        node.set_damage(damage);

        // Anonymous boxes between this node and its nearest element ancestor
        // are not visited by the DOM walk, so invalidate them here by walking
        // `layout_parent`. Stop at the first non-anonymous node: elements are
        // DOM ancestors and clear themselves when RELAYOUT reaches them.
        //
        // The chain is always usable: anonymous blocks are only freed by the
        // reconstruct branch of `resolve_layout_children` (which immediately
        // re-collects and resets `layout_parent` for every child it visits,
        // recursing through the fresh anonymous blocks which are born with
        // `ALL_DAMAGE`) and by node removal (the subtree leaves the document).
        // So when this pass runs, a node's `layout_parent` chain is either
        // current or owned by a container which reconstructs this frame. A
        // stale key for a freed block yields `None` (slab keys are versioned).
        //
        // acrender: construction owed at or below this node (an inline `<svg>` rebuilt for a change
        // inside it, a reordered container) reaches its DOM ancestors as `CONSTRUCT_DESCENDENT`, but
        // `resolve_layout_children` descends through layout children: the anonymous boxes on the way
        // get it too, else the descent stops at them and the box is never rebuilt
        let construct = damage.intersects(CONSTRUCT_BOX | CONSTRUCT_FC | CONSTRUCT_DESCENDENT);
        // acrender: overflow is worked out down the layout tree (`resolve_transforms`), which goes
        // into a box with no new layout only when it has overflow damage: the anonymous boxes on
        // the way (an anonymous block holding the lines a span's shadow is on) get it too, else
        // the descent stops at them with the ink they had
        let overflow = damage.contains(RestyleDamage::RECALCULATE_OVERFLOW);
        if invalidate_anonymous_ancestors || construct || overflow {
            // (an element that blocks split is in the lines of more than one of them)
            let roots: Vec<NodeId> = self.nodes.splits.roots(node_id).collect();
            for root in roots {
                if let Some(root) = self.nodes.get_mut(root) {
                    if invalidate_anonymous_ancestors {
                        root.invalidate_layout_cache();
                    }
                    if let Some(damage) = root.damage() {
                        let given = [
                            (construct, CONSTRUCT_DESCENDENT),
                            (overflow, RestyleDamage::RECALCULATE_OVERFLOW),
                        ];
                        let given = given.into_iter().filter(|(given, _)| *given);
                        root.set_damage(given.fold(damage, |all, (_, one)| all | one));
                    }
                }
            }
            let mut current = self.nodes[node_id].layout_parent.get();
            while let Some(ancestor) = current.and_then(|id| self.nodes.get_mut(id)) {
                if !ancestor.is_anonymous() {
                    break;
                }
                if invalidate_anonymous_ancestors {
                    ancestor.invalidate_layout_cache();
                }
                if construct && let Some(damage) = ancestor.damage() {
                    ancestor.set_damage(damage | CONSTRUCT_DESCENDENT);
                }
                if overflow && let Some(damage) = ancestor.damage() {
                    ancestor.set_damage(damage | RestyleDamage::RECALCULATE_OVERFLOW);
                }
                current = ancestor.layout_parent.get();
            }
        }

        // let _is_fc_root = node
        //     .primary_styles()
        //     .map(|s| is_fc_root(&s))
        //     .unwrap_or(false);

        // if damage.contains(CONSTRUCT_BOX) {
        //     // damage_for_parent.insert(CONSTRUCT_FC | CONSTRUCT_DESCENDENT);
        //     damage_for_parent.insert(CONSTRUCT_BOX);
        // }

        // if damage.contains(CONSTRUCT_FC) {
        //     damage_for_parent.insert(CONSTRUCT_DESCENDENT);
        //     // if !is_fc_root {
        //     damage_for_parent.insert(CONSTRUCT_FC);
        //     // }
        // }

        // Propagate damage to parent
        damage_for_parent
    }

    /// acrender: an inline element (not an inline box) is painted as part of its inline root's text:
    /// the painter never visits it, so the paint cache only sees the root. A change in its style
    /// (a color with no relayout) bumps the root's `paint_epoch`.
    fn repaint_inline_root(&mut self, node_id: NodeId) {
        let inline_content = |node: &Node| {
            node.element_data()
                .is_some_and(|e| !crate::layout::replaced::is_inline_box_element(e))
                && node.display_style().is_some_and(|d| {
                    d.outside() == DisplayOutside::Inline && d.inside() == DisplayInside::Flow
                })
        };
        if !inline_content(&self.nodes[node_id]) {
            return;
        }
        let roots: Vec<NodeId> = self.nodes.splits.roots(node_id).collect();
        for root in roots {
            let root = self.nodes.get_mut(root);
            if let Some(element) = root.and_then(Node::element_data_mut) {
                element.repaint();
            }
        }
        let mut current = self.nodes[node_id].layout_parent.get();
        while let Some(id) = current {
            let Some(node) = self.nodes.get_mut(id) else {
                return;
            };
            if node.flags.is_inline_root() {
                if let Some(element) = node.element_data_mut() {
                    element.repaint();
                }
                return;
            }
            if !inline_content(node) {
                return;
            }
            current = node.layout_parent.get();
        }
    }

    /// acrender: the damage acss's restyle left on `node_id`'s anonymous boxes (their styles were
    /// refreshed with the owner's, see acss_sync/styles.rs), handled as the owner's own: their
    /// layout caches are invalidated, the relayout bit consumed, and the union returned.
    fn anonymous_block_damage(&mut self, node_id: NodeId) -> RestyleDamage {
        let anonymous_blocks = std::mem::take(&mut self.nodes[node_id].anonymous_blocks);
        let mut damage_for_parent = RestyleDamage::empty();
        for &anonymous_id in &anonymous_blocks {
            let Some(node) = self.nodes.get_mut(anonymous_id) else {
                continue;
            };
            let Some(mut damage) = node.damage() else {
                continue;
            };
            // acrender: what an anonymous table is built from (its inherited spacing) changed; its
            // anonymous parts have nothing of their own that a table keeps
            if damage.contains(REBUILD_TABLE) {
                damage.remove(REBUILD_TABLE);
                if (node.display_style()).is_some_and(|d| d.inside() == DisplayInside::Table) {
                    damage.insert(CONSTRUCT_BOX);
                }
            }
            if !damage.intersects(CONSTRUCT_BOX | CONSTRUCT_FC) && !damage.is_empty() {
                damage |= self.anonymous_block_damage(anonymous_id);
            }
            // Reconstruction also requires relayout; propagate all damage to the owner.
            if damage.contains(CONSTRUCT_BOX) {
                damage.insert(RestyleDamage::RELAYOUT);
            }
            damage_for_parent |= damage;

            // Invalidate cached layout and consume only the relayout bit.
            let node = &mut self.nodes[anonymous_id];
            if damage.intersects(ONLY_RELAYOUT | CONSTRUCT_BOX) {
                node.invalidate_layout_cache();
                damage.remove(ONLY_RELAYOUT);
            }

            // Store remaining damage and mark the ancestor path when needed.
            node.set_damage(damage);
            if !damage.is_empty() {
                node.mark_damaged();
            }
        }
        self.nodes[node_id].anonymous_blocks = anonymous_blocks;
        damage_for_parent
    }

    /// Mark every node in the document with `ALL_DAMAGE` (non-incremental
    /// mode). Iterates the node slotmap directly rather than walking the tree,
    /// which is cheaper and also reaches pseudo-elements and anonymous boxes
    /// without special-casing them. Detached nodes get marked too, which is
    /// harmless: they are reconstructed on re-attachment anyway.
    pub(crate) fn mark_all_damaged(&mut self) {
        for (_, node) in self.nodes.iter_mut() {
            node.insert_damage(ALL_DAMAGE);
        }
    }

    /// Clear damage and the `damaged_descendants`/`dirty_descendants` flags
    /// on all nodes which may carry them, using the `damaged_descendants`
    /// flags to skip clean subtrees (mirroring `propagate_damage_flags`).
    ///
    /// Every node is visited exactly once: DOM nodes through their parent's
    /// `children`, pseudo-elements and what `content` puts in them through their owner's
    /// `before`/`after`,
    /// anonymous boxes through their owner's `anonymous_blocks`. An anonymous
    /// box's `children` are DOM nodes already reached through its owner, so
    /// they are not recursed into.
    ///
    /// acrender: the nodes to visit are kept on a stack of their own rather than recursed into,
    /// as a page can nest elements deeper than a thread's stack holds frames; a node's flags are
    /// its own, so the order the nodes are cleared in does not matter
    pub(crate) fn clear_damage_and_dirty_flags(&mut self, node_id: NodeId) {
        let mut pending = vec![node_id];
        while let Some(node_id) = pending.pop() {
            // Anonymous boxes can be freed during construction while still
            // listed in their owner's `anonymous_blocks`.
            let Some(node) = self.nodes.get_mut(node_id) else {
                continue;
            };
            let is_anonymous = node.is_anonymous();
            let has_damage = node.damage().is_some_and(|d| !d.is_empty());
            if !has_damage && !node.has_damaged_descendants() && !is_anonymous {
                continue;
            }
            // acrender: nothing under `display: none` was constructed, so its construction damage
            // is still owed: cleared here, a subtree shown again with unchanged styles (a window
            // opened after starting `hidden`) never built its inline SVGs and text inputs
            if node.display_style().is_some_and(|d| d == Display::NONE) {
                node.clear_damage_mut();
                node.unset_damaged_descendants();
                continue;
            }
            pending.extend(node.anonymous_blocks.iter().copied());
            // acrender: what is in a part of a scroll container is there alone
            if !is_anonymous || node.tree().scroll_part(node_id).is_some() {
                pending.extend(node.box_children());
            }
            let pseudo_boxes = [node.before(), node.after()];
            pending.extend(node.backdrop());
            pending.extend(node.marker());
            node.clear_damage_mut();
            node.unset_damaged_descendants();
            // acrender: the pictures `content` puts in are nobody else's children; one still marked
            // as damaged would tell no ancestor when it is loaded
            for pseudo_box in pseudo_boxes.into_iter().flatten() {
                pending.push(pseudo_box);
                if let Some(node) = self.nodes.get(pseudo_box) {
                    pending.extend(node.children.iter().copied());
                }
            }
        }
    }
}

// fn is_fc_root(style: &ComputedValues) -> bool {
//     let display = style.clone_display();
//     let display_inside = display.inside();

//     match display_inside {
//         DisplayInside::Flow => {
//             // Depends on parent context
//             false
//         }

//         DisplayInside::None => true,
//         DisplayInside::FlowRoot => true,
//         DisplayInside::Flex => true,
//         DisplayInside::Grid => true,
//         DisplayInside::Table => true,
//         DisplayInside::TableCell => true,

//         DisplayInside::Contents => false,
//         DisplayInside::TableRowGroup => false,
//         DisplayInside::TableColumn => false,
//         DisplayInside::TableColumnGroup => false,
//         DisplayInside::TableHeaderGroup => false,
//         DisplayInside::TableFooterGroup => false,
//         DisplayInside::TableRow => false,
//     }
// }

/// acrender: the damage a box's style change requires: none when the style is the same `Arc`,
/// everything for a box that gained or lost its style, else what the change touches. acss's
/// `impact` (from its property table) says which level; a layout change that alters the box tree
/// (display, float, position, contain, visibility, appearance, any font property, the block
/// formatting context of a block, a list item's marker, a pseudo-element's content) or the text
/// shaping (direction, bidi, white space, transforms, breaking, spacing, rendering) rebuilds, and
/// a changed `order` of an in-flow box reorders its container's children.
pub(crate) fn style_damage(
    old: Option<&ComputedStyle>,
    new: Option<&ComputedStyle>,
    impact: Affects,
    pseudo: bool,
) -> RestyleDamage {
    let (Some(old), Some(new)) = (old, new) else {
        return ALL_DAMAGE;
    };
    if old.effective_zoom() != new.effective_zoom() {
        return ALL_DAMAGE;
    }
    let (o, n) = (&old.groups, &new.groups);
    let box_tree_needs_rebuild = || {
        if o.display() != n.display()
            || old.original_display != new.original_display
            || o.float() != n.float()
            || o.position() != n.position()
            || o.contain() != n.contain()
            || o.content_visibility() != n.content_visibility()
            || o.visibility() != n.visibility()
            // acrender: `appearance: none` makes a widget an ordinary box
            || o.appearance() != n.appearance()
        {
            return true;
        }
        if !(std::sync::Arc::ptr_eq(&o.font, &n.font) || o.font == n.font) {
            return true;
        }
        let new_display = Display::from_acss(*n.display());
        // acrender: an inline element that is a layer is told so where the lines are collected,
        // and the edges it has are put there
        if new_display.outside() == DisplayOutside::Inline
            && (crate::node::layers_inline(o) != crate::node::layers_inline(n)
                || InlineEdge::needed(old) != InlineEdge::needed(new)
                || InlineEdge::sides(old) != InlineEdge::sides(new)
                // (a box in a line is given to Parley with how it is aligned)
                || o.alignment_baseline() != n.alignment_baseline()
                || o.baseline_shift() != n.baseline_shift())
        {
            return true;
        }
        if new_display.outside() == DisplayOutside::Block
            && new_display.inside() == DisplayInside::Flow
        {
            let scrollable = |g: &acss::properties::Groups| {
                !matches!(
                    g.overflow_x(),
                    acss::properties::keywords::Overflow::Visible
                        | acss::properties::keywords::Overflow::Clip
                )
            };
            if scrollable(o) != scrollable(n)
                || o.column_count() != n.column_count()
                || o.column_width() != n.column_width()
                || o.column_span() != n.column_span()
                || o.align_content() != n.align_content()
            {
                return true;
            }
        }
        if Display::from_acss(*o.display()).is_list_item()
            && (o.list_style_position() != n.list_style_position()
                || o.list_style_image() != n.list_style_image()
                || (matches!(n.list_style_image(), ImageOf::None)
                    && o.list_style_type() != n.list_style_type()))
        {
            return true;
        }
        pseudo && o.content() != n.content()
    };
    let text_shaping_needs_recollect = || {
        o.direction() != n.direction()
            || o.unicode_bidi() != n.unicode_bidi()
            // (the marks at the ends of cut lines are shaped with the text)
            || o.text_overflow() != n.text_overflow()
            || (!(n.text_overflow().0.iter()).all(|side| matches!(side, OverflowSide::Clip))
                && (o.overflow_x() != n.overflow_x() || o.overflow_y() != n.overflow_y()))
            || (!std::sync::Arc::ptr_eq(&o.inherited_text, &n.inherited_text)
                && (o.white_space_collapse() != n.white_space_collapse()
                    || o.text_wrap_mode() != n.text_wrap_mode()
                    || o.text_wrap_style() != n.text_wrap_style()
                    || o.text_transform() != n.text_transform()
                    || o._webkit_text_security() != n._webkit_text_security()
                    || o.word_break() != n.word_break()
                    || o.line_break() != n.line_break()
                    || o.overflow_wrap() != n.overflow_wrap()
                    || o.letter_spacing() != n.letter_spacing()
                    || o.word_spacing() != n.word_spacing()
                    || o.text_spacing_trim() != n.text_spacing_trim()
                    || o.text_autospace() != n.text_autospace()
                    || o.hyphens() != n.hyphens()
                    || o.hyphenate_character() != n.hyphenate_character()
                    || o.hyphenate_limit_chars() != n.hyphenate_limit_chars()
                    || o.text_emphasis_style() != n.text_emphasis_style()
                    || o.text_emphasis_position() != n.text_emphasis_position()
                    || o.text_rendering() != n.text_rendering()
                    || o.block_ellipsis() != n.block_ellipsis()))
    };
    // acrender: whether the box is a stacking context decides where it paints (as a layer or in its
    // parent's order), whichever property flips that (`mask-image` is only a repaint in acss's table)
    let stacking = if crate::node::style_forms_stacking_context(old, true)
        != crate::node::style_forms_stacking_context(new, true)
        || super::space::sharing_changed(o, n)
    {
        RestyleDamage::REBUILD_STACKING_CONTEXT
    } else {
        RestyleDamage::empty()
    };
    stacking
        | match impact {
            Affects::Nothing => RestyleDamage::empty(),
            Affects::Rebuild => ALL_DAMAGE,
            _ if box_tree_needs_rebuild() || text_shaping_needs_recollect() => ALL_DAMAGE,
            Affects::Layout
                if (o.order() != n.order()
                    || o._webkit_box_ordinal_group() != n._webkit_box_ordinal_group())
                    && !matches!(n.position(), Position::Absolute | Position::Fixed) =>
            {
                RestyleDamage::RELAYOUT | REORDER_CHILDREN
            }
            Affects::Layout if Display::from_acss(*n.display()).inside().is_in_a_table() => {
                RestyleDamage::RELAYOUT | REBUILD_TABLE
            }
            Affects::Layout => RestyleDamage::RELAYOUT,
            Affects::Overflow => RestyleDamage::RECALCULATE_OVERFLOW,
            // acss counts the individual transforms as stacking; their matrix is resolved with the
            // overflow (`resolve_transforms`), so a change to it needs that level
            Affects::Stacking if transform_changed(o, n) => RestyleDamage::RECALCULATE_OVERFLOW,
            Affects::Stacking => RestyleDamage::REBUILD_STACKING_CONTEXT,
            Affects::Repaint => RestyleDamage::REPAINT,
        }
        // acrender: an outline and an underline's offset and thickness are ink overflow
        // (`layout::ink`), which is worked out with the overflow, whatever else changed with them;
        // so is what puts boxes in space (`layout::space`)
        | match impact != Affects::Nothing
            && (ink_changed(o, n) || super::space::space_changed(o, n))
        {
            true => RestyleDamage::RECALCULATE_OVERFLOW,
            false => RestyleDamage::empty(),
        }
}

/// acrender: whether what `layout::ink` reads that acss counts as a repaint changed
fn ink_changed(o: &acss::properties::Groups, n: &acss::properties::Groups) -> bool {
    use super::ink;
    o.outline_style() != n.outline_style()
        || o.outline_width() != n.outline_width()
        || o.outline_offset() != n.outline_offset()
        || o.text_underline_offset() != n.text_underline_offset()
        || o._webkit_text_stroke_width() != n._webkit_text_stroke_width()
        || o.text_decoration_inset() != n.text_decoration_inset()
        || o.text_decoration_thickness() != n.text_decoration_thickness()
        || (o.filter() != n.filter()
            && (ink::refers_to_filter(o)
                || ink::refers_to_filter(n)
                || ink::filter_outsets(o, 1.0) != ink::filter_outsets(n, 1.0)))
}

/// acrender: whether what `resolve_2d_transform` reads changed
fn transform_changed(o: &acss::properties::Groups, n: &acss::properties::Groups) -> bool {
    o.transform() != n.transform()
        || o.translate() != n.translate()
        || o.rotate() != n.rotate()
        || o.scale() != n.scale()
        || o.transform_origin() != n.transform_origin()
        || o.transform_box() != n.transform_box()
        || super::offset::offset_changed(o, n)
}

/// Stable-sort a flex/grid container's freshly constructed `layout_children`
/// (in document order) by `order`. Skips the sort when every child has the
/// default `order` (0).
pub(crate) fn sort_layout_children_by_order(
    nodes: &NodeTree,
    container: NodeId,
    layout_children: &mut ThinVec<NodeId>,
) {
    let style = nodes[container].style();
    let is_legacy = style.is_some_and(|style| acss_taffy::convert::is_legacy_box(style));
    let order = |id: &NodeId| nodes[*id].order(is_legacy);
    if layout_children.iter().all(|id| order(id) == 0) {
        return;
    }
    layout_children.sort_by_cached_key(order);
}

impl BaseDocument {
    pub(crate) fn invalidate_inline_contexts(&mut self) {
        let mut anon_nodes = Vec::new();

        for (_, node) in self.nodes.iter_mut() {
            if !(node.flags.contains(NodeFlags::IS_IN_DOCUMENT)) {
                continue;
            }

            let Some(element) = node.data.downcast_element_mut() else {
                continue;
            };

            let has_text = element.inline_layout_data.is_some()
                || element.list_item_data.is_some()
                || element.select_data().is_some()
                // (the font says how a formula is laid out)
                || element.name.ns == crate::ns!(mathml);
            if has_text {
                if node.is_anonymous() {
                    anon_nodes.push(node.id);
                } else {
                    node.insert_damage(ALL_DAMAGE);
                }
            } else if element.is_inline_svg() {
                // acrender: its text is laid out when it is built
                element.repaint();
                node.insert_damage(CONSTRUCT_BOX);
            } else if element.text_input_data().is_some() {
                // acrender: built again (it keeps its text and selection), as a face declared since
                // is asked for there and the widths that size the field are measured there
                node.insert_damage(ALL_DAMAGE);
            }
        }

        for node_id in anon_nodes {
            // acrender: the anonymous box's own inline layout (a ::before / ::after with text, such as an icon font's
            // glyph) was shaped with the fonts there were then; damaging only its parent kept that shaping (tofu
            // after a web font arrived)
            self.nodes[node_id].insert_damage(ALL_DAMAGE);
            if let Some(parent_id) = *(self.nodes[node_id].layout_parent.get_mut()) {
                self.nodes[parent_id].insert_damage(ALL_DAMAGE);
            }
        }
    }

    /// Flush the image layers of nodes whose style changed during the last
    /// style traversal (or whose pseudo-element boxes were (re)constructed).
    pub(crate) fn flush_pending_style_images(&mut self) {
        let mut pending = std::mem::take(&mut self.pending_style_image_nodes);
        pending.sort_unstable();
        pending.dedup();
        for node_id in pending {
            // Anonymous boxes (including pseudo-elements) can be removed from
            // the slab between queueing and flushing; skip stale IDs.
            if !self.nodes.contains_key(node_id) {
                continue;
            }
            self.flush_image_layers_from_style(node_id, ImageLayerKind::Background);
            self.flush_image_layers_from_style(node_id, ImageLayerKind::Mask);
            self.flush_image_layers_from_style(node_id, ImageLayerKind::Border);
            self.flush_image_layers_from_style(node_id, ImageLayerKind::FirstLine);
            self.flush_image_layers_from_style(node_id, ImageLayerKind::Shape);
            #[cfg(feature = "svg")]
            self.use_svg_effects(node_id);
        }
    }

    /// The image of `url`, which `user` shows: one that is here, or one to come, for which it waits
    pub(crate) fn css_image(
        &mut self,
        url: url::Url,
        user: (NodeId, crate::util::ImageType),
    ) -> ImageResourceData {
        // (a page can measure the shape an image gives)
        let cors = match user.1 {
            crate::util::ImageType::Shape(_) => "anonymous",
            _ => "",
        };
        let url = std::sync::Arc::new(url);
        let key = crate::node::ImageKey::new(url.as_str(), cors);
        if let Some(cached_image) = self.image_cache.get(&key) {
            #[cfg(feature = "tracing")]
            tracing::info!("Loading image {url} from cache");
            return ImageResourceData {
                url: url.clone(),
                status: Status::Ok,
                image: cached_image.clone(),
            };
        }
        if let Some(waiting_list) = self.pending_images.get_mut(&key) {
            // Image is already being fetched, queue this node
            #[cfg(feature = "tracing")]
            tracing::info!("Image {url} already pending, queueing node {}", user.0);
            waiting_list.push(user);
            return ImageResourceData::new(url);
        }
        // Start fetch and track as pending
        #[cfg(feature = "tracing")]
        tracing::info!("Fetching image {url}");
        self.pending_images.insert(key, vec![user]);
        self.net_provider.fetch(
            self.id(),
            crate::net::stamped_request((*url).clone(), self.abort_signal.as_ref()),
            ResourceHandler::boxed(
                self.tx.clone(),
                None, // Don't pass node_id, we'll handle via pending_images
                self.shell_provider.clone(),
                (ImageHandler::new(&url, cors).of_styles()).parsing_into(self.svg_images()), // acrender
            ),
        );
        ImageResourceData::new(url)
    }

    /// Flush a CSS image layer list (`background-image` or `mask-image`) from style
    /// to dedicated storage on the node, fetching any images which are not yet loaded.
    fn flush_image_layers_from_style(&mut self, node_id: NodeId, kind: ImageLayerKind) {
        let viewport = self.viewport.clone();
        let first_line = match kind {
            ImageLayerKind::FirstLine => self.nodes.first_line_style(node_id).cloned(),
            _ => None,
        };
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        // acrender: the layer list from acss's style (an owned `Arc`, so `node.data` can be
        // borrowed mutably below). One that isn't displayed asks for nothing until it is
        let Some(style) = (node.style())
            .filter(|style| !style.is_display_none())
            .cloned()
        else {
            return;
        };
        // acrender: what is inside an <svg> paints no pictures but as its mask, where a URL with a
        // fragment is to a <mask>
        #[cfg(feature = "svg")]
        let (no_images, is_svg_mask) = {
            let is_mask = node.is_svg_content() && matches!(kind, ImageLayerKind::Mask);
            let images = &style.groups.mask_image().0;
            let no_mask = images.iter().all(|image| matches!(image, ImageOf::None));
            let draws_others = !node.is_svg_content() || node.is_svg_foreign_object();
            (!draws_others && (!is_mask || no_mask), is_mask)
        };
        #[cfg(not(feature = "svg"))]
        let no_images = false;
        let Some(elem) = node.data.downcast_element_mut() else {
            return;
        };

        let style_images = match kind {
            ImageLayerKind::Background => &style.groups.background_image().0[..],
            ImageLayerKind::Mask => &style.groups.mask_image().0[..],
            ImageLayerKind::Border => match style.groups.border_image_source() {
                ImageOf::None | ImageOf::Gradient(_) | ImageOf::Solid(_) => &[],
                image => std::slice::from_ref(image),
            },
            ImageLayerKind::Shape => match crate::layout::shape_image(&style.groups) {
                Some(image) => std::slice::from_ref(image),
                None => &[],
            },
            ImageLayerKind::FirstLine => (first_line.as_ref())
                .map(|style| &style.groups.background_image().0[..])
                .unwrap_or_default(),
        };
        // one for each layer, and then those in the cross-fades
        let urls = (style_images.iter()).filter(|_| !no_images).map(|image| {
            match crate::preload::used_image(&viewport, image).0 {
                ImageOf::Url(url) | ImageOf::Src(url) => Some(url),
                _ => None,
            }
        });
        let faded = (style_images.iter())
            .filter(|_| !no_images)
            .flat_map(|image| crate::preload::faded_parts(&viewport, image));
        let urls: Vec<_> = urls.chain(faded.map(Some)).collect();
        let elem_images = elem.image_layers_mut(kind);
        elem_images.resize(urls.len(), None);
        // the layers that show another image now, and which
        let mut others = Vec::new();
        for (idx, url) in urls.into_iter().enumerate() {
            let url = match url {
                #[cfg(feature = "svg")]
                Some(url) if is_svg_mask && crate::svg::refers(&url.href) => None,
                Some(url) => url::Url::parse(&url.href).ok(),
                None => None,
            };
            let before = elem_images[idx].as_ref().map(|data| &*data.url);
            if url.is_none() || url.as_ref() != before {
                others.push((idx, url));
            }
        }
        elem.paint_epoch += 1; // acrender: see ElementData::repaint
        for (idx, url) in others {
            let image = url.map(|url| self.css_image(url, (node_id, kind.image_type(idx))));
            let elem = self.nodes[node_id].element_data_mut();
            if let Some(layer) = elem.and_then(|e| e.image_layers_mut(kind).get_mut(idx)) {
                *layer = image;
            }
        }
        self.note_moving_images(node_id); // acrender
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|el| el.attr(markup5ever::local_name!("id")) == Some(name))
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let style = "<style>body { margin: 0; font: 16px/20px monospace }</style>";
        let mut doc = test_html::load(&format!("{style}{html}"), config);
        doc.resolve(0.0);
        doc
    }

    /// The files a page asks for, which never come
    #[derive(Default)]
    struct Asked(std::sync::Mutex<Vec<String>>);

    impl crate::traits::net::NetProvider for Asked {
        fn fetch(
            &self,
            _: usize,
            request: crate::traits::net::Request,
            _: Box<dyn crate::traits::net::NetHandler>,
        ) {
            let name = request.url.path().trim_start_matches('/').to_owned();
            self.0.lock().unwrap().push(name);
        }
    }

    impl Asked {
        fn load(html: &str) -> (BaseDocument, std::sync::Arc<Self>) {
            let asked = std::sync::Arc::new(Self::default());
            let config = DocumentConfig {
                viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
                font_ctx: Some(test_html::go_mono_font_ctx()),
                base_url: Some("https://a.test/".to_owned()),
                net_provider: Some(asked.clone()),
                ..DocumentConfig::default()
            };
            let mut doc = test_html::load(html, config);
            doc.resolve(0.0);
            (doc, asked)
        }

        fn names(&self) -> Vec<String> {
            let mut names = std::mem::take(&mut *self.0.lock().unwrap());
            names.sort_unstable();
            names
        }
    }

    /// An element that isn't displayed asks for its pictures once it is
    #[test]
    fn what_is_not_displayed_asks_for_no_pictures() {
        let html = "<div id=a style='display: none; background: url(a.png); mask-image: url(m.png)'>
             <p style='background: url(p.png)'></p></div><div style='background: url(b.png)'></div>";
        let (mut doc, asked) = Asked::load(html);
        assert_eq!(asked.names(), ["b.png"]);
        let a = by_id(&doc, "a");
        for (display, names) in [
            ("block", &["a.png", "m.png", "p.png"][..]),
            ("none", &[]),
            ("flex", &[]),
        ] {
            doc.mutate().set_style_property(a, "display", display);
            doc.resolve(0.0);
            assert_eq!(asked.names(), names, "{display}");
        }
    }

    /// The pictures a page's styles are waiting for are also those of markers and generated content,
    /// not those of its own images
    #[test]
    fn pictures_of_markers_and_generated_content_are_the_styles() {
        let of = |css: &str| {
            Asked::load(&format!(
                "<style>{css}</style><ul><li><img src=i.png>x</ul>"
            ))
        };
        for (css, is_loading) in [
            ("", false),
            ("li { list-style-image: url(l.png) }", true),
            ("li::before { content: url(l.png) }", true),
            ("li::marker { content: url(l.png) }", true),
            ("li { background: url(l.png) }", true),
        ] {
            assert_eq!(of(css).0.is_loading_style_images(), is_loading, "{css}");
        }
    }

    /// What a changed style leaves is what the style makes of a new page
    #[test]
    fn a_changed_style_is_laid_out_as_a_new_one() {
        let boxes = |doc: &BaseDocument| {
            ["a", "b"].map(|name| {
                let rect = doc.get_client_bounding_rect(by_id(doc, name)).unwrap();
                (rect.x, rect.y, rect.width, rect.height)
            })
        };
        for (html, style) in [
            ("<i id=a@>ab</i><i id=b>c</i>", "zoom: 2"),
            ("<div id=a@>a<i id=b></i>b</div>", "zoom: 2"),
            ("<input id=a@ type=checkbox><i id=b>c</i>", "zoom: 2"),
            (
                "<input id=a@ type=checkbox><img id=b width=20 height=20>",
                "vertical-align: super",
            ),
            (
                "<canvas id=a@ width=40 height=25></canvas><p id=b></p>",
                "vertical-align: 5px",
            ),
            ("<i id=a@></i><i id=b>c</i>", "vertical-align: middle"),
        ] {
            let mut doc = load(&html.replace('@', ""));
            let a = by_id(&doc, "a");
            let name = crate::QualName::new(None, crate::ns!(), "style".into());
            doc.mutate().set_attribute(a, name, style);
            doc.resolve(0.0);
            let new = load(&html.replace('@', &format!(" style='{style}'")));
            assert_eq!(boxes(&doc), boxes(&new), "{html} {style}");
        }
    }

    /// A `<br>`, a `<wbr>` and an input that is a button have no `::before` and no `::after`, as in
    /// Chrome 159. (A block in a `<br>` was taken for one that splits it, over and over)
    #[test]
    fn a_line_break_has_no_generated_boxes() {
        for tag in ["br", "wbr", "input type=button value=k"] {
            for display in ["block", "inline", "inline-block"] {
                let size = |class: &str| {
                    let doc = load(&format!(
                        "<style>.c::before, .c::after {{ content: 'abc'; display: {display} }}</style>\
                         <div id=a>x<b><rt><{tag} id=b class={class}></rt>y</b></div>"
                    ));
                    let size = doc.nodes[by_id(&doc, "a")].final_layout().size;
                    (size.width, size.height)
                };
                assert_eq!(size("c"), size("n"), "{tag} {display}");
            }
        }
    }

    /// A block generated in an inline element splits it in the anonymous cell of a row too: 'a', the
    /// block and 'b' are on lines of their own, as in Chrome 159
    #[test]
    fn a_generated_block_splits_an_inline_element_in_an_anonymous_cell() {
        let html = "<style>.c::after { content: 'q'; display: block }</style>\
                    <div id=row style='display: table-row'><i class=c>a</i>b</div>";
        let doc = load(html);
        assert_eq!(
            doc.nodes[by_id(&doc, "row")].final_layout().size.height,
            60.0
        );
    }

    /// The block beside the row had put it in an anonymous table; in a line it is a box of its own
    #[test]
    fn a_row_that_leaves_its_anonymous_table_has_new_boxes() {
        let html = "<style>u { display: table-row }</style>\
                    <i><u id=a>q<u id=b>q</u></u><p id=p></p></i>";
        let mut doc = load(html);
        let (a, b, p) = (by_id(&doc, "a"), by_id(&doc, "b"), by_id(&doc, "p"));
        doc.mutate().remove_node(p);
        doc.resolve(0.0);
        for node in [a, b] {
            let mut node = &doc.nodes[node];
            while let Some(parent) = node.layout_parent.get() {
                node = &doc.nodes[parent];
            }
            assert_eq!(node.id, doc.root_node().id);
        }
    }

    /// The table around a cell is made again with what is beside it; the lines in the cell stay
    #[test]
    fn a_cell_keeps_its_lines_in_another_anonymous_table() {
        let html = "<div>a<u id=a style='display: table-cell'>q<p></p></u></div>";
        let mut doc = load(html);
        let a = by_id(&doc, "a");
        let before = doc.nodes[a].dom_parent().unwrap();
        let before = doc.nodes[before].children[0];
        doc.mutate().set_node_text(before, "b");
        doc.resolve(0.0);
        let boxes = doc.nodes[a].layout_children.borrow().clone();
        let lines = &doc.nodes[boxes.unwrap()[0]];
        assert_eq!(lines.final_layout().size.height, 20.0);
    }

    /// What is not displayed keeps the boxes it had. One listed what had been moved out of it, and
    /// took its style away: a `<style>` then showed its text
    #[test]
    fn what_left_a_hidden_box_keeps_its_style() {
        let html = "<div id=h><div id=a><section id=s><div><h2></h2>one<style id=y>i {}</style></div>\
                    </section>hello</div></div>";
        let mut doc = load(html);
        let [h, a, s, y] = ["h", "a", "s", "y"].map(|id| by_id(&doc, id));
        let body = doc.nodes[h].dom_parent().unwrap();
        doc.mutate().set_style_property(s, "display", "none");
        doc.resolve(0.0);
        doc.mutate().insert_nodes_before(s, &[y]);
        doc.resolve(0.0);
        doc.mutate().remove_node(h);
        doc.resolve(0.0);
        doc.mutate().append_children(body, &[h]);
        doc.resolve(0.0);
        let element = doc.nodes[a].element_data().unwrap();
        assert_eq!(element.inline_layout_data.as_ref().unwrap().text, "hello");
    }

    /// A text in a slot is laid out in the shadow tree: its parent is not what holds its lines
    #[test]
    fn a_text_in_a_slot_is_shaped_again() {
        let mut doc = load(
            "<details id=a open><summary>s</summary>a</details>\
             <div id=b style='width: 100px'>a</div>",
        );
        let host = by_id(&doc, "b");
        let mut mutator = doc.mutate();
        let root = mutator.attach_shadow(host, false);
        let slot = mutator.create_element(crate::qual_name!("slot", html), vec![]);
        mutator.append_children(root, &[slot]);
        drop(mutator);
        doc.resolve(0.0);
        let long = "a longer text a longer text a longer";
        for (id, height, of) in [("a", 60.0, long), ("b", 40.0, "aaaa bbbb cccc")] {
            let id = by_id(&doc, id);
            let text = *doc.nodes[id].dom_children().last().unwrap();
            doc.mutate().set_node_text(text, of);
            doc.resolve(0.0);
            assert_eq!(doc.nodes[id].final_layout().size.height, height);
            doc.mutate().set_node_text(text, "a");
            doc.resolve(0.0);
            doc.mutate().append_text_to_node(text, &of[1..]).unwrap();
            doc.resolve(0.0);
            assert_eq!(doc.nodes[id].final_layout().size.height, height);
        }
    }

    /// What a script puts in a line break is not shown, whatever box it asks for, as in Chrome 159
    #[test]
    fn what_is_in_a_line_break_is_not_shown() {
        for (tag, height) in [("br", 40.0), ("wbr", 20.0)] {
            for style in [
                "height: 9px",
                "display: inline",
                "display: inline-block",
                "float: left",
            ] {
                let mut doc = load(&format!("<div id=a>x<b><i><{tag} id=b></i>y</b></div>"));
                let line_break = by_id(&doc, "b");
                let mut mutator = doc.mutate();
                let inner = mutator.create_element(crate::qual_name!("div", html), vec![]);
                let text = mutator.create_text_node("kid");
                mutator.append_children(inner, &[text]);
                mutator.append_children(line_break, &[inner]);
                let name = crate::QualName::new(None, crate::ns!(), "style".into());
                mutator.set_attribute(inner, name, style);
                drop(mutator);
                doc.resolve(0.0);
                let size = |id| doc.nodes[id].final_layout().size;
                let (div, inner) = (size(by_id(&doc, "a")), size(inner));
                assert_eq!((div.height, inner.width), (height, 0.0), "{tag} {style}");
            }
        }
    }

    /// An element that is moved to where nothing is displayed keeps its boxes, one of which goes elsewhere
    #[test]
    fn a_box_moves_out_of_an_element_that_is_no_longer_displayed() {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(
            "<style>body { margin: 0 } td { padding: 0; width: 30px; height: 20px }</style>\
            <div id=hidden style='display: none'></div><div id=other>x</div>\
            <div id=around><table id=table cellspacing=0><tr id=row><td id=cell></table></div>",
            config,
        );
        doc.resolve(0.0);
        let [hidden, other, around, row, cell] =
            ["hidden", "other", "around", "row", "cell"].map(|name| by_id(&doc, name));
        let size = |doc: &BaseDocument, id: NodeId| {
            let size = doc.nodes[id].final_layout().size;
            (size.width, size.height)
        };
        let mut mutator = doc.mutate();
        mutator.append_children(hidden, &[around]);
        mutator.append_children(other, &[cell]);
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(size(&doc, cell), (30.0, 20.0));

        let style = crate::QualName::new(None, crate::ns!(), "style".into());
        (doc.mutate()).set_attribute(hidden, style, "display: block");
        doc.resolve(0.0);
        assert_eq!(
            (size(&doc, around), size(&doc, cell)),
            ((300.0, 0.0), (30.0, 20.0))
        );
        doc.mutate().append_children(row, &[cell]);
        doc.resolve(0.0);
        assert_eq!(size(&doc, around), (300.0, 20.0));
    }

    #[test]
    fn reordering_an_inline_flex_in_an_anonymous_block_moves_its_items() {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(
            "<style>body { margin: 0 } span { display: inline-flex } span div { width: 50px; height: 20px }</style>\
            <p>x</p><span id=f><div id=a></div><div id=b></div></span>",
            config,
        );
        doc.resolve(0.0);
        let (f, a, b) = (by_id(&doc, "f"), by_id(&doc, "a"), by_id(&doc, "b"));
        assert!(doc.nodes[doc.nodes[f].layout_parent.get().unwrap()].is_anonymous());
        let x = |doc: &BaseDocument, id: NodeId| doc.nodes[id].final_layout().location.x;
        assert_eq!((x(&doc, a), x(&doc, b)), (0.0, 50.0));
        doc.mutate().set_attribute(
            a,
            crate::QualName::new(None, markup5ever::ns!(), "style".into()),
            "order: 1",
        );
        doc.resolve(0.0);
        assert_eq!((x(&doc, a), x(&doc, b)), (50.0, 0.0));
    }

    /// acrender: the block that held a hidden line is gone, what was in the line asks for it no more
    #[test]
    fn what_is_hidden_is_in_no_line() {
        let page = "<div id=box><b id=b>x</b><p>y</p></div>";
        let mut doc = test_html::load(page, DocumentConfig::default());
        doc.resolve(0.0);
        let (around, b) = (by_id(&doc, "box"), by_id(&doc, "b"));
        assert!(doc.nodes[b].inline_root_ancestor().is_some());
        doc.mutate().set_attribute(
            around,
            crate::QualName::new(None, markup5ever::ns!(), "style".into()),
            "display: none",
        );
        doc.resolve(0.0);
        assert!(doc.nodes[b].inline_root_ancestor().is_none());
    }

    /// acrender: a page nesting inline elements deeper than a test thread's 2 MiB stack held
    /// frames for when each level was a call (2,000 overflowed it, in building the inline layout)
    /// is laid out, and laid out again after a change at its bottom
    #[test]
    fn three_thousand_nested_spans_are_laid_out_and_changed() {
        let depth = 3_000;
        let config = DocumentConfig {
            viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<style>body {{ margin: 0 }}</style><div>{}<b id=bottom>x</b>{}</div>",
            "<span>x ".repeat(depth),
            "</span>".repeat(depth)
        );
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let bottom = by_id(&doc, "bottom");
        doc.mutate().set_attribute(
            bottom,
            crate::QualName::new(None, markup5ever::ns!(), "style".into()),
            "color: red",
        );
        doc.resolve(0.0);
        assert!(
            doc.nodes[bottom]
                .damage()
                .is_none_or(|damage| damage.is_empty())
        );
    }

    /// acrender: boxes nested deeper than a test thread's 2 MiB stack holds frames for (a debug
    /// build took 100 of them, a release build some 300) are laid out, placed and hit
    #[test]
    fn fifteen_hundred_nested_boxes_are_laid_out_and_hit() {
        let depth = 1_500;
        for display in [
            "block",
            "flex",
            "grid",
            "inline-block",
            "table",
            "flow-root; overflow: hidden",
        ] {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(300, 300, 1.0, ColorScheme::Light)),
                ..DocumentConfig::default()
            };
            let mut doc = test_html::load("<style>body { margin: 0 }</style><p id=p></p>", config);
            let attribute =
                |name: &str| crate::QualName::new(None, markup5ever::ns!(), name.into());
            let mut at = by_id(&doc, "p");
            let mut m = doc.mutate();
            for _ in 0..depth {
                let inner = m.create_element(crate::qual_name!("div", html), vec![]);
                m.set_attribute(inner, attribute("style"), &format!("display: {display}"));
                m.append_children(at, &[inner]);
                at = inner;
            }
            m.set_attribute(at, attribute("style"), "width: 30px; height: 20px");
            drop(m);
            doc.resolve(0.0);
            let rect = doc.get_client_bounding_rect(at).unwrap();
            assert_eq!((rect.width, rect.height), (30.0, 20.0), "{display}");
            let (x, y) = (rect.x as f32 + 5.0, rect.y as f32 + 5.0);
            assert_eq!(doc.element_from_point(x, y), Some(at), "{display}");
        }
    }

    /// Chrome 159
    #[test]
    fn blocks_of_inline_content_are_not_aligned() {
        let doc = load(
            "<div style='justify-items: center'>ab<div id=a style='width: 100px; height: 20px'></div>\
             <img id=i style='width: 20px; height: 20px'><b><div id=b style='height: 20px'></div></b></div>",
        );
        let at = |name: &str| {
            let rect = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
            (rect.x, rect.width)
        };
        assert_eq!(at("a"), (100.0, 100.0));
        assert_eq!(at("i"), (0.0, 20.0));
        assert_eq!(at("b"), (0.0, 300.0));
    }

    /// Chrome 159
    #[test]
    fn a_picture_whose_margins_take_more_than_its_height_is_below_the_baseline() {
        let doc = load(
            "<div id=a style='line-height: 20px'>\
             <img id=i style='width: 20px; height: 20px; margin: -15px 0'></div>",
        );
        let rect = doc.get_client_bounding_rect(by_id(&doc, "i")).unwrap();
        let line = doc.get_client_bounding_rect(by_id(&doc, "a")).unwrap();
        assert_eq!((rect.y, line.height), (11.0, 20.0));
    }

    /// Chrome 159: `li` has no `text-align` of its own
    #[test]
    fn text_from_right_to_left_starts_at_the_right_of_a_list_item() {
        let doc = load(
            "<ul style='direction: rtl; padding: 0'><li><span id=a>ab</span></li></ul>\
             <li><div style='direction: rtl'><span id=b>ab</span></div></li>",
        );
        for name in ["a", "b"] {
            let rect = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
            assert!((rect.x + rect.width - 300.0).abs() < 0.1, "{name} {rect:?}");
        }
    }

    /// Chrome 159: a cell is as large as its row and column, whatever aligns it elsewhere
    #[test]
    fn a_table_cell_fills_its_place() {
        for style in ["align-self: center", "justify-self: end", "aspect-ratio: 1"] {
            let doc = load(&format!(
                "<table style='align-items: center; border-spacing: 0'><tr><td style='padding: 0'>\
                 <div style='width: 50px; height: 20px'></div></td><td id=a style='padding: 0; {style}'></td></tr>\
                 <tr><td></td><td style='padding: 0'><div style='width: 30px; height: 9px'></div></td></tr></table>"
            ));
            let rect = doc.get_client_bounding_rect(by_id(&doc, "a")).unwrap();
            assert_eq!(
                (rect.x, rect.y, rect.width, rect.height),
                (50.0, 0.0, 30.0, 20.0),
                "{style}"
            );
        }
    }

    /// Chrome 159
    #[test]
    fn an_inline_element_around_blocks_of_no_height_has_no_width() {
        let doc =
            load("<span id=a><div></div></span><span id=b><div style='height: 5px'></div></span>");
        let width = |name: &str| {
            let rect = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
            rect.width
        };
        assert_eq!((width("a"), width("b")), (0.0, 300.0));
    }

    /// Chrome 159
    #[test]
    fn what_is_as_wide_as_its_contents_holds_a_table_that_is_too_narrow_for_its_own() {
        let table = "<table style='width: 120px; border-spacing: 0'><tr><td style='padding: 0'>\
                     <div style='width: 166px; height: 9px'></div></td></tr></table>";
        let cases = [
            format!("<div id=a style='width: max-content'>{table}</div>"),
            format!("<div id=a style='display: inline-block'><div>{table}</div></div>"),
            format!("<div id=a style='position: absolute'>{table}</div>"),
            format!("<div id=a style='display: table-cell'>{table}</div>"),
            format!("<div id=a style='width: min-content'>{table}</div>"),
        ];
        for html in cases {
            let doc = load(&html);
            let rect = doc.get_client_bounding_rect(by_id(&doc, "a")).unwrap();
            assert_eq!(rect.width, 166.0, "{html}");
        }
    }
}
