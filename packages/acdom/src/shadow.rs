//! acrender: shadow trees. [`Node::parent`] and [`Node::children`] are the flat tree
//! (<https://drafts.csswg.org/css-shadow-1/#flattening>), which styles inherit along and boxes,
//! painting, hit testing and `:hover` are made from. Where the DOM differs from it, around a
//! shadow host, its shadow root and the slots in it, the DOM's own links are in [`ShadowLinks`]:
//! read them with [`Node::dom_parent`] and [`Node::dom_children`].
//!
//! - A shadow root is a node of its own (an element named `#document-fragment`, like a
//!   `<template>`'s contents) that is not in the flat tree. Its children are the host's in the
//!   flat tree.
//! - The host's own (light) children have the slot that takes them as their parent in the flat
//!   tree, and none while no slot takes them.
//! - A slot that was given nodes has those as its children in the flat tree, not its fallback
//!   content.
//!
//! An overlay ([`BaseDocument::attach_overlay`]) is a shadow root of this crate's over a host that
//! goes on showing its own children: in the flat tree what is in the overlay comes after them.
//!
//! What a slot is given is worked out by [`BaseDocument::update_slots`], at the start of each
//! resolve and when the embedder asks. Links to a removed node are taken out at once.

use crate::maps::HashMap;

use markup5ever::{QualName, local_name, ns};
use thin_vec::ThinVec;

use crate::BaseDocument;
use crate::layout::damage::ALL_DAMAGE;
use crate::node::{ElementState, Node, NodeData, NodeFlags};
use crate::traits::node_id::NodeId;

fn acss_id(node: NodeId) -> acss::NodeId {
    acss::NodeId::from_u64(node.as_u64())
}

/// The DOM's links of a node around a shadow tree, where they are not those of the flat tree
#[derive(Default)]
pub struct ShadowLinks {
    /// The DOM parent, when that is not the parent in the flat tree
    parent: Option<NodeId>,
    /// The DOM children of a host, or of a slot that was given nodes
    children: Option<ThinVec<NodeId>>,
    /// The shadow root of a host
    root: Option<NodeId>,
    /// The host of a shadow root
    host: Option<NodeId>,
    /// Of a shadow root: what its slots are given is set by `HTMLSlotElement.assign`
    manual: bool,
    /// Of a shadow root: it is this crate's, of which neither the page nor the embedder knows
    own: bool,
    /// Of a host: its shadow root is an overlay
    overlay: bool,
    /// Of a shadow root: the slots in it, in tree order
    slots: Vec<NodeId>,
    /// Of a shadow root: `slots` is out of date
    slots_changed: bool,
    /// Of a shadow root: it is in [`ShadowTrees::stale`]
    queued: bool,
    /// Of a slot: the shadow root whose `slots` it is in
    tree: Option<NodeId>,
    /// Of a slot: the nodes `HTMLSlotElement.assign` gave it
    given: Vec<NodeId>,
    /// Of a slot: it is in [`ShadowTrees::changes`]
    told: bool,
}

/// The shadow trees of a document
#[derive(Default)]
pub(crate) struct ShadowTrees {
    /// How many shadow roots it has
    roots: usize,
    /// The shadow roots whose slots have to be worked out again
    stale: Vec<NodeId>,
    /// The slots that were given other nodes since [`BaseDocument::take_slot_changes`]
    changes: Vec<NodeId>,
}

impl Node {
    fn links_mut(&mut self) -> &mut ShadowLinks {
        self.shadow.get_or_insert_default()
    }

    /// The parent in the DOM: of a child of a shadow root that root, and of a child of a shadow
    /// host the host. A shadow root has none
    #[inline]
    pub fn dom_parent(&self) -> Option<NodeId> {
        match &self.shadow {
            Some(links) => links.parent.or(self.parent),
            None => self.parent,
        }
    }

    /// The children in the DOM: of a shadow host its own, not those of its shadow root, and of a
    /// slot its fallback content
    #[inline]
    pub fn dom_children(&self) -> &ThinVec<NodeId> {
        self.shadow
            .as_ref()
            .and_then(|links| links.children.as_ref())
            .unwrap_or(&self.children)
    }

    #[inline]
    pub(crate) fn dom_children_mut(&mut self) -> &mut ThinVec<NodeId> {
        match self
            .shadow
            .as_mut()
            .and_then(|links| links.children.as_mut())
        {
            Some(children) => children,
            None => &mut self.children,
        }
    }

    /// The shadow root of this element
    #[inline]
    pub fn shadow_root(&self) -> Option<NodeId> {
        self.shadow.as_ref()?.root
    }

    /// Whether this is a shadow root this crate made (of a `<details>` or a `<select>`), of which a page sees nothing
    #[inline]
    pub fn is_own_shadow_root(&self) -> bool {
        self.shadow.as_ref().is_some_and(|links| links.own)
    }

    pub(crate) fn set_own_shadow_root(&mut self) {
        self.links_mut().own = true;
    }

    /// Whether a slot may be given this child of a host
    pub(crate) fn is_slottable(&self) -> bool {
        self.slot_name().is_some()
    }

    /// The host of this shadow root
    #[inline]
    pub fn shadow_host(&self) -> Option<NodeId> {
        self.shadow.as_ref()?.host
    }

    /// The DOM parent, and of a shadow root its host
    #[inline]
    pub fn parent_or_host(&self) -> Option<NodeId> {
        self.dom_parent().or_else(|| self.shadow_host())
    }

    /// The nodes this slot was given (by the last [`BaseDocument::update_slots`]); `None` while it
    /// shows its fallback content, and of what is no slot in a shadow tree
    pub fn assigned_nodes(&self) -> Option<&ThinVec<NodeId>> {
        let links = self.shadow.as_ref()?;
        (links.tree.is_some() && links.children.is_some()).then_some(&self.children)
    }

    /// The host whose children this slot was given
    pub(crate) fn host_of_given(&self) -> Option<NodeId> {
        self.assigned_nodes()?;
        let root = self.shadow.as_ref()?.tree?;
        self.tree().get(root)?.shadow_host()
    }

    /// Whether this is a slot of a shadow tree
    pub fn is_slot_in_shadow_tree(&self) -> bool {
        self.shadow
            .as_ref()
            .is_some_and(|links| links.tree.is_some())
    }

    /// The name of the slot this child of a host is for; `None` of what goes in no slot
    fn slot_name(&self) -> Option<&str> {
        match &self.data {
            NodeData::Text(_) => Some(""),
            NodeData::Element(_) => Some(self.attr(local_name!("slot")).unwrap_or_default()),
            _ => None,
        }
    }

    fn name_of_slot(&self) -> &str {
        self.attr(local_name!("name")).unwrap_or_default()
    }

    fn is_slot(&self) -> bool {
        self.element_data()
            .is_some_and(|e| e.name.local == local_name!("slot") && e.name.ns == ns!(html))
    }

    /// Whether the DOM children are not those in the flat tree
    fn shows_other_children(&self) -> bool {
        (self.shadow.as_ref()).is_some_and(|l| l.children.is_some() && !l.overlay)
    }

