//! acrender: acss's computed styles on the boxes ([`Node::style`](crate::node::Node::style)).
//!
//! After acss restyles, every box its change list names gets its new style; the boxes blitz makes
//! itself (anonymous blocks, `::before` / `::after` boxes) get theirs when they are made and when
//! the style they inherit from changes. A style equal to the one a box already has keeps the old
//! `Arc`, so `Arc::ptr_eq` still means "unchanged" to the paint caches.

use std::sync::Arc;

use acss::ComputedStyle;
use acss::values::calc::ComputedLp;
use acss::values::content::ContentOf;
use acss::values::display::{Display, Inside, Internal, Outside};
use acss::values::length::SizeOf;
use acss::values::svg::BaselineShiftOf;

use acss::properties::Affects;
use acss::properties::keywords::Float;

use super::id;
use crate::BaseDocument;
use crate::layout::damage::{ALL_DAMAGE, style_damage};
use crate::layout::scroll_parts::is_scroll_part;
use crate::node::{InputPart, MissingImage, Node, NodeData, NodeFlags};
use crate::traits::node_id::NodeId;

/// What kind of box a node is to acss
enum BoxKind {
    Element,
    Pseudo(NodeId, acss::Pseudo),
    /// What an input draws in itself (`ElementData::input_part`)
    InputPart(NodeId, InputPart),
    /// The `::backdrop` of an element in the top layer
    Backdrop(NodeId),
    /// The `::marker` of a list item
    Marker(NodeId),
    /// The `::first-letter` of a block, in the node (`layout::first_letter`)
    FirstLetter(NodeId, NodeId),
    Anonymous(NodeId),
    /// A part of a scrollbar that the page styles (`styled_bars`)
    BarPart,
    Unstyled,
}

fn box_kind(doc: &BaseDocument, node: &Node) -> BoxKind {
    match &node.data {
        NodeData::Element(_) => BoxKind::Element,
        NodeData::AnonymousBlock(_) => {
            let Some(parent_id) = node.parent else {
                return BoxKind::Unstyled;
            };
            if doc.nodes.styled_bars.is_part(node.id) {
                return BoxKind::BarPart;
            }
            if let Some((element, pseudo)) = doc.nodes.scroll_part(node.id) {
                return BoxKind::Pseudo(element, pseudo);
            }
            let parent = doc.nodes.get(parent_id).and_then(|p| p.element_data());
            if parent.is_some_and(|p| p.backdrop == Some(node.id)) {
                return BoxKind::Backdrop(parent_id);
            }
            if parent.is_some_and(|p| p.marker == Some(node.id)) {
                return BoxKind::Marker(parent_id);
            }
            let (before, pseudo) = match parent {
                Some(p) if p.before == Some(node.id) => (true, acss::Pseudo::Before),
                Some(p) if p.after == Some(node.id) => (false, acss::Pseudo::After),
                _ => {
                    return match doc.nodes.first_letters.block_of(node.id) {
                        Some(block) => BoxKind::FirstLetter(block, parent_id),
                        None => BoxKind::Anonymous(parent_id),
                    };
                }
            };
            match parent.and_then(|p| p.input_part(before)) {
                Some((part, _)) => BoxKind::InputPart(parent_id, part),
                None => BoxKind::Pseudo(parent_id, pseudo),
            }
        }
        _ => BoxKind::Unstyled,
    }
}

impl BaseDocument {
    /// The element, or the pseudo-element of one, whose style box `node` has; none for one that has
    /// another
    pub(crate) fn styled_as(&self, node: &Node) -> Option<(NodeId, Option<acss::Pseudo>)> {
        match box_kind(self, node) {
            BoxKind::Element => Some((node.id, None)),
            BoxKind::Pseudo(element, pseudo) => Some((element, Some(pseudo))),
            BoxKind::Backdrop(element) => Some((element, Some(acss::Pseudo::Backdrop))),
            BoxKind::Marker(element) => Some((element, Some(acss::Pseudo::Marker))),
            _ => None,
        }
    }

