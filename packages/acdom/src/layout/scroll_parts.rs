//! acrender: the boxes that go with a scroll container (css-overflow-5): its
//! `::scroll-marker-group`, its four `::scroll-button()`s, and the `::scroll-marker`s of what is in
//! it, which are in the group.
//!
//! The group and the buttons are boxes beside the one of the container, not in it: the page's tree
//! does not have them, and [`Node::box_children`] gives the children of a node with them. Those of
//! the root element, which scrolls the viewport, are in it, before and after all that it has.
//!
//! What there is of them follows from styles, `overflow` and where the elements are, so a resolve
//! looks at all of them again ([`BaseDocument::resolve_scroll_parts`]) when one of those changed,
//! before the boxes are built. What belongs to what is as in Chrome 159.
use crate::maps::{HashMap, HashSet};

use acss::properties::Affects;
use acss::properties::keywords::{Overlay, Position};
use acss::values::display::Display;
use acss::{Pseudo, ScrollSide};
use thin_vec::ThinVec;

use super::construct::{DUMMY_NAME, create_generated, sync_pieces};
use super::damage::ALL_DAMAGE;
use crate::generated::Piece;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, ElementData, Node, NodeData, NodeTree};

/// The boxes of an element
#[derive(Default)]
struct Parts {
    group: Option<NodeId>,
    /// Whether the group comes after the element's box
    after: bool,
    marker: Option<NodeId>,
    /// In the order of [`ScrollSide::ALL`]
    buttons: [Option<NodeId>; 4],
}

impl Parts {
    fn slot(&mut self, pseudo: Pseudo) -> Option<&mut Option<NodeId>> {
        match pseudo {
            Pseudo::ScrollMarkerGroup => Some(&mut self.group),
            Pseudo::ScrollMarker => Some(&mut self.marker),
            Pseudo::ScrollButton(side) => self.buttons.get_mut(place(side)?),
            _ => None,
        }
    }

    fn get(&self, pseudo: Pseudo) -> Option<NodeId> {
        match pseudo {
            Pseudo::ScrollMarkerGroup => self.group,
            Pseudo::ScrollMarker => self.marker,
            Pseudo::ScrollButton(side) => *self.buttons.get(place(side)?)?,
            _ => None,
        }
    }

    fn is_empty(&self) -> bool {
        all().all(|pseudo| self.get(pseudo).is_none())
    }

    /// Those before the element's box and those after it
    fn beside(&self) -> [Vec<NodeId>; 2] {
        let buttons = self.buttons.iter().flatten().copied();
        match self.after {
            true => [Vec::new(), buttons.chain(self.group).collect()],
            false => [self.group.into_iter().collect(), buttons.collect()],
        }
    }
}

/// Where the button of `side` is among those of [`ScrollSide::ALL`]
fn place(side: ScrollSide) -> Option<usize> {
    ScrollSide::ALL.into_iter().position(|at| at == side)
}

/// What a box is out of the flow of, on the way out of the elements it is in
#[derive(Clone, Copy, PartialEq, Eq)]
enum Leaves {
    Nothing,
    Flow,
    /// As a fixed box does
    Positioned,
    /// As one in the top layer does
    Everything,
}

impl Leaves {
    /// That and what `node` itself leaves
    fn with(self, node: &Node) -> Leaves {
        let Some(style) = node
            .style()
            .filter(|style| *style.groups.display() != Display::Contents)
        else {
            return self;
        };
        if *style.groups.overlay() == Overlay::Auto {
            return Leaves::Everything;
        }
        match (self, *style.groups.position()) {
            (Leaves::Nothing, Position::Absolute) => Leaves::Flow,
            (Leaves::Nothing, Position::Fixed) => Leaves::Positioned,
            _ => self,
        }
    }
}

impl Node {
    fn contains_what_leaves(&self, leaves: Leaves) -> bool {
        let Some(style) = self
            .style()
            .filter(|style| *style.groups.display() != Display::Contents)
        else {
            return leaves == Leaves::Nothing;
        };
        let claims = match self.is_non_atomic_inline() {
            true => acss_taffy::convert::inline_containing_block_claims(style),
            false => acss_taffy::convert::containing_block_claims(style),
        };
        match leaves {
            Leaves::Nothing => true,
            Leaves::Flow => claims.absolute,
            Leaves::Positioned => claims.fixed,
            Leaves::Everything => false,
        }
    }
}