    pub(crate) fn is_overlaid(&self) -> bool {
        self.shadow.as_ref().is_some_and(|links| links.overlay)
    }

    fn set_parents(&mut self, dom: Option<NodeId>, flat: Option<NodeId>) {
        self.parent = flat;
        if dom != flat {
            self.links_mut().parent = dom;
        } else if let Some(links) = &mut self.shadow {
            links.parent = None;
        }
    }
}

impl BaseDocument {
    /// The top of the tree `node` is in: the document, a shadow root, or the top of a detached
    /// subtree
    pub fn tree_root(&self, node: NodeId) -> NodeId {
        let mut at = node;
        while let Some(parent) = self.nodes.get(at).and_then(Node::dom_parent) {
            at = parent;
        }
        at
    }

    /// Whether any node has a shadow root
    pub fn has_shadow_trees(&self) -> bool {
        self.shadows.roots > 0
    }

    /// The host whose shadow tree `node` is in; `None` in the document's own tree
    pub(crate) fn shadow_host_of(&self, node: NodeId) -> Option<NodeId> {
        if self.shadows.roots == 0 {
            return None;
        }
        self.nodes.get(self.tree_root(node))?.shadow_host()
    }

    /// Whether `a` and `b` are in the same tree
    pub(crate) fn in_same_tree(&self, a: NodeId, b: NodeId) -> bool {
        self.shadows.roots == 0 || self.tree_root(a) == self.tree_root(b)
    }

    /// Gives `host` a shadow root (or finds the one it has), whose slots are given nodes by name or,
    /// when `manual`, by [`assign_slot`](Self::assign_slot). Through
    /// [`DocumentMutator::attach_shadow`](crate::DocumentMutator::attach_shadow)
    pub(crate) fn attach_shadow(&mut self, host: NodeId, manual: bool) -> NodeId {
        if let Some(root) = self.nodes[host].shadow_root() {
            return root;
        }
        let root = self.create_shadow_root(host);
        self.nodes[root].links_mut().manual = manual;

        let node = &mut self.nodes[host];
        let children = std::mem::take(&mut node.children);
        node.insert_damage(ALL_DAMAGE);
        for &child in &children {
            self.nodes[child].set_parents(Some(host), None);
            self.forget_boxes(child);
        }
        let links = self.nodes[host].links_mut();
        links.root = Some(root);
        links.children = Some(children);
        self.nodes.bump_geometry_generation();
        self.acss_shadow_attached(host);
        self.queue_slots(root);
        root
    }

    fn create_shadow_root(&mut self, host: NodeId) -> NodeId {
        let name = QualName::new(
            None,
            ns!(html),
            markup5ever::LocalName::from("#document-fragment"),
        );
        let data = crate::ElementData::new(name, Vec::new());
        let root = self.create_node(NodeData::Element(Box::new(data)));
        self.shadows.roots += 1;
        let kept = NodeFlags::IS_IN_DOCUMENT | NodeFlags::IN_INERT_DOCUMENT;
        let flags = self.nodes[host].flags & kept;
        self.nodes[root].flags.insert(flags);
        self.nodes[root].links_mut().host = Some(host);
        root
    }

    /// Puts a tree of this crate's over `host`, which has no shadow root and goes on showing its
    /// own children: the shadow root to put it in
    pub(crate) fn attach_overlay(&mut self, host: NodeId) -> NodeId {
        let root = self.create_shadow_root(host);
        self.nodes[root].set_own_shadow_root();
        let node = &mut self.nodes[host];
        let children = node.children.clone();
        let links = node.links_mut();
        links.root = Some(root);
        links.children = Some(children);
        links.overlay = true;
        self.acss_overlay_changed(host, true);
        root
    }

    /// Takes the overlay of `host` away, with what is in it
    pub(crate) fn detach_overlay(&mut self, host: NodeId) {
        let Some(node) = self.nodes.get(host).filter(|node| node.is_overlaid()) else {
            return;
        };
        let Some(root) = node.shadow_root() else {
            return;
        };
        self.mutate().remove_and_drop_all_children(root);
        let node = &mut self.nodes[host];
        let links = node.links_mut();
        links.root = None;
        links.overlay = false;
        node.children = links.children.take().unwrap_or_default();
        node.insert_damage(ALL_DAMAGE);
        self.drop_node_ignoring_parent(root);
        self.nodes.bump_geometry_generation();
        self.acss_overlay_changed(host, false);
    }

    /// The children of a host in the flat tree
    fn flat_children_of(&self, host: NodeId, root: NodeId) -> ThinVec<NodeId> {
        let mut children = ThinVec::new();
        if self.nodes[host].is_overlaid() {
            children.extend_from_slice(self.nodes[host].dom_children());
        }
        children.extend_from_slice(&self.nodes[root].children);
        children
    }

    /// Has the slots of the shadow root `root` worked out again
    pub(crate) fn queue_slots(&mut self, root: NodeId) {
        let Some(node) = self.nodes.get_mut(root) else {
            return;
        };
        let links = node.links_mut();
        if !std::mem::replace(&mut links.queued, true) {
            self.shadows.stale.push(root);
        }
    }

    /// `child` is in the DOM children of `parent` now: sets its parents
    pub(crate) fn link_child(&mut self, child: NodeId, parent: NodeId) {
        let above = &self.nodes[parent];
        let flat = match above.shadow_host() {
            Some(host) => Some(host),
            None => (!above.shows_other_children()).then_some(parent),
        };
        self.nodes[child].set_parents(Some(parent), flat);
        if flat.is_none() {
            self.forget_boxes(child);
        }
        if let Some(host) = self.nodes[parent].shadow_host() {
            self.nodes[host].insert_damage(ALL_DAMAGE);
        }
        self.child_changed(child, parent);
        self.sheets_moved(child);
    }

    /// The sheets of the `<style>` and `<link>` elements at and under `top` style the tree they are
    /// in now
    fn sheets_moved(&mut self, top: NodeId) {
        if self.shadows.roots == 0 || self.node_sheets.is_empty() {
            return;
        }
        let tree = self.shadow_host_of(top).map(acss_id);
        let mut open = vec![top];
        while let Some(id) = open.pop() {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            open.extend(node.dom_children());
            if let Some(sheet) = self.node_sheets.get(&id) {
                self.acss.engine.get_mut().set_sheet_tree(sheet.id, tree);
            }
        }
    }

    /// `child` came to the DOM children of `parent`, or is about to leave them
    pub(crate) fn child_changed(&mut self, child: NodeId, parent: NodeId) {
        if self.shadows.roots == 0 {
            return;
        }
        if let Some(root) = self.nodes[parent].shadow_root() {
            self.queue_slots(root);
        }
        let above = &self.nodes[parent];
        let is_root = above.shadow_host().is_some();
        let shows_fallback = above.is_slot() && !above.shows_other_children();
        if shows_fallback && self.nodes[child].is_slottable() {
            let links = above.shadow.as_ref();
            // a new slot does not know its tree before the next `update_slots`
            let tree = links.and_then(|l| l.tree);
            let tree = tree.unwrap_or_else(|| self.tree_root(parent));
            if self.nodes[tree].shadow_host().is_some() {
                self.slot_changed(parent);
            }
        }
        let has_slots = self.has_slots(child);
        if is_root || has_slots {
            let root = match is_root {
                true => parent,
                false => self.tree_root(parent),
            };
            if self.nodes[root].shadow_host().is_some() {
                self.nodes[root].links_mut().slots_changed |= has_slots;
                self.queue_slots(root);
            }
        }
    }