    /// The `style` of a `::scroll-marker` for its box, by the group it is in, which acss does not know
    /// (nor does `getComputedStyle` tell, in Chrome): it is a flex or grid item in one that is such a
    /// container, and what its element inherits of being inert is not for it but what the group does
    fn marker_in_group(&self, marker: &Node, mut style: Arc<ComputedStyle>) -> Arc<ComputedStyle> {
        let group = marker.parent.and_then(|group| self.nodes.get(group));
        let of_items = group
            .and_then(Node::display_style)
            .is_some_and(|display| display.inside().holds_items());
        let display = style.groups.display().blockified(false);
        if of_items && display != *style.groups.display() {
            Arc::make_mut(&mut Arc::make_mut(&mut style).groups.flow).display = display;
        }
        let element = self.scroll_part(marker.id);
        let element = element.and_then(|(element, _)| self.nodes.get(element));
        let interactivity = |node: Option<&Node>| Some(*node?.style()?.groups.interactivity());
        let own = *style.groups.interactivity();
        if let Some(of_group) = interactivity(group)
            && interactivity(element) == Some(own)
            && of_group != own
        {
            let groups = &mut Arc::make_mut(&mut style).groups;
            Arc::make_mut(&mut groups.inherited_ui).interactivity = of_group;
        }
        style
    }

    /// The style acss gives box `node_id` now
    fn acss_box_style(&mut self, node_id: NodeId) -> Option<Arc<ComputedStyle>> {
        let node = self.nodes.get(node_id)?;
        match box_kind(self, node) {
            BoxKind::Element => self.acss.engine.borrow().style(id(node_id)),
            BoxKind::Pseudo(element, pseudo) => {
                let style = self.acss.engine.borrow().pseudo_style(id(element), pseudo);
                match pseudo {
                    acss::Pseudo::ScrollMarker => {
                        style.map(|style| self.marker_in_group(node, style))
                    }
                    _ => style,
                }
            }
            BoxKind::InputPart(input, InputPart::Label) => {
                let parent = self.nodes.get(input)?.style()?.clone();
                let engine = self.acss.engine.get_mut();
                engine.anonymous_style(&parent, Display::INLINE)
            }
            BoxKind::InputPart(image, InputPart::Icon) => {
                let parent = self.nodes.get(image)?.style()?.clone();
                let engine = self.acss.engine.get_mut();
                // a layout without floats has it in the line
                let floats = cfg!(feature = "floats");
                let display = match floats {
                    true => Display::BLOCK,
                    false => Display::INLINE_BLOCK,
                };
                let mut style = engine.anonymous_style(&parent, display)?;
                let groups = &mut Arc::make_mut(&mut style).groups;
                let side = SizeOf::Lp(ComputedLp::Px(MissingImage::ICON as f32));
                let size = Arc::make_mut(&mut groups.size);
                (size.width, size.height) = (side.clone(), side);
                match floats {
                    true => Arc::make_mut(&mut groups.flow).float = Float::InlineStart,
                    false => {
                        Arc::make_mut(&mut groups.svg).baseline_shift = BaselineShiftOf::Top;
                    }
                }
                Some(style)
            }
            BoxKind::InputPart(input, InputPart::FileButton) => {
                self.nodes.get(input)?.style()?;
                self.acss.engine.borrow_mut().pseudo_style_of(
                    &super::Facts(self),
                    id(input),
                    acss::Pseudo::FileSelectorButton,
                )
            }
            BoxKind::Backdrop(element) => self.acss_backdrop_style(element),
            BoxKind::Marker(item) => {
                let engine = self.acss.engine.get_mut();
                if let Some(style) = engine.pseudo_style(id(item), acss::Pseudo::Marker) {
                    return Some(style);
                }
                let parent = self.nodes.get(item)?.style()?.clone();
                engine.anonymous_style(&parent, Display::INLINE)
            }
            BoxKind::FirstLetter(block, inside) => {
                let pseudo = acss::Pseudo::FirstLetter;
                let in_line = self.first_letter_in_line(block, inside);
                let style = if in_line.is_some() {
                    in_line
                } else if block == inside {
                    self.acss.engine.borrow().pseudo_style(id(block), pseudo)
                } else {
                    let parent = self.nodes.get(inside)?.style()?.clone();
                    let mut engine = self.acss.engine.borrow_mut();
                    engine.pseudo_style_in(&super::Facts(self), id(block), pseudo, &parent)
                };
                Some(self.first_letter_style((node_id, inside), style?))
            }
            BoxKind::Anonymous(owner) => {
                let display = if node.flags.is_anonymous_table() {
                    Display::Pair {
                        outside: Outside::Block,
                        inside: Inside::Table,
                        list_item: false,
                    }
                } else if node.flags.contains(NodeFlags::IS_ANONYMOUS_TABLE_ROW) {
                    Display::Internal(Internal::TableRow)
                } else if node.flags.contains(NodeFlags::IS_ANONYMOUS_TABLE_CELL) {
                    Display::Internal(Internal::TableCell)
                } else if node.is_generated_image() {
                    Display::INLINE
                } else {
                    Display::BLOCK
                };
                let parent = self.nodes.get(owner)?.style()?.clone();
                self.acss.engine.get_mut().anonymous_style(&parent, display)
            }
            BoxKind::BarPart => self.style_of_bar_part(node_id),
            BoxKind::Unstyled => None,
        }
    }