const SCROLL_BUTTON: &str = "scroll-button(";

#[derive(Default)]
pub(crate) struct ScrollParts {
    /// The elements acss has a style for one of these pseudo-elements of
    styled: HashSet<NodeId>,
    parts: HashMap<NodeId, Parts>,
    /// Of which element's pseudo-elements each box is
    owners: HashMap<NodeId, (NodeId, Pseudo)>,
    /// Whether what there is may be something else now
    dirty: bool,
}

impl ScrollParts {
    pub(crate) fn is_styled(&self, element: NodeId) -> bool {
        self.styled.contains(&element)
    }
}

/// Those that have what `content` says in them
pub(crate) fn with_content() -> impl Iterator<Item = Pseudo> {
    let buttons = ScrollSide::ALL.into_iter().map(Pseudo::ScrollButton);
    std::iter::once(Pseudo::ScrollMarker).chain(buttons)
}

fn all() -> impl Iterator<Item = Pseudo> {
    std::iter::once(Pseudo::ScrollMarkerGroup).chain(with_content())
}

/// Whether `pseudo` is one of those that have boxes here
pub(crate) fn is_scroll_part(pseudo: Pseudo) -> bool {
    matches!(
        pseudo,
        Pseudo::ScrollMarkerGroup | Pseudo::ScrollMarker | Pseudo::ScrollButton(_)
    )
}

impl NodeTree {
    pub(crate) fn has_scroll_parts(&self) -> bool {
        !self.scroll_parts.parts.is_empty()
    }

    /// The boxes before and after the one of `child`, among those of its parent
    pub(crate) fn scroll_parts_beside(&self, child: NodeId) -> [Vec<NodeId>; 2] {
        match self.scroll_parts.parts.get(&child) {
            Some(parts) if !self.is_root_element(child) => parts.beside(),
            _ => Default::default(),
        }
    }

    /// Those before and after all that is in `node`: the root element has its own in it
    pub(crate) fn beside_all_in(&self, node: NodeId) -> [Vec<NodeId>; 2] {
        match self.scroll_parts.parts.get(&node) {
            Some(parts) if self.is_root_element(node) => parts.beside(),
            _ => Default::default(),
        }
    }

    /// The child of `parent` that box `part` is beside, or none when it is before or after all of
    /// them, and whether it comes after that; none when it is no such box
    pub(crate) fn scroll_part_beside(
        &self,
        parent: NodeId,
        part: NodeId,
    ) -> Option<(Option<NodeId>, bool)> {
        let (element, pseudo) = self.scroll_part(part)?;
        if pseudo == Pseudo::ScrollMarker {
            return None;
        }
        let parts = self.scroll_parts.parts.get(&element)?;
        let after = pseudo != Pseudo::ScrollMarkerGroup || parts.after;
        Some(((element != parent).then_some(element), after))
    }

    /// Whether acss has a style for one of these pseudo-elements of `element`
    pub(crate) fn may_have_scroll_parts(&self, element: NodeId) -> bool {
        self.scroll_parts.styled.contains(&element)
    }

    fn is_root_element(&self, id: NodeId) -> bool {
        let parent = self.get(id).and_then(|node| node.parent);
        let parent = parent.and_then(|parent| self.get(parent));
        parent.is_some_and(|parent| matches!(parent.data, NodeData::Document(_)))
    }

    /// Of which element, and which of its pseudo-elements, `id` is the box, when that is one that
    /// goes with a scroll container
    pub fn scroll_part(&self, id: NodeId) -> Option<(NodeId, Pseudo)> {
        self.scroll_parts.owners.get(&id).copied()
    }
}

impl BaseDocument {
    /// See [`NodeTree::scroll_part`]
    pub fn scroll_part(&self, id: NodeId) -> Option<(NodeId, Pseudo)> {
        self.nodes.scroll_part(id)
    }

    /// The box of a pseudo-element of `element` that goes with a scroll container
    pub fn scroll_part_of(&self, element: NodeId, pseudo: Pseudo) -> Option<NodeId> {
        self.nodes.scroll_parts.parts.get(&element)?.get(pseudo)
    }