    /// `child` is about to leave `parent`, or its slot by another name for it: that slot is given
    /// other nodes, though by the next [`update_slots`](Self::update_slots) it may hold the same
    /// again, or never have held `child` at all
    pub(crate) fn before_child_leaves(&mut self, child: NodeId, parent: NodeId) {
        if self.shadows.roots == 0 {
            return;
        }
        let Some(root) = self.nodes.get(parent).and_then(Node::shadow_root) else {
            return;
        };
        let links = self.nodes[root].links_mut();
        if links.own {
            return;
        }
        let slot = if links.manual {
            let node = &self.nodes[child];
            node.parent.filter(|_| node.dom_parent() != node.parent)
        } else {
            if std::mem::take(&mut links.slots_changed) {
                self.list_slots(root);
            }
            let slots = self.nodes[root].shadow.as_ref().map(|links| &links.slots);
            self.nodes[child].slot_name().and_then(|name| {
                let named = |slot: &NodeId| self.nodes[*slot].name_of_slot() == name;
                slots?.iter().copied().find(named)
            })
        };
        if let Some(slot) = slot {
            self.slot_changed(slot);
        }
    }

    /// `children` are about to be put under `parent`: a slot among them may take what another has
    pub(crate) fn before_children_arrive(&mut self, parent: NodeId, children: &[NodeId]) {
        if !self.shadows.stale.is_empty() && children.iter().any(|&child| self.has_slots(child)) {
            self.before_slots_change(parent);
        }
    }

    /// Slots of the tree of `node` may leave it, come to it or change their names: what they were
    /// given so far is worked out, for them to be told
    pub(crate) fn before_slots_change(&mut self, node: NodeId) {
        if self.shadows.stale.is_empty() {
            return;
        }
        let root = self.nodes.get(self.tree_root(node));
        if root.is_some_and(|root| root.shadow.as_ref().is_some_and(|links| links.queued)) {
            self.update_slots();
        }
    }

    /// Whether there is a slot at or under `top`, in its own tree
    fn has_slots(&self, top: NodeId) -> bool {
        let mut open = vec![top];
        while let Some(node) = open.pop().and_then(|id| self.nodes.get(id)) {
            if node.is_slot() {
                return true;
            }
            open.extend(node.dom_children());
        }
        false
    }

    /// Takes `child` out of its parents' children, in the DOM and in the flat tree; its DOM parent
    /// so far. The nodes its slots were given are no longer theirs
    pub(crate) fn unlink_child(&mut self, child: NodeId) -> Option<NodeId> {
        let node = &self.nodes[child];
        let parent = node.dom_parent()?;
        if self.shadows.roots > 0 && self.has_slots(child) {
            self.before_slots_change(parent);
        }
        self.before_child_leaves(child, parent);
        let flat = self.nodes[child].parent;
        self.child_changed(child, parent);
        self.release_slots(child);
        self.nodes[child].set_parents(None, None);
        self.nodes[parent]
            .dom_children_mut()
            .retain(|id| *id != child);
        if self.nodes[parent].is_overlaid() {
            self.nodes[parent].children.retain(|id| *id != child);
        }
        self.nodes[parent].insert_damage(ALL_DAMAGE);
        if let Some(flat) = flat.filter(|&flat| flat != parent)
            && let Some(node) = self.nodes.get_mut(flat)
        {
            node.children.retain(|id| *id != child);
            node.insert_damage(ALL_DAMAGE);
            if node.assigned_nodes().is_some() {
                self.slot_changed(flat);
            }
        }
        // memoised paint geometry may follow the detached subtree (see `remove_node_from_tree`)
        self.nodes.bump_geometry_generation();
        Some(parent)
    }

    /// The slots at and under `top`, which leaves its tree, give up the nodes they were given
    pub(crate) fn release_slots(&mut self, top: NodeId) {
        if self.shadows.roots == 0 {
            return;
        }
        let mut open = vec![top];
        while let Some(id) = open.pop() {
            let Some(node) = self.nodes.get(id) else {
                continue;
            };
            open.extend(node.dom_children());
            let tree = node.shadow.as_ref().and_then(|links| links.tree);
            if let Some(tree) = tree {
                self.release_slot(id);
                if let Some(root) = self.nodes.get_mut(tree) {
                    root.links_mut().slots.retain(|slot| *slot != id);
                }
            }
        }
    }

    fn release_slot(&mut self, slot: NodeId) {
        let links = self.nodes[slot].links_mut();
        links.tree = None;
        if links.children.is_some() {
            self.fill_slot(slot, None);
            self.slot_changed(slot);
        }
    }

    /// `top` is not in the flat tree now: neither it nor what is in it has a box, and all of it is
    /// built anew should it come back
    fn forget_boxes(&mut self, top: NodeId) {
        let mut open = vec![top];
        while let Some(id) = open.pop() {
            let Some(node) = self.nodes.get_mut(id) else {
                continue;
            };
            open.extend(&node.children);
            node.layout_parent.set(None);
            node.oof_containing_block.set(None);
            *node.layout_children.borrow_mut() = None;
            *node.paint_children.borrow_mut() = None;
            node.hoisted_children.borrow_mut().clear();
            node.stacking_context = None;
            node.clear_layout_cache();
            node.flags.reset_construction_flags();
            if let Some(element) = node.element_data_mut() {
                element.layout_data = None;
                element.inline_layout_data = None;
            }
            node.insert_damage(ALL_DAMAGE);
            for block in std::mem::take(&mut node.anonymous_blocks) {
                self.deallocate_anonymous_block(block);
            }
        }
    }

    /// Shows `nodes` in `slot`, or its fallback content
    fn fill_slot(&mut self, slot: NodeId, nodes: Option<ThinVec<NodeId>>) {
        let node = &mut self.nodes[slot];
        node.insert_damage(ALL_DAMAGE);
        let showed = node.shows_other_children();
        let old = match (&nodes, showed) {
            (Some(_), false) => {
                let fallback = std::mem::take(&mut node.children);
                node.links_mut().children = Some(fallback.clone());
                for id in fallback {
                    self.nodes[id].set_parents(Some(slot), None);
                    self.forget_boxes(id);
                }
                ThinVec::new()
            }
            (None, true) => {
                let fallback = node.links_mut().children.take().unwrap_or_default();
                let old = std::mem::replace(&mut node.children, fallback.clone());
                for id in fallback {
                    self.nodes[id].set_parents(Some(slot), Some(slot));
                    self.nodes[id].insert_damage(ALL_DAMAGE);
                }
                old
            }
            (_, true) => std::mem::take(&mut node.children),
            (None, false) => return,
        };
        let nodes = nodes.unwrap_or_default();
        for id in old {
            if !nodes.contains(&id)
                && let Some(node) = self.nodes.get_mut(id)
                && node.parent == Some(slot)
            {
                let host = node.dom_parent();
                node.set_parents(host, None);
                self.forget_boxes(id);
            }
        }
        for &id in &nodes {
            let node = &mut self.nodes[id];
            if node.parent != Some(slot) {
                let host = node.dom_parent();
                node.set_parents(host, Some(slot));
                node.insert_damage(ALL_DAMAGE);
            }
        }
        if !nodes.is_empty() {
            self.nodes[slot].children = nodes;
        }
        self.nodes.bump_geometry_generation();
    }