    /// acrender: whether the media query list `query` matches this document's device (`matchMedia`)
    pub fn media_matches(&self, query: &str) -> bool {
        self.acss.engine.borrow().media_matches(query)
    }

    /// acrender: the media query list `query` as the CSSOM writes it
    pub fn media_text(&self, query: &str) -> String {
        self.acss.engine.borrow().media_text(query)
    }

    /// acrender: `media_matches` against the viewport as it is now: device changes waiting for the
    /// next resolve (a resize, a colour scheme) are handed to acss first, as `matchMedia` sees them at once
    pub fn media_matches_now(&mut self, query: &str) -> bool {
        self.flush_pending_device_changes();
        self.media_matches(query)
    }

    /// The initial style (every property at its initial value) for this document's device
    pub(crate) fn acss_initial_style(&self) -> Arc<ComputedStyle> {
        self.acss
            .initial
            .get_or_init(|| {
                Arc::new(
                    ComputedStyle::initial(self.acss.engine.borrow().device())
                        .or_else(|| ComputedStyle::initial(&acss::Device::default()))
                        .unwrap_or_else(|| unreachable!("acss's initial values always parse")),
                )
            })
            .clone()
    }

    /// acss's style for `element`'s `::before` (`before`) or `::after`; `None` when it has none
    /// (no `content` to generate), and for the elements that have no such boxes in Chrome whatever
    /// is declared: `<br>`, `<wbr>`, and an input that is a button
    pub(crate) fn acss_pseudo_style(
        &self,
        element: NodeId,
        before: bool,
    ) -> Option<Arc<ComputedStyle>> {
        let node = &self.nodes[element];
        if node.is_line_break() || node.element_data()?.button_input_label().is_some() {
            return None;
        }
        let pseudo = if before {
            acss::Pseudo::Before
        } else {
            acss::Pseudo::After
        };
        let style = self
            .acss
            .engine
            .borrow()
            .pseudo_style(id(element), pseudo)?;
        // (acss has one for whatever declares `content`, `none` too)
        let is_none = matches!(style.groups.content(), ContentOf::None | ContentOf::Normal);
        (!is_none).then_some(style)
    }