    /// Whether a page has any of these boxes
    pub fn has_scroll_parts(&self) -> bool {
        !self.nodes.scroll_parts.parts.is_empty()
    }

    /// The elements whose markers are in the group of `scroller`, in order
    pub fn marked_in(&self, scroller: NodeId) -> Vec<NodeId> {
        let group = self.scroll_part_of(scroller, Pseudo::ScrollMarkerGroup);
        let markers = group.and_then(|group| self.nodes.get(group));
        let markers = markers.map_or(&[][..], |group| &group.children);
        let owner = |marker: &NodeId| Some(self.scroll_part(*marker)?.0);
        markers.iter().filter_map(owner).collect()
    }

    /// The buttons there are, by their element and their side
    pub(crate) fn scroll_buttons(&self) -> impl Iterator<Item = (NodeId, ScrollSide)> + '_ {
        let owners = self.nodes.scroll_parts.owners.values();
        owners.filter_map(|&(element, pseudo)| match pseudo {
            Pseudo::ScrollButton(side) => Some((element, side)),
            _ => None,
        })
    }

    /// Whether `element` has any of its buttons
    pub fn has_scroll_buttons(&self, element: NodeId) -> bool {
        let parts = self.nodes.scroll_parts.parts.get(&element);
        parts.is_some_and(|parts| parts.buttons.iter().any(Option::is_some))
    }

    /// The elements with a group of markers
    pub fn marker_groups(&self) -> Vec<NodeId> {
        let parts = self.nodes.scroll_parts.parts.iter();
        let mut found: Vec<NodeId> = parts
            .filter(|(_, parts)| parts.group.is_some())
            .map(|(&element, _)| element)
            .collect();
        found.sort();
        found
    }

    /// What acss has of these pseudo-elements of `element` may be something else
    pub(crate) fn note_scroll_parts(&mut self, element: NodeId) {
        let styled = {
            let engine = self.acss.engine.borrow();
            let id = crate::acss_sync::id(element);
            all().any(|pseudo| engine.pseudo_style(id, pseudo).is_some())
        };
        let parts = &mut self.nodes.scroll_parts;
        let was_styled = match styled {
            true => !parts.styled.insert(element),
            false => parts.styled.remove(&element),
        };
        parts.dirty |= styled || was_styled;
    }

    /// The style of `pseudo` of `element` is another
    pub(crate) fn scroll_part_restyled(
        &mut self,
        element: NodeId,
        pseudo: Pseudo,
        impact: Affects,
    ) {
        let part = self.scroll_part_of(element, pseudo);
        if part.is_none() || impact == Affects::Rebuild {
            self.note_scroll_parts(element);
        }
        if let Some(part) = part {
            self.acss_restyle_box(part, impact);
            self.acss_refresh_anonymous_blocks(part, impact);
            if pseudo == Pseudo::ScrollMarkerGroup {
                for marker in self.nodes[part].children.clone() {
                    self.acss_refresh_box(marker);
                }
            }
        }
    }

    /// The style of an element itself is another, which may make it a scroll container or none, show
    /// or hide what is in it, or move that with something else
    pub(crate) fn note_scroll_parts_restyled(&mut self, impact: Affects) {
        let parts = &mut self.nodes.scroll_parts;
        // (one that is positioned now, or transformed, is what more of the page scrolls with)
        parts.dirty |= match impact {
            Affects::Nothing | Affects::Repaint => false,
            _ => !parts.styled.is_empty(),
        };
    }

    /// `element` came into the document, left it or is in another place
    pub(crate) fn note_scroll_parts_moved(&mut self, element: NodeId) {
        let parts = &mut self.nodes.scroll_parts;
        parts.dirty |= parts.styled.contains(&element);
    }

    /// Something changed that all of them may depend on
    pub(crate) fn note_all_scroll_parts(&mut self) {
        let parts = &mut self.nodes.scroll_parts;
        parts.dirty |= !parts.styled.is_empty();
    }

    /// Whether the user can scroll what is in the box of `element`: what these are for
    pub(crate) fn is_scroll_container_of_parts(&self, element: NodeId) -> bool {
        let Some(node) = self.nodes.get(element) else {
            return false;
        };
        let has_box = node
            .display_style()
            .is_some_and(|display| !display.is_none() && !display.is_contents());
        has_box && (self.nodes.is_root_element(element) || node.is_scroll_container())
    }

    /// What is in the box of `pseudo` of `element`, when there is one
    fn wanted_part(&self, (element, pseudo): (NodeId, Pseudo)) -> Option<Vec<Piece>> {
        let style = {
            let engine = self.acss.engine.borrow();
            engine.pseudo_style(crate::acss_sync::id(element), pseudo)?
        };
        if style.is_display_none() {
            return None;
        }
        match pseudo {
            Pseudo::ScrollMarkerGroup => Some(Vec::new()),
            _ => self.content_pieces(element, pseudo, &style),
        }
    }

    /// The pseudo-element of `element` that `name` (`::before`) is, by the axes of its writing for
    /// one that names a side
    pub fn pseudo_named(&self, element: NodeId, name: &str) -> Option<Pseudo> {
        let Some(side) = name.strip_prefix("::").and_then(|name| {
            let (start, rest) = name.split_at_checked(SCROLL_BUTTON.len())?;
            let side = start.eq_ignore_ascii_case(SCROLL_BUTTON).then_some(rest)?;
            side.strip_suffix(')')
        }) else {
            return Pseudo::parse(name);
        };
        let axes = self.nodes.get(element)?.style()?.writing_axes();
        ScrollSide::read(side.trim_ascii(), axes).map(Pseudo::ScrollButton)
    }

    /// Whether there is a group that the marker of `element` would be in
    pub(crate) fn may_have_marker(&self, element: NodeId) -> bool {
        self.group_around(element).is_some()
    }

    /// The group of the closest element with one that `element` scrolls in: one that is around its
    /// containing block or is that. As in Chrome, nothing whose containing block is the page itself
    /// is in the group of the root element
    fn group_around(&self, element: NodeId) -> Option<NodeId> {
        let mut at = self.nodes.get(element)?;
        let mut leaves = Leaves::Nothing;
        loop {
            leaves = leaves.with(at);
            at = self.nodes.get(at.parent?)?;
            if at.contains_what_leaves(leaves) {
                leaves = Leaves::Nothing;
            }
            let group = self.scroll_part_of(at.id, Pseudo::ScrollMarkerGroup);
            if leaves == Leaves::Nothing && group.is_some() {
                return group;
            }
        }
    }

    /// Makes the boxes there are to be now, before the boxes of the page are built
    pub(crate) fn resolve_scroll_parts(&mut self) {
        if !std::mem::take(&mut self.nodes.scroll_parts.dirty) {
            return;
        }
        let mut styled = std::mem::take(&mut self.nodes.scroll_parts.styled);
        styled.retain(|&element| self.nodes.contains_key(element));
        let shown = |&element: &NodeId| {
            let node = &self.nodes[element];
            node.flags.is_in_document() && node.style().is_some()
        };
        let mut elements: Vec<NodeId> = styled.iter().copied().filter(shown).collect();
        elements.sort_by(|a, b| self.compare_document_order(*a, *b));
        self.nodes.scroll_parts.styled = styled;

        // what is beside the containers first: the groups say which markers there are
        let owners = &self.nodes.scroll_parts.owners;
        let mut old_markers = HashSet::default();
        let mut old_others = HashSet::default();
        for (&part, &(_, pseudo)) in owners {
            match pseudo {
                Pseudo::ScrollMarker => old_markers.insert(part),
                _ => old_others.insert(part),
            };
        }
        for &element in &elements {
            for part in self.put_parts_beside(element) {
                old_others.remove(&part);
            }
        }
        for part in old_others {
            self.drop_part(part);
        }
        let groups = self.nodes.scroll_parts.parts.values();
        let mut markers: HashMap<NodeId, ThinVec<NodeId>> = groups
            .filter_map(|parts| Some((parts.group?, ThinVec::new())))
            .collect();
        for &element in &elements {
            let group = self.group_around(element);
            let of = (element, Pseudo::ScrollMarker);
            let pieces = group.and_then(|_| self.wanted_part(of));
            if let Some((group, pieces)) = group.zip(pieces) {
                let marker = self.put_part(of, group, &pieces);
                // (what the group is may make another box of it)
                self.acss_refresh_box(marker);
                old_markers.remove(&marker);
                markers.entry(group).or_default().push(marker);
            }
        }
        for marker in old_markers {
            self.drop_part(marker);
        }
        for (group, markers) in markers {
            let node = &mut self.nodes[group];
            if node.children != markers {
                node.children = markers;
                node.insert_damage(ALL_DAMAGE);
            }
        }
        let parts = &mut self.nodes.scroll_parts.parts;
        parts.retain(|_, parts| !parts.is_empty());
    }

    /// Makes the group of `element`, when it is a scroll container, and its buttons, which are there
    /// for any that is shown: they do nothing where there is nothing to scroll
    fn put_parts_beside(&mut self, element: NodeId) -> Vec<NodeId> {
        let style = self.nodes[element].style();
        if style.is_none_or(|style| style.is_display_none()) {
            return Vec::new();
        }
        let has_group = self.is_scroll_container_of_parts(element);
        let parent = match self.nodes.is_root_element(element) {
            true => Some(element),
            false => self.nodes[element].parent,
        };
        let Some(parent) = parent else {
            return Vec::new();
        };
        let style = self.nodes[element].style();
        let group_after = style
            .filter(|_| has_group)
            .and_then(|style| style.groups.scroll_marker_group().after);
        let mut put = Vec::new();
        for pseudo in all().filter(|&pseudo| pseudo != Pseudo::ScrollMarker) {
            if pseudo == Pseudo::ScrollMarkerGroup && group_after.is_none() {
                continue;
            }
            if let Some(pieces) = self.wanted_part((element, pseudo)) {
                put.push(self.put_part((element, pseudo), parent, &pieces));
            }
        }
        let after = group_after == Some(true);
        if let Some(parts) = self.nodes.scroll_parts.parts.get_mut(&element)
            && std::mem::replace(&mut parts.after, after) != after
        {
            self.nodes[parent].insert_damage(ALL_DAMAGE);
        }
        put
    }

    /// The box of a pseudo-element, which is made when there is none, in `parent` with `pieces` in it
    fn put_part(
        &mut self,
        (element, pseudo): (NodeId, Pseudo),
        parent: NodeId,
        pieces: &[Piece],
    ) -> NodeId {
        let part = match self.scroll_part_of(element, pseudo) {
            Some(part) => part,
            None => {
                let data = ElementData::new(DUMMY_NAME, Vec::new());
                let part = create_generated(self, parent, data);
                let parts = &mut self.nodes.scroll_parts;
                parts.owners.insert(part, (element, pseudo));
                let of = parts.parts.entry(element).or_default();
                if let Some(slot) = of.slot(pseudo) {
                    *slot = Some(part);
                }
                self.nodes[parent].insert_damage(ALL_DAMAGE);
                self.acss_refresh_box(part);
                self.pending_style_image_nodes.push(part);
                part
            }
        };
        if self.nodes[part].parent != Some(parent) {
            self.nodes[part].parent = Some(parent);
            self.nodes[part].layout_parent.set(Some(parent));
            self.nodes[parent].insert_damage(ALL_DAMAGE);
        }
        if pseudo != Pseudo::ScrollMarkerGroup && sync_pieces(self, part, pieces) {
            self.nodes[part].insert_damage(ALL_DAMAGE);
        }
        part
    }

    fn drop_part(&mut self, part: NodeId) {
        self.scroll_part_goes(part);
        let parts = &mut self.nodes.scroll_parts;
        let Some((element, pseudo)) = parts.owners.remove(&part) else {
            return;
        };
        if let Some(slot) = (parts.parts.get_mut(&element)).and_then(|of| of.slot(pseudo)) {
            *slot = None;
        }
        let Some(node) = self.nodes.get_mut(part) else {
            return;
        };
        if pseudo == Pseudo::ScrollMarkerGroup {
            // the markers in it may be in another group now
            node.children.clear();
        }
        let parent = node.parent.take();
        if let Some(parent) = parent.and_then(|parent| self.nodes.get_mut(parent)) {
            parent.insert_damage(ALL_DAMAGE);
        }
        self.remove_and_drop_pe(part);
    }
}

#[cfg(test)]
mod tests;