    /// Works out what the slots of the shadow trees that changed are given
    /// (<https://dom.spec.whatwg.org/#assign-slotables-for-a-tree>)
    pub fn update_slots(&mut self) {
        while !self.shadows.stale.is_empty() {
            // first the tree that changed first: `slotchange` comes in this order
            for root in std::mem::take(&mut self.shadows.stale) {
                if self.nodes.contains_key(root) {
                    self.update_slots_of(root);
                }
            }
        }
    }

    fn update_slots_of(&mut self, root: NodeId) {
        let node = &mut self.nodes[root];
        let links = node.links_mut();
        links.queued = false;
        let Some(host) = links.host.filter(|&host| self.nodes.contains_key(host)) else {
            return;
        };
        if std::mem::take(&mut self.nodes[root].links_mut().slots_changed) {
            self.list_slots(root);
        }
        let children = self.flat_children_of(host, root);
        if self.nodes[host].children != children {
            self.nodes[host].children = children;
            self.nodes[host].insert_damage(ALL_DAMAGE);
        }
        if self.nodes[host].is_overlaid() {
            return;
        }

        let slots = self.nodes[root].links_mut().slots.clone();
        let own = self.nodes[root].is_own_shadow_root();
        let select = own.then(|| self.select_slottables(host)).flatten();
        let own = own && select.is_none();
        let mut given = match (select, own) {
            (Some(given), _) => given,
            (None, true) => self.details_slottables(host),
            (None, false) => self.slottables(root, host, &slots),
        };
        given.resize_with(slots.len(), ThinVec::new);
        if own
            && let (Some([]), Some(&slot)) = (given.first().map(|nodes| &nodes[..]), slots.first())
        {
            self.fill_in_summary(host, slot);
        }
        let changed: Vec<usize> = (0..slots.len())
            .filter(|&at| {
                let now = self.nodes[slots[at]].assigned_nodes();
                now != (!given[at].is_empty()).then_some(&given[at])
            })
            .collect();
        if changed.is_empty() {
            return;
        }
        self.note_generated_all();
        // a node goes to its new slot after the one that had it gave it up
        for &at in &changed {
            if self.nodes[slots[at]].assigned_nodes().is_some() {
                self.fill_slot(slots[at], None);
            }
        }
        for &at in &changed {
            let slot = slots[at];
            let nodes = std::mem::take(&mut given[at]);
            if !nodes.is_empty() {
                self.fill_slot(slot, Some(nodes));
            }
            self.slot_changed(slot);
            self.acss_slot_filled(slot);
        }
        self.settle_focus_within();
    }

    /// The slots of the shadow root `root`, in tree order
    fn list_slots(&mut self, root: NodeId) {
        let mut slots = Vec::new();
        let mut open = vec![root];
        while let Some(id) = open.pop() {
            let node = &self.nodes[id];
            if node.is_slot() {
                slots.push(id);
            }
            open.extend(node.dom_children().iter().rev());
        }
        for &slot in &slots {
            self.nodes[slot].links_mut().tree = Some(root);
        }
        self.nodes[root].links_mut().slots = slots;
    }

    /// What each of `slots`, those of the shadow root `root` of `host`, is given
    fn slottables(&self, root: NodeId, host: NodeId, slots: &[NodeId]) -> Vec<ThinVec<NodeId>> {
        let mut given = vec![ThinVec::new(); slots.len()];
        let links = |id: NodeId| self.nodes[id].shadow.as_ref();
        if links(root).is_some_and(|links| links.manual) {
            for (at, &slot) in slots.iter().enumerate() {
                let nodes = links(slot).map_or(&[][..], |links| &links.given);
                let mine = |id: &NodeId| {
                    let node = self.nodes.get(*id);
                    node.is_some_and(|node| node.dom_parent() == Some(host))
                };
                given[at].extend(nodes.iter().copied().filter(mine));
            }
            return given;
        }
        let mut names: HashMap<&str, usize> = HashMap::default();
        for (at, &slot) in slots.iter().enumerate() {
            names.entry(self.nodes[slot].name_of_slot()).or_insert(at);
        }
        for &child in self.nodes[host].dom_children() {
            let name = self.nodes[child].slot_name();
            if let Some(&at) = name.and_then(|name| names.get(name)) {
                given[at].push(child);
            }
        }
        given
    }

    /// `HTMLSlotElement.assign`: the nodes `slot` is given in a shadow tree whose slots are given
    /// nodes by hand. A node another slot was given is this one's from now on. `slotchange` also
    /// comes for nodes the slot cannot show, those that are not children of its host
    pub fn assign_slot(&mut self, slot: NodeId, nodes: &[NodeId]) {
        let links = self.nodes[slot].shadow.as_ref();
        let before = links.map(|links| links.given.clone()).unwrap_or_default();
        for (_, node) in self.nodes.iter_mut() {
            if let Some(links) = &mut node.shadow {
                links.given.retain(|id| !nodes.contains(id));
            }
        }
        let mut given = Vec::with_capacity(nodes.len());
        for &node in nodes {
            if !given.contains(&node) {
                given.push(node);
            }
        }
        let host = self.nodes[self.tree_root(slot)].shadow_host();
        let foreign = |id: &NodeId| self.nodes.get(*id).is_some_and(|n| n.dom_parent() != host);
        let unseen = host.is_some() && given != before && given.iter().any(foreign);
        self.nodes[slot].links_mut().given = given;
        let roots: Vec<NodeId> = nodes
            .iter()
            .filter_map(|&id| self.nodes.get(id)?.dom_parent())
            .filter_map(|parent| self.nodes.get(parent)?.shadow_root())
            .chain([self.tree_root(slot)])
            .filter(|&root| self.nodes[root].shadow_host().is_some())
            .collect();
        for root in roots {
            self.queue_slots(root);
        }
        if unseen {
            self.slot_changed(slot);
        }
    }

    fn slot_changed(&mut self, slot: NodeId) {
        let tree = self.nodes[slot].links_mut().tree;
        let tree = tree.unwrap_or_else(|| self.tree_root(slot));
        if self.nodes.get(tree).is_some_and(Node::is_own_shadow_root) {
            return;
        }
        let links = self.nodes[slot].links_mut();
        if !std::mem::replace(&mut links.told, true) {
            self.shadows.changes.push(slot);
        }
    }