    /// acss's style for `element`'s `::backdrop`, computed on demand; `None` when nothing styles it
    /// or the element has no box
    pub(crate) fn acss_backdrop_style(&self, element: NodeId) -> Option<Arc<ComputedStyle>> {
        let facts = super::Facts(self);
        let mut engine = self.acss.engine.borrow_mut();
        engine.style(id(element)).filter(|s| !s.is_display_none())?;
        engine.pseudo_style_of(&facts, id(element), acss::Pseudo::Backdrop)
    }

    /// Give box `node_id` the style acss has for it now, keeping the old `Arc` when equal
    pub(crate) fn acss_refresh_box(&mut self, node_id: NodeId) {
        self.acss_restyle_box(node_id, Affects::Rebuild);
    }

    /// Give box `node_id` the style acss has for it now and the damage the change requires (with
    /// acss's `impact` for it, `Affects::Rebuild` when not known); queues the box's background and
    /// mask images for a flush when they changed
    pub(crate) fn acss_restyle_box(&mut self, node_id: NodeId, impact: Affects) {
        let new = self.acss_box_style(node_id);
        self.acss_give_style(node_id, new, impact);
    }

    /// The same with the style `new` for it
    pub(crate) fn acss_put_style(&mut self, node_id: NodeId, new: Option<Arc<ComputedStyle>>) {
        self.acss_give_style(node_id, new, Affects::Rebuild);
    }

    fn acss_give_style(
        &mut self,
        node_id: NodeId,
        new: Option<Arc<ComputedStyle>>,
        impact: Affects,
    ) {
        let pseudo = matches!(
            self.nodes.get(node_id).map(|n| &n.data),
            Some(NodeData::AnonymousBlock(_))
        );
        let Some(data) = self
            .nodes
            .get_mut(node_id)
            .and_then(|n| n.element_data_mut())
        else {
            return;
        };
        // acrender: custom property maps only feed var(), whose results are in the other fields: compare what is drawn
        let drawn_same = match (&data.style, &new) {
            // (what `anchor()` gives is not in the style yet)
            (Some(old), Some(new)) => {
                Arc::ptr_eq(old, new)
                    || !old.is_anchored()
                        && !new.is_anchored()
                        && old.same_with(new, &mut |_, _| true)
            }
            (None, None) => true,
            _ => false,
        };
        let was_native = self.nodes[node_id].has_native_appearance();
        let Some(data) = self.nodes[node_id].element_data_mut() else {
            return;
        };
        let old = std::mem::replace(&mut data.style, new);
        let new = data.style.clone();
        #[cfg(feature = "svg")]
        if old.as_ref().map(Arc::as_ptr) != new.as_ref().map(Arc::as_ptr) {
            self.svg_style_changed(node_id, old.as_deref(), new.as_deref());
        }
        self.scroll_snap.styled(node_id, new.as_deref());
        self.scroll_states.styled(node_id, new.as_deref());
        self.marker_states.styled(node_id, new.as_deref());
        self.initial_scrolls.styled(node_id, new.as_deref());
        self.nodes.text_box_trims.styled(node_id, new.as_deref());
        if !pseudo {
            self.nodes.styled_bars.styled(node_id, new.as_deref());
            self.content_visibility_styled(node_id, old.as_deref(), new.as_deref());
        }
        if drawn_same {
            return;
        }
        if !pseudo {
            self.note_base_select(node_id);
            self.note_moving_bar(node_id);
            self.note_control_parts(node_id);
        }
        self.scroll_anchors_restyled(node_id, old.as_deref(), new.as_deref());
        self.repaint_decorated(node_id, old.as_deref(), new.as_deref());
        // acrender: the boxes of a native control are others than those of a styled one
        let damage = match was_native == self.nodes[node_id].has_native_appearance() {
            true => style_damage(old.as_deref(), new.as_deref(), impact, pseudo),
            false => ALL_DAMAGE,
        };
        let puts = |style: &Option<Arc<ComputedStyle>>| {
            (style.as_ref()).is_some_and(|style| crate::layout::content_image::puts_one(style))
        };
        if !pseudo && (puts(&old) || puts(&new)) {
            self.pending_content_images.push(node_id);
        }
        let images_changed = match (&old, &new) {
            (Some(o), Some(n)) => {
                o.groups.background_image() != n.groups.background_image()
                    || o.groups.mask_image() != n.groups.mask_image()
                    || o.groups.border_image_source() != n.groups.border_image_source()
                    || o.groups.shape_outside() != n.groups.shape_outside()
                    || o.is_display_none() && !n.is_display_none()
            }
            _ => true,
        };
        let node = &mut self.nodes[node_id];
        let out_of_flow = node
            .style()
            .is_some_and(|s| crate::node::style_is_out_of_flow(s));
        node.out_of_flow
            .store(out_of_flow, std::sync::atomic::Ordering::Relaxed);
        if !damage.is_empty() {
            node.insert_damage(damage);
            let rounded = node.try_layout_data().map(|data| data.between_pixels);
            if let Some((true, as_turned)) = rounded
                && node.is_turned() != as_turned
            {
                self.rounding_behind = true;
            }
        }
        if images_changed && new.is_some() {
            self.pending_style_image_nodes.push(node_id);
        }
    }

    /// The anonymous blocks `owner` made inherit its style: refresh them, and the anonymous boxes
    /// they own in turn (an anonymous table's rows and cells, the blocks in an anonymous cell), each
    /// after the box it inherits from
    pub(crate) fn acss_refresh_anonymous_blocks(&mut self, owner: NodeId, impact: Affects) {
        let Some(node) = self.nodes.get(owner) else {
            return;
        };
        let mut stack: Vec<NodeId> = node.anonymous_blocks.iter().rev().copied().collect();
        stack.extend(node.marker());
        if node.is_anonymous() {
            // the images its `content` shows
            let images = node.children.iter().copied();
            stack.extend(images.filter(|&id| self.nodes[id].is_generated_image()));
        }
        while let Some(block) = stack.pop() {
            self.acss_restyle_box(block, impact);
            if let Some(node) = self.nodes.get(block) {
                stack.extend(node.anonymous_blocks.iter().rev().copied());
            }
        }
    }

    /// What an input draws in itself inherits its style: refresh those boxes
    fn acss_refresh_input_parts(&mut self, input: NodeId) {
        let Some(data) = self.nodes.get(input).and_then(|n| n.element_data()) else {
            return;
        };
        if data.input_part(true).is_none() {
            return;
        }
        for part in [data.before, data.after].into_iter().flatten() {
            self.acss_refresh_box(part);
        }
    }

    /// acss computes `::file-selector-button` on demand and does not list its changes (a rule such
    /// as `input:hover::file-selector-button`): refresh the button of every file input
    pub(super) fn acss_refresh_file_buttons(&mut self) {
        if self.file_inputs.is_empty() {
            return;
        }
        let mut inputs = std::mem::take(&mut self.file_inputs);
        inputs.retain(|input| {
            self.nodes
                .get(*input)
                .and_then(|n| n.element_data())
                .is_some_and(|e| e.is_file_input() && e.before.is_some())
        });
        for input in &inputs {
            self.acss_refresh_input_parts(*input);
        }
        self.file_inputs = inputs;
    }

    /// The same for `::placeholder` (`input:focus::placeholder`) in the text fields that have one
    pub(super) fn acss_refresh_placeholders(&mut self) {
        let mut fields = std::mem::take(&mut self.placeholders);
        fields.retain(|&field| {
            let style =
                |data: &crate::ElementData| data.text_input_data()?.placeholder_style.clone();
            let old = (self.nodes.get(field).and_then(Node::element_data)).and_then(style);
            let Some(old) = old else {
                return false;
            };
            let Some(new) = self.placeholder_style(field) else {
                return true;
            };
            if old.same_with(&new, &mut |_, _| true) {
                return true;
            }
            let impact = old.groups.max_affects(&new.groups);
            let damage = style_damage(Some(&old), Some(&new), impact, false);
            let node = &mut self.nodes[field];
            let data = node.element_data_mut().and_then(|data| {
                data.repaint();
                data.text_input_data_mut()
            });
            if let Some(input) = data {
                input.placeholder_style = Some(new);
            }
            node.insert_damage(damage);
            true
        });
        self.placeholders = fields;
    }