    /// The slots that were given other nodes since this was last asked, for `slotchange`; some may
    /// be out of their tree by now
    pub fn take_slot_changes(&mut self) -> Vec<NodeId> {
        let changes = std::mem::take(&mut self.shadows.changes);
        for &slot in &changes {
            if let Some(links) = self.nodes.get_mut(slot).and_then(|n| n.shadow.as_mut()) {
                links.told = false;
            }
        }
        changes
    }

    /// The attribute `name` of `node` is about to change (`changed`: has changed), which may have it
    /// go to another slot
    pub(crate) fn slot_attribute_changes(&mut self, node: NodeId, name: &QualName, changed: bool) {
        if self.shadows.roots == 0 || name.ns != ns!() {
            return;
        }
        let Some(n) = self.nodes.get(node) else {
            return;
        };
        if name.local == local_name!("slot") {
            let Some(parent) = n.dom_parent() else {
                return;
            };
            if !changed {
                self.before_child_leaves(node, parent);
            } else if let Some(root) = self.nodes[parent].shadow_root() {
                self.queue_slots(root);
            }
        } else if name.local == local_name!("name")
            && let Some(root) = n.shadow.as_ref().and_then(|links| links.tree)
        {
            if changed {
                self.queue_slots(root);
            } else {
                self.before_slots_change(root);
            }
        }
    }

    /// `node` has left the node tree: whatever linked to it around a shadow tree
    pub(crate) fn shadow_node_gone(&mut self, id: NodeId, node: &Node) {
        let Some(links) = &node.shadow else {
            return;
        };
        if links.host.is_some() {
            self.shadows.roots -= 1;
        }
        if links.told {
            self.shadows.changes.retain(|slot| *slot != id);
        }
        if let Some(flat) = node.parent.filter(|_| links.parent.is_some())
            && let Some(flat) = self.nodes.get_mut(flat)
        {
            flat.children.retain(|child| *child != id);
        }
        if let Some(tree) = links.tree
            && let Some(root) = self.nodes.get_mut(tree)
        {
            root.links_mut().slots.retain(|slot| *slot != id);
            self.queue_slots(tree);
        }
        if links.tree.is_some() && links.children.is_some() {
            for &given in &node.children {
                if let Some(node) = self.nodes.get_mut(given)
                    && node.parent == Some(id)
                {
                    let host = node.dom_parent().filter(|&parent| parent != id);
                    node.set_parents(host, None);
                }
            }
        }
    }

    /// After a panic: forgets the links to nodes that are gone, and has every shadow tree worked
    /// out again
    pub(crate) fn repair_shadow_links(&mut self) {
        let live: crate::maps::HashSet<NodeId> = self.nodes.iter().map(|(id, _)| id).collect();
        let alive = |id: &NodeId| live.contains(id);
        let mut roots = Vec::new();
        for (id, node) in self.nodes.iter_mut() {
            let Some(links) = &mut node.shadow else {
                continue;
            };
            links.parent = links.parent.filter(|id| alive(id));
            links.root = links.root.filter(|id| alive(id));
            links.tree = links.tree.filter(|id| alive(id));
            links.slots.retain(|id| alive(id));
            links.given.retain(|id| alive(id));
            if let Some(children) = &mut links.children {
                children.retain(|id| alive(id));
            }
            links.queued = false;
            if links.host.is_some() {
                links.slots_changed = true;
                roots.push(id);
            }
        }
        self.shadows.roots = roots.len();
        self.shadows.stale.clear();
        self.shadows.changes.retain(|id| alive(id));
        for root in roots {
            self.queue_slots(root);
        }
        self.update_slots();
    }

    /// Runs `visit` on `top` and every node under it in the DOM, into shadow trees, in tree order
    pub(crate) fn visit_with_shadows(
        &mut self,
        top: NodeId,
        mut visit: impl FnMut(NodeId, &mut BaseDocument),
    ) {
        let mut open = vec![top];
        while let Some(id) = open.pop() {
            visit(id, self);
            if let Some(node) = self.nodes.get(id) {
                open.extend(node.dom_children().iter().rev());
                open.extend(node.shadow_root());
            }
        }
    }

    /// `:focus` of the hosts of the shadow trees the focused element is in, which have it too
    pub(crate) fn focus_hosts(&mut self, focused: NodeId, on: bool) {
        let mut at = focused;
        while let Some(host) = self
            .nodes
            .get(self.tree_root(at))
            .and_then(Node::shadow_host)
        {
            self.change_state(host, |node| {
                if let Some(data) = node.element_data_mut() {
                    data.element_state.set(ElementState::FOCUS, on);
                }
            });
            at = host;
        }
    }

    /// Whether the focused element is `node` or in it, also where one in the top layer is between
    pub(crate) fn holds_focus(&self, node: NodeId) -> bool {
        self.nodes[node].contains_focus()
            || !self.top_layer.is_empty()
                && self
                    .maybe_node_element_ancestors(self.focus_node_id)
                    .contains(&node)
    }

    /// Before the focused element goes to another place, after which it
    /// [`focus_moved`](Self::focus_moved)
    pub(crate) fn focus_leaves(&mut self) {
        if let Some(focused) = self.focus_node_id {
            self.focus_hosts(focused, false);
        }
    }