    /// `root` lost its style or became `display: none`: acss keeps no styles below it, so neither do
    /// its descendants' boxes (children, `::before` / `::after` boxes, anonymous blocks)
    fn acss_clear_styles_below(&mut self, root: NodeId) {
        let mut stack = Vec::new();
        let push_below = |node: &Node, stack: &mut Vec<NodeId>| {
            // (an anonymous block may still list what has gone elsewhere since)
            let is_anonymous = matches!(node.data, NodeData::AnonymousBlock(_));
            let children = node.children.iter().copied();
            stack.extend(children.filter(|&child| {
                !is_anonymous
                    || (node.tree().get(child)).is_some_and(|child| child.parent == Some(node.id))
            }));
            stack.extend(node.anonymous_blocks.iter().copied());
            if let Some(data) = node.element_data() {
                stack.extend(data.before);
                stack.extend(data.after);
                stack.extend(data.backdrop);
                stack.extend(data.marker);
            }
        };
        if let Some(node) = self.nodes.get(root) {
            push_below(node, &mut stack);
        }
        while let Some(next) = stack.pop() {
            let Some(node) = self.nodes.get_mut(next) else {
                continue;
            };
            if let Some(data) = node.element_data_mut() {
                data.style = None;
                data.damage |= ALL_DAMAGE;
            }
            push_below(&self.nodes[next], &mut stack);
        }
    }

    /// `element` has a style again: one that was out of the tree is not told that the rules for its
    /// first letter, first line or scroll buttons went meanwhile
    fn note_pseudos_again(&mut self, element: NodeId) {
        if self.nodes.first_letters.is_styled(element) {
            self.note_first_letter(element);
        }
        if self.nodes.first_lines.is_styled(element) {
            self.note_first_line(element);
        }
        if self.nodes.scroll_parts.is_styled(element) {
            self.note_scroll_parts(element);
        }
    }