    /// The focused element is in another place of the tree: `:focus-within` goes with it
    pub(crate) fn focus_moved(&mut self) {
        self.settle_focus_within();
        if let Some(focused) = self.focus_node_id {
            self.focus_hosts(focused, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use markup5ever::local_name;

    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, qual_name};

    const RESET: &str = "<!doctype html><style>body { margin: 0; font: 10px/10px serif }</style>";

    /// `html` with what is in each element named `x-shadow` moved to the shadow tree of the
    /// element before it
    fn page(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(&format!("{RESET}{html}"), config);
        for holder in doc.query_selector_all("x-shadow").unwrap() {
            let mut m = doc.mutate();
            let mut host = m.previous_sibling_id(holder).unwrap();
            while m.element_name(host).is_none() {
                host = m.previous_sibling_id(host).unwrap();
            }
            let root = m.attach_shadow(host, false);
            let children = m.child_ids(holder);
            m.append_children(root, &children);
            m.remove_and_drop_node(holder);
        }
        settle(&mut doc);
        doc
    }

    /// Resolves, and checks that acss holds the same tree
    fn settle(doc: &mut BaseDocument) {
        doc.resolve(0.0);
        let audit = doc.acss_audit_now();
        assert_eq!(audit.mismatches, 0, "{audit:?}");
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        let has = |node: &crate::Node| node.attr(local_name!("id")) == Some(id);
        let found = doc.nodes.iter().find(|(_, node)| has(node));
        found.unwrap_or_else(|| panic!("no {id}")).0
    }

    fn rect(doc: &BaseDocument, id: &str) -> [f64; 4] {
        let r = doc.get_client_bounding_rect(by_id(doc, id)).unwrap();
        [r.x, r.y, r.width, r.height]
    }

    fn at(doc: &BaseDocument, x: f32, y: f32) -> String {
        let hit = doc.element_from_point(x, y).unwrap();
        let id = doc.nodes[hit].attr(local_name!("id"));
        id.unwrap_or_default().to_owned()
    }

    const CARD: &str = "
        <div id=host><p id=b slot=body>B</p><p id=a>A</p><p id=none slot=nowhere>N</p></div>
        <x-shadow>
            <style>
                p { height: 99px } ::slotted(p) { margin: 0; height: 20px }
                #top { height: 5px } #foot { height: 7px }
            </style>
            <div id=top></div>
            <slot id=first></slot>
            <slot id=second name=body></slot>
            <div id=foot><slot id=third name=foot><b id=fallback>F</b></slot></div>
        </x-shadow>";

    #[test]
    fn a_hosts_children_are_laid_out_in_the_slots_that_take_them() {
        let doc = page(CARD);
        assert_eq!(rect(&doc, "top"), [0.0, 0.0, 800.0, 5.0]);
        assert_eq!(rect(&doc, "a"), [0.0, 5.0, 800.0, 20.0]);
        assert_eq!(rect(&doc, "b"), [0.0, 25.0, 800.0, 20.0]);
        assert_eq!(rect(&doc, "foot"), [0.0, 45.0, 800.0, 7.0]);
        assert_eq!(rect(&doc, "host"), [0.0, 0.0, 800.0, 52.0]);
        assert_eq!(rect(&doc, "none")[2..], [0.0, 0.0]);
        assert!(rect(&doc, "fallback")[2] > 0.0);
        assert_eq!(at(&doc, 5.0, 10.0), "a");
        assert_eq!(at(&doc, 5.0, 30.0), "b");
        assert_eq!(at(&doc, 5.0, 2.0), "top");
    }

    #[test]
    fn slots_follow_attributes_and_the_nodes_that_come_and_go() {
        let mut doc = page(CARD);
        doc.take_slot_changes();
        let (host, a, none) = (by_id(&doc, "host"), by_id(&doc, "a"), by_id(&doc, "none"));
        let (first, third) = (by_id(&doc, "first"), by_id(&doc, "third"));

        doc.mutate().set_attribute(none, qual_name!("slot"), "foot");
        settle(&mut doc);
        assert_eq!(rect(&doc, "none"), [0.0, 45.0, 800.0, 20.0]);
        assert_eq!(rect(&doc, "fallback")[2..], [0.0, 0.0]);
        assert_eq!(doc.take_slot_changes(), [third]);

        doc.mutate().remove_node(none);
        settle(&mut doc);
        assert!(rect(&doc, "fallback")[2] > 0.0);
        assert!(doc.take_slot_changes().contains(&third));

        doc.mutate().append_children(third, &[a]);
        settle(&mut doc);
        assert_eq!(doc.nodes[a].dom_parent(), Some(third));
        assert_eq!(doc.nodes[a].parent, Some(third));
        assert!(doc.take_slot_changes().contains(&first));

        let mut m = doc.mutate();
        m.append_children(host, &[a]);
        m.set_attribute(first, qual_name!("name"), "other");
        drop(m);
        settle(&mut doc);
        assert_eq!(doc.nodes[a].parent, None);
        assert_eq!(rect(&doc, "a")[2..], [0.0, 0.0]);
        assert_eq!(rect(&doc, "b")[1], 5.0);

        doc.mutate().remove_and_drop_node(first);
        doc.mutate().remove_and_drop_all_children(host);
        settle(&mut doc);
        assert_eq!(rect(&doc, "host"), [0.0, 0.0, 800.0, 12.0]);
    }

    #[test]
    fn a_shadow_tree_leaves_and_comes_back_with_its_host() {
        let mut doc = page(CARD);
        let (host, a, top) = (by_id(&doc, "host"), by_id(&doc, "a"), by_id(&doc, "top"));
        let body = doc.nodes[host].dom_parent().unwrap();
        doc.mutate().remove_node(host);
        settle(&mut doc);
        assert!(!doc.nodes[top].flags.is_in_document());
        assert!(!doc.nodes[a].flags.is_in_document());
        doc.mutate().append_children(body, &[host]);
        settle(&mut doc);
        assert!(doc.nodes[top].flags.is_in_document());
        assert_eq!(rect(&doc, "a"), [0.0, 5.0, 800.0, 20.0]);
        let count = doc.nodes.len();
        doc.mutate().remove_and_drop_node(host);
        settle(&mut doc);
        assert!(doc.nodes.len() < count - 10);
        for gone in [host, a, top] {
            assert!(doc.get_node(gone).is_none());
        }
        assert!(doc.node_sheets.len() == 1);
    }

    #[test]
    fn a_slot_in_a_slot_passes_nodes_on() {
        let mut doc = page(
            "<div id=outer><i id=x>x</i></div>
             <x-shadow><div id=inner><slot id=s1></slot></div><x-shadow><p id=p><slot id=s2></slot></p></x-shadow></x-shadow>",
        );
        // the inner host was inside the outer holder when its own shadow tree was made
        let (x, s1, s2) = (by_id(&doc, "x"), by_id(&doc, "s1"), by_id(&doc, "s2"));
        assert_eq!(doc.nodes[x].parent, Some(s1));
        assert_eq!(doc.nodes[s1].parent, Some(s2));
        let y = {
            let mut m = doc.mutate();
            m.set_attribute(s1, qual_name!("style"), "color: rgb(1, 2, 3)");
            let y = m.create_element(qual_name!("i", html), vec![]);
            let outer = m.parent_id(x).unwrap();
            m.append_children(outer, &[y]);
            y
        };
        settle(&mut doc);
        assert_eq!(doc.nodes[y].parent, Some(s1));
        assert_eq!(doc.resolved_style_value(y, "color"), "rgb(1, 2, 3)");
    }

    #[test]
    fn nodes_are_given_to_slots_by_hand() {
        let mut doc = page("<div id=host><b id=a>a</b><b id=b>b</b></div>");
        let (host, a, b) = (by_id(&doc, "host"), by_id(&doc, "a"), by_id(&doc, "b"));
        let mut m = doc.mutate();
        let root = m.attach_shadow(host, true);
        let one = m.create_element(qual_name!("slot", html), vec![]);
        let two = m.create_element(qual_name!("slot", html), vec![]);
        m.append_children(root, &[one, two]);
        drop(m);
        settle(&mut doc);
        assert_eq!(doc.nodes[a].parent, None);
        doc.assign_slot(two, &[b, a, root]);
        settle(&mut doc);
        assert_eq!(doc.nodes[two].assigned_nodes().unwrap()[..], [b, a]);
        assert!(rect(&doc, "b")[0] < rect(&doc, "a")[0]);
        doc.assign_slot(one, &[a]);
        settle(&mut doc);
        assert_eq!(doc.nodes[two].assigned_nodes().unwrap()[..], [b]);
        assert_eq!(doc.nodes[one].assigned_nodes().unwrap()[..], [a]);
        assert!(doc.nodes[one].assigned_nodes().is_some());
        doc.assign_slot(one, &[]);
        settle(&mut doc);
        assert_eq!(doc.nodes[a].parent, None);

        doc.take_slot_changes();
        doc.assign_slot(one, &[host]);
        settle(&mut doc);
        assert_eq!(doc.nodes[one].assigned_nodes(), None);
        assert_eq!(doc.take_slot_changes(), [one], "told all the same");
        doc.assign_slot(one, &[host]);
        settle(&mut doc);
        assert!(doc.take_slot_changes().is_empty(), "nothing is new");
    }

    #[test]
    fn boxes_are_built_again_for_what_comes_back_to_the_flat_tree() {
        let mut doc = page(
            "<div id=host><div id=light><p id=text>text</p></div></div>
             <x-shadow><slot id=slot><div><p id=fallback>fall <b>back</b></p></div></slot></x-shadow>",
        );
        let shown = |doc: &BaseDocument, id: &str| rect(doc, id)[3] > 0.0;
        assert_eq!(
            (shown(&doc, "text"), shown(&doc, "fallback")),
            (true, false)
        );
        let (host, light) = (by_id(&doc, "host"), by_id(&doc, "light"));
        for there in [false, true, false] {
            let name = qual_name!("slot");
            match there {
                true => doc.mutate().clear_attribute(light, name),
                false => doc.mutate().set_attribute(light, name, "elsewhere"),
            }
            settle(&mut doc);
            assert_eq!(
                (shown(&doc, "text"), shown(&doc, "fallback")),
                (there, !there)
            );
        }
        assert_eq!(doc.nodes[light].dom_parent(), Some(host));
    }

    #[test]
    fn blocks_in_a_slot_break_up_the_inline_host_around_it() {
        const BLOCKS: &str =
            "<div id=a style='height: 20px'>A</div><div id=b style='height: 20px'>B</div>";
        let mut doc = page(&format!(
            "<span id=host>{BLOCKS}</span><x-shadow><slot></slot></x-shadow>"
        ));
        let placed = |doc: &BaseDocument| [rect(doc, "a"), rect(doc, "b")];
        let below = [[0.0, 0.0, 800.0, 20.0], [0.0, 20.0, 800.0, 20.0]];
        assert_eq!(placed(&doc), below);
        let a = by_id(&doc, "a");
        for display in ["none", "block"] {
            doc.mutate().set_style_property(a, "display", display);
            settle(&mut doc);
        }
        assert_eq!(placed(&doc), below);
        let nested = format!("<span><i style='display: contents; float: left'>{BLOCKS}</i></span>");
        assert_eq!(placed(&page(&nested)), below);
    }

    #[test]
    fn text_in_an_element_without_a_box_has_its_style_and_is_hit_as_it() {
        let doc = page(
            "<style>.c { display: contents; font-size: 40px; vertical-align: 9px }</style>
             <div><span id=big style='font-size: 40px'>text</span></div>
             <div>a<span class=c id=c>text</span><i id=after>z</i></div>
             <div id=host></div><x-shadow>a<slot id=slot>fallback</slot></x-shadow>",
        );
        let (big, after) = (rect(&doc, "big"), rect(&doc, "after"));
        assert!((after[0] - big[2]).abs() < 8.0, "{big:?} {after:?}");
        assert_eq!(at(&doc, after[0] as f32 - 4.0, after[1] as f32 + 5.0), "c");
        let host = rect(&doc, "host");
        assert_eq!(at(&doc, 12.0, host[1] as f32 + 5.0), "slot");
    }

    #[test]
    fn ids_and_queries_stay_in_their_tree() {
        let doc = page(
            "<div id=host><b id=light></b></div>
             <x-shadow><b id=host></b><b id=in></b><slot></slot></x-shadow>
             <div id=after></div>",
        );
        let host = doc.query_selector("div#host").unwrap().unwrap();
        let root = doc.nodes[host].shadow_root().unwrap();
        assert_eq!(doc.get_element_by_id("host"), Some(host));
        assert_eq!(doc.get_element_by_id("in"), None);
        assert_eq!(
            doc.get_element_by_id_near(root, "in"),
            Some(by_id(&doc, "in"))
        );
        assert_ne!(doc.get_element_by_id_near(root, "host"), Some(host));
        assert_eq!(doc.get_element_by_id_near(root, "after"), None);
        assert_eq!(doc.query_selector_all("b").unwrap().len(), 1);
        assert_eq!(doc.query_selector_all_in(host, "b").unwrap().len(), 1);
        assert_eq!(doc.query_selector_all_in(root, "b").unwrap().len(), 2);
        assert_eq!(doc.nodes[host].text_content(), "");
        assert_eq!(
            doc.nodes[host].outer_html(),
            "<div id=\"host\"><b id=\"light\" /></div>"
        );
    }

    #[cfg(feature = "svg")]
    #[test]
    fn a_reference_in_a_shadow_tree_is_to_that_tree() {
        const SVG: &str = "<svg width=20 height=20><use href=#shape /></svg>";
        let doc = page(&format!(
            "<svg width=0 height=0><rect id=shape width=5 height=5 /></svg>
             <div id=host></div>
             <x-shadow>{SVG}<svg width=0 height=0><rect id=shape width=9 height=9 /></svg></x-shadow>"
        ));
        let root = doc.nodes[by_id(&doc, "host")].shadow_root().unwrap();
        let near = doc.get_element_by_id_near(root, "shape").unwrap();
        let width = |id: NodeId| doc.nodes[id].attr(local_name!("width")).unwrap().to_owned();
        assert_eq!(width(near), "9");
        assert_eq!(width(doc.get_element_by_id("shape").unwrap()), "5");
    }

    #[test]
    fn focus_within_goes_with_the_slot() {
        let mut doc = page(
            "<style>:focus-within { z-index: 1 }</style><div id=host><input id=field></div>
             <x-shadow><style>#wrap:focus-within { z-index: 2 }</style><div id=wrap><slot></slot></div><slot name=b></slot></x-shadow>",
        );
        let (field, wrap, host) = (
            by_id(&doc, "field"),
            by_id(&doc, "wrap"),
            by_id(&doc, "host"),
        );
        doc.set_focus_to(field);
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(wrap, "z-index"), "2");
        assert_eq!(doc.resolved_style_value(host, "z-index"), "1");
        doc.mutate().set_attribute(field, qual_name!("slot"), "b");
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(wrap, "z-index"), "auto");
        assert_eq!(doc.resolved_style_value(host, "z-index"), "1");
    }

    #[test]
    fn a_new_slot_is_told_of_fallback_content_that_comes_and_goes() {
        let mut doc = page("<div id=host></div><x-shadow><p id=p></p></x-shadow>");
        doc.update_slots();
        doc.take_slot_changes();
        let root = doc.nodes[by_id(&doc, "p")].dom_parent().unwrap();
        let slot_with = |doc: &mut BaseDocument, contents: &[NodeId]| {
            let mut m = doc.mutate();
            let slot = m.create_element(qual_name!("slot", html), vec![]);
            m.append_children(slot, contents);
            m.append_children(root, &[slot]);
            slot
        };
        let text = doc.mutate().create_text_node("x");
        let slot = slot_with(&mut doc, &[]);
        doc.mutate().append_children(slot, &[text]);
        assert_eq!(doc.take_slot_changes(), [slot], "in the tree already");
        let text = doc.mutate().create_text_node("x");
        let slot = slot_with(&mut doc, &[text]);
        doc.update_slots();
        assert!(doc.take_slot_changes().is_empty(), "it came with it");
        let comment = doc.mutate().create_comment_node("c");
        doc.mutate().append_children(slot, &[comment]);
        assert!(doc.take_slot_changes().is_empty(), "no slot shows it");
        doc.mutate().remove_node(text);
        assert_eq!(doc.take_slot_changes(), [slot]);
    }