    /// After acss restyled: the boxes its change list names get their new styles and the damage
    /// that requires. An incomplete list (over acss's limit) refreshes every box.
    pub(crate) fn acss_store_styles(&mut self, changes: &[acss::StyleChange], complete: bool) {
        if !complete || !changes.is_empty() {
            self.first_lines_changed();
        }
        if !complete {
            let elements: Vec<NodeId> = self
                .nodes
                .iter()
                .filter(|(_, n)| matches!(n.data, NodeData::Element(_)))
                .map(|(key, _)| key)
                .collect();
            for element in &elements {
                self.acss_restyle_box(*element, Affects::Rebuild);
            }
            let boxes: Vec<NodeId> = self
                .nodes
                .iter()
                .filter(|(_, n)| matches!(n.data, NodeData::AnonymousBlock(_)))
                .map(|(key, _)| key)
                .collect();
            // pseudo boxes and anonymous blocks read their element's (already refreshed) style
            for anonymous in boxes {
                self.acss_restyle_box(anonymous, Affects::Rebuild);
            }
            for element in &elements {
                self.note_generated(*element, Affects::Rebuild);
                self.note_first_letter(*element);
                self.note_first_line(*element);
                self.note_scroll_parts(*element);
            }
            for element in elements {
                if self.nodes[element]
                    .style()
                    .is_none_or(|s| s.is_display_none())
                {
                    self.acss_clear_styles_below(element);
                }
            }
            return;
        }
        for change in changes {
            let element = NodeId::from_u64(change.node.as_u64());
            self.note_generated(element, change.impact);
            if change.pseudo == Some(acss::Pseudo::FirstLetter) {
                self.note_first_letter(element);
                continue;
            }
            if change.pseudo == Some(acss::Pseudo::FirstLine) {
                self.note_first_line(element);
                continue;
            }
            if let Some(pseudo) = change.pseudo.filter(|&pseudo| is_scroll_part(pseudo)) {
                self.scroll_part_restyled(element, pseudo, change.impact);
                continue;
            }
            self.note_scroll_parts_restyled(change.impact);
            let Some(node) = self.nodes.get(element) else {
                continue;
            };
            match change.pseudo {
                None => {
                    if change.impact == Affects::Rebuild {
                        self.note_pseudos_again(element);
                    }
                    self.acss_restyle_box(element, change.impact);
                    if self.nodes[element]
                        .style()
                        .is_none_or(|s| s.is_display_none())
                    {
                        self.acss_clear_styles_below(element);
                    } else {
                        self.acss_refresh_anonymous_blocks(element, change.impact);
                        self.acss_refresh_input_parts(element);
                    }
                }
                Some(pseudo) => {
                    let data = node.element_data();
                    let pseudo_box = match pseudo {
                        acss::Pseudo::Before => data.and_then(|d| d.before),
                        acss::Pseudo::After => data.and_then(|d| d.after),
                        // what a marker is and how large follows from more than its box
                        acss::Pseudo::Marker if change.impact < Affects::Layout => {
                            data.and_then(|d| d.marker)
                        }
                        _ => None,
                    };
                    match pseudo_box {
                        Some(pseudo_box) if self.acss_box_style(pseudo_box).is_some() => {
                            self.acss_restyle_box(pseudo_box, change.impact);
                            self.acss_refresh_anonymous_blocks(pseudo_box, change.impact);
                        }
                        // the ::before / ::after box appears or goes: its element rebuilds it
                        // (layout/construct.rs flush_pseudo_elements)
                        _ => self.nodes[element].insert_damage(ALL_DAMAGE),
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use markup5ever::{QualName, ns};

    use crate::test_html;
    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .and_then(|e| e.attrs().iter().find(|a| &*a.name.local == "id"))
                    .is_some_and(|a| a.value.as_str() == name)
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    fn value(doc: &BaseDocument, node: NodeId, name: &str) -> Option<String> {
        doc.nodes[node].style().and_then(|s| s.value(name))
    }

    fn set_class(doc: &mut BaseDocument, node: NodeId, class: &str) {
        doc.mutate()
            .set_attribute(node, QualName::new(None, ns!(), "class".into()), class);
        doc.resolve(0.0);
    }

    #[test]
    fn every_box_carries_its_acss_style() {
        let mut doc = load(
            r#"<style>
                #a { color: rgb(0, 128, 0); padding-top: 3px }
                #a::before { content: "x"; color: rgb(0, 0, 255) }
                .big { font-size: 30px }
                .gone { display: none }
                #c { margin-top: 2px }
            </style>
            <div id="a">text<p id="b">block</p></div><div id="host"><span id="c">c</span></div>"#,
        );
        let a = by_id(&doc, "a");
        assert_eq!(value(&doc, a, "color").as_deref(), Some("rgb(0, 128, 0)"));
        let before = doc.nodes[a].before().expect("::before box");
        assert_eq!(
            value(&doc, before, "color").as_deref(),
            Some("rgb(0, 0, 255)")
        );
        let anonymous = doc.nodes[a]
            .anonymous_blocks
            .first()
            .copied()
            .expect("anonymous block for the text");
        assert_eq!(
            value(&doc, anonymous, "color").as_deref(),
            Some("rgb(0, 128, 0)")
        );
        assert_eq!(
            value(&doc, anonymous, "padding-top").as_deref(),
            Some("0px")
        );
        assert_eq!(value(&doc, anonymous, "display").as_deref(), Some("block"));

        let old = doc.nodes[a].style().cloned().unwrap();
        set_class(&mut doc, a, "big");
        assert_eq!(value(&doc, a, "font-size").as_deref(), Some("30px"));
        assert!(!std::sync::Arc::ptr_eq(&old, doc.nodes[a].style().unwrap()));
        // a font change rebuilds the boxes: read the new ones
        let anonymous = doc.nodes[a]
            .anonymous_blocks
            .first()
            .copied()
            .expect("anonymous block for the text");
        let before = doc.nodes[a].before().expect("::before box");
        assert_eq!(value(&doc, anonymous, "font-size").as_deref(), Some("30px"));
        assert_eq!(value(&doc, before, "font-size").as_deref(), Some("30px"));
        assert_eq!(
            value(&doc, by_id(&doc, "b"), "font-size").as_deref(),
            Some("30px")
        );

        let host = by_id(&doc, "host");
        let c = by_id(&doc, "c");
        assert_eq!(value(&doc, c, "margin-top").as_deref(), Some("2px"));
        set_class(&mut doc, host, "gone");
        assert_eq!(value(&doc, host, "display").as_deref(), Some("none"));
        assert!(doc.nodes[c].style().is_none());
        set_class(&mut doc, host, "");
        assert_eq!(value(&doc, c, "margin-top").as_deref(), Some("2px"));
    }

    #[test]
    fn an_unchanged_style_keeps_its_arc() {
        let mut doc =
            load(r#"<style>.x { color: red }</style><div id="a"></div><div id="b"></div>"#);
        let a = by_id(&doc, "a");
        let b = by_id(&doc, "b");
        let old = doc.nodes[a].style().cloned().unwrap();
        set_class(&mut doc, b, "x");
        assert!(std::sync::Arc::ptr_eq(&old, doc.nodes[a].style().unwrap()));
        assert_eq!(value(&doc, b, "color").as_deref(), Some("rgb(255, 0, 0)"));
    }

    #[test]
    fn media_queries_see_a_resize_before_the_next_resolve() {
        let mut doc = load("<p>x</p>");
        assert!(!doc.media_matches_now("(max-width: 500px)"));
        let mut viewport = doc.viewport().clone();
        viewport.window_size = (400, 600);
        doc.set_viewport(viewport);
        assert!(
            !doc.media_matches("(max-width: 500px)"),
            "acss still has the old device until it is handed over"
        );
        assert!(doc.media_matches_now("(max-width: 500px)"));
        assert!(doc.media_matches("(max-width: 500px)"));
    }

    #[test]
    fn reduced_transparency_restyles_and_reaches_match_media() {
        let mut doc = load(concat!(
            "<style>p { color: rgb(0, 0, 255) }",
            " @media (prefers-reduced-transparency: reduce) { p { color: rgb(255, 0, 0) } }</style><p id=p>x</p>",
        ));
        let p = by_id(&doc, "p");
        assert_eq!(value(&doc, p, "color").as_deref(), Some("rgb(0, 0, 255)"));
        assert!(doc.media_matches_now("(prefers-reduced-transparency: no-preference)"));
        let mut viewport = doc.viewport().clone();
        viewport.reduced_transparency = true;
        doc.set_viewport(viewport);
        assert!(doc.media_matches_now("(prefers-reduced-transparency: reduce)"));
        doc.resolve(0.0);
        assert_eq!(value(&doc, p, "color").as_deref(), Some("rgb(255, 0, 0)"));
    }

    #[test]
    fn the_accent_restyles_accentcolor() {
        let mut doc = load(
            "<style>p { color: AccentColor; background-color: AccentColorText }</style><p id=p>x</p>",
        );
        let p = by_id(&doc, "p");
        assert_eq!(value(&doc, p, "color").as_deref(), Some("rgb(0, 117, 255)"));
        let mut viewport = doc.viewport().clone();
        viewport.accent = Some([255, 214, 10]);
        doc.set_viewport(viewport);
        doc.resolve(0.0);
        assert_eq!(
            value(&doc, p, "color").as_deref(),
            Some("rgb(255, 214, 10)")
        );
        assert_eq!(
            value(&doc, p, "background-color").as_deref(),
            Some("rgb(0, 0, 0)")
        );
    }
}