    #[test]
    fn a_slot_is_told_of_nodes_that_only_passed_through() {
        let mut doc = page(
            "<div id=host><p id=a slot=x>A</p></div><x-shadow><slot id=x name=x></slot><slot id=y name=y></slot></x-shadow>
             <div id=away></div>",
        );
        let [host, a, x, y, away] = ["host", "a", "x", "y", "away"].map(|id| by_id(&doc, id));
        let told = |doc: &mut BaseDocument| {
            doc.update_slots();
            let mut slots = doc.take_slot_changes();
            slots.sort_by_key(|slot| slot.as_u64());
            slots
        };
        told(&mut doc);
        doc.mutate().append_children(away, &[a]);
        doc.mutate().append_children(host, &[a]);
        assert_eq!(told(&mut doc), [x], "it left and came back");

        doc.mutate().append_children(host, &[a]);
        doc.mutate().set_attribute(a, qual_name!("slot"), "y");
        doc.mutate().set_attribute(a, qual_name!("slot"), "none");
        assert_eq!(told(&mut doc), [x, y]);

        doc.mutate().set_attribute(a, qual_name!("slot"), "y");
        doc.mutate().set_attribute(y, qual_name!("name"), "z");
        assert_eq!(told(&mut doc), [y]);

        doc.mutate().set_attribute(y, qual_name!("name"), "y");
        doc.mutate().set_attribute(a, qual_name!("slot"), "x");
        let first = doc
            .mutate()
            .create_element(qual_name!("slot", html), Vec::new());
        doc.mutate().set_attribute(first, qual_name!("name"), "x");
        doc.mutate().insert_nodes_before(x, &[first]);
        let taken = told(&mut doc);
        assert!(
            taken.contains(&first) && taken.contains(&x),
            "another slot took it"
        );
        doc.mutate().remove_and_drop_node(first);
        assert!(told(&mut doc).contains(&x), "and gave it back");

        doc.mutate().remove_node(x);
        assert_eq!(told(&mut doc), [x], "the slot is gone itself");
        settle(&mut doc);
    }

    #[test]
    fn a_host_loses_the_focus_that_is_moved_out_of_it() {
        let mut doc = page(
            "<style>:focus { z-index: 1 }</style><div id=host></div><x-shadow><input id=field></x-shadow>
             <div id=other></div><x-shadow><p id=in></p></x-shadow>",
        );
        let [field, host, other, inside] =
            ["field", "host", "other", "in"].map(|id| by_id(&doc, id));
        doc.set_focus_to(field);
        doc.mutate().append_children(inside, &[field]);
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(host, "z-index"), "auto");
        assert_eq!(doc.resolved_style_value(other, "z-index"), "1");
        doc.mutate().remove_node(field);
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(other, "z-index"), "auto");
    }

    #[test]
    fn a_host_has_the_focus_of_what_is_in_its_shadow_tree() {
        let mut doc = page(
            "<style>:focus { z-index: 1 } :focus-visible { z-index: 2 }</style><div id=host><input id=light></div>
             <x-shadow><input id=field><slot></slot></x-shadow>",
        );
        let (field, host) = (by_id(&doc, "field"), by_id(&doc, "host"));
        let light = by_id(&doc, "light");
        doc.set_focus_to(field);
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(host, "z-index"), "1");
        doc.set_focus_to(light);
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(host, "z-index"), "auto");
        doc.set_focus_to(field);
        doc.clear_focus();
        settle(&mut doc);
        assert_eq!(doc.resolved_style_value(host, "z-index"), "auto");
    }

    #[test]
    fn the_shadow_tree_of_a_replaced_element_is_laid_out_in_its_content_box() {
        let doc = page(
            "<style>#v { width: 200px; height: 100px; padding: 5px; border: 1px solid }</style>
             <video id=v><p id=fallback>no video</p></video>
             <x-shadow><div style='position: relative; z-index: 0; height: 100%'><b id=bar style='position: absolute; inset: auto 0 0; height: 20px'></b></div></x-shadow>
             <audio id=a controls style='display: block'>no audio</audio>
             <x-shadow><div style='height: 100%'><b id=play style='display: block; height: 50%'></b></div></x-shadow>
             <input id=d type=color style='display: block; margin: 0; padding: 0; border: 0; width: 60px; height: 30px'>
             <x-shadow><i id=part style='display: block; height: 10px'></i></x-shadow>
             <audio id=silent>nothing</audio>",
        );
        assert_eq!(rect(&doc, "v"), [0.0, 0.0, 212.0, 112.0]);
        assert_eq!(rect(&doc, "bar"), [6.0, 86.0, 200.0, 20.0]);
        assert_eq!(rect(&doc, "a")[2..], [300.0, 54.0]);
        assert_eq!(rect(&doc, "play")[2..], [300.0, 27.0]);
        assert_eq!(rect(&doc, "part")[2..], [60.0, 10.0]);
        assert_eq!(
            (at(&doc, 100.0, 95.0), at(&doc, 100.0, 40.0)),
            ("bar".into(), String::new())
        );
        assert_eq!(rect(&doc, "silent")[2..], [0.0, 0.0]);
    }

    #[test]
    fn heights_in_the_shadow_tree_of_a_replaced_element_are_parts_of_its_height() {
        let doc = page(
            "<div style='height: 300px; line-height: 0'>
             <video id=v style='width: 200px; height: 100px'></video>
             <x-shadow><div id=all style='height: 100%'><b id=half style='display: block; height: 50%'></b></div></x-shadow>
             </div>",
        );
        assert_eq!(rect(&doc, "v")[2..], [200.0, 100.0]);
        assert_eq!(rect(&doc, "all")[2..], [200.0, 100.0]);
        assert_eq!(rect(&doc, "half")[2..], [200.0, 50.0]);
    }

    #[test]
    fn a_large_host_is_slotted_and_emptied_quickly() {
        let mut doc = page("<div id=host></div><x-shadow><slot></slot></x-shadow>");
        let host = by_id(&doc, "host");
        let mut m = doc.mutate();
        let items: Vec<NodeId> = (0..5000)
            .map(|_| m.create_element(qual_name!("i", html), vec![]))
            .collect();
        for &item in &items {
            m.append_children(host, &[item]);
        }
        drop(m);
        settle(&mut doc);
        assert!(items.iter().all(|&item| doc.nodes[item].parent.is_some()));
        doc.mutate().remove_and_drop_all_children(host);
        settle(&mut doc);
        assert_eq!(doc.nodes[host].dom_children().len(), 0);
    }
}
