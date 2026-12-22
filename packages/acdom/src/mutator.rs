use crate::traits::node_id::NodeId;
use std::collections::HashSet;
use std::mem;
use std::ops::{Deref, DerefMut};

use crate::device::DeviceChanges;
use crate::layout::damage::ALL_DAMAGE;
use crate::net::{ImageHandler, ResourceHandler};
use crate::node::{ImageKey, NodeFlags, SpecialElementData};
use crate::traits::shell::Viewport;
use crate::util::ImageType;
use crate::{
    Attribute, BaseDocument, Document, ElementData, Node, NodeData, QualName, local_name, qual_name,
};
use thin_vec::ThinVec;

/// acrender: attributes of an HTML element that only feed selector matching and presentational hints
/// (see `DocumentMutator::style_only`): box construction, layout and painting never read them
fn style_only_attribute(name: &QualName) -> bool {
    if name.ns != markup5ever::ns!() {
        return false;
    }
    let name = &*name.local;
    name.starts_with("data-")
        || name.starts_with("aria-")
        || matches!(
            name,
            "class"
                | "id"
                | "style"
                | "role"
                | "title"
                | "tabindex"
                | "dir"
                | "hidden"
                | "draggable"
                | "translate"
                | "spellcheck"
                | "accesskey"
                | "autocapitalize"
                | "inputmode"
                | "enterkeyhint"
                | "slot"
                | "part"
        )
}

macro_rules! tag_and_attr {
    ($tag:tt, $attr:tt) => {
        (&local_name!($tag), &local_name!($attr))
    };
}

#[derive(Debug, Clone)]
pub enum AppendTextErr {
    /// The node is not a text node
    NotTextNode,
}

/// Operations that happen almost immediately, but are deferred within a
/// function for borrow-checker reasons.
enum SpecialOp {
    LoadImage(NodeId),
    LoadIframe(NodeId),
    LoadStylesheet(NodeId),
    UnloadStylesheet(NodeId),
    ProcessButtonInput(NodeId),
    UnloadSubDocument(NodeId),
}

pub struct DocumentMutator<'doc> {
    /// Document is public as an escape hatch, but users of this API should ideally avoid using it
    /// and prefer exposing additional functionality in DocumentMutator.
    pub doc: &'doc mut BaseDocument,

    eager_op_queue: Vec<SpecialOp>,

    // Tracked nodes for deferred processing when mutations have completed
    title_node: Option<NodeId>,
    style_nodes: HashSet<NodeId>,

    /// Whether an element/attribute that affect animation status has been seen

    /// Whether any mutation that affects rendered output has been performed
    mutations_occurred: bool,

    /// The (latest) node which has been mounted in and had autofocus=true, if any
    #[cfg(feature = "autofocus")]
    node_to_autofocus: Option<NodeId>,
}

impl Drop for DocumentMutator<'_> {
    fn drop(&mut self) {
        self.flush(); // Defined at bottom of file
        if self.mutations_occurred {
            self.doc.shell_provider.request_redraw();
        }
    }
}

impl DocumentMutator<'_> {
    pub fn new<'doc>(doc: &'doc mut BaseDocument) -> DocumentMutator<'doc> {
        DocumentMutator {
            doc,
            eager_op_queue: Vec::new(),
            title_node: None,
            style_nodes: HashSet::new(),
            mutations_occurred: false,
            #[cfg(feature = "autofocus")]
            node_to_autofocus: None,
        }
    }

    // Query methods

    pub fn node_has_parent(&self, node_id: NodeId) -> bool {
        self.doc.nodes[node_id].parent.is_some()
    }

    pub fn previous_sibling_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].backward(1).map(|node| node.id)
    }

    pub fn next_sibling_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].forward(1).map(|node| node.id)
    }

    pub fn parent_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].parent
    }

    pub fn last_child_id(&self, node_id: NodeId) -> Option<NodeId> {
        self.doc.nodes[node_id].children.last().copied()
    }

    pub fn child_ids(&self, node_id: NodeId) -> ThinVec<NodeId> {
        self.doc.nodes[node_id].children.clone()
    }

    pub fn element_name(&self, node_id: NodeId) -> Option<&QualName> {
        self.doc.nodes[node_id].element_data().map(|el| &el.name)
    }

    pub fn node_at_path(&self, start_node_id: NodeId, path: &[u8]) -> NodeId {
        let mut current = &self.doc.nodes[start_node_id];
        for i in path {
            let new_id = current.children[*i as usize];
            current = &self.doc.nodes[new_id];
        }
        current.id
    }

    // Node creation methods

    pub fn create_comment_node(&mut self, contents: &str) -> NodeId {
        self.doc.create_node(NodeData::Comment {
            contents: contents.to_string(),
        })
    }

    pub fn create_text_node(&mut self, text: &str) -> NodeId {
        self.doc.create_text_node(text)
    }

    pub fn create_element(&mut self, name: QualName, attrs: Vec<Attribute>) -> NodeId {
        // acrender: a language's own fallback keys get the system's cascade list
        for attr in attrs.iter().filter(|a| a.name.local == local_name!("lang")) {
            self.doc.note_language(&attr.value);
        }
        let data = ElementData::new(name, attrs);
        self.doc.create_node(NodeData::Element(Box::new(data)))
    }

    pub fn deep_clone_node(&mut self, node_id: NodeId) -> NodeId {
        self.doc.deep_clone_node(node_id)
    }

    /// Create (or return the existing) "template contents" fragment node for a
    /// `<template>` element. The contents node is detached from the tree (so it
    /// is inert: never styled or rendered) and is exposed to JavaScript as the
    /// template's `content` DocumentFragment.
    pub fn template_contents(&mut self, template_id: NodeId) -> NodeId {
        if let Some(contents_id) = self.try_template_contents(template_id) {
            return contents_id;
        }
        let name = QualName::new(
            None,
            markup5ever::ns!(html),
            markup5ever::LocalName::from("#document-fragment"),
        );
        let contents_id = self.create_element(name, Vec::new());
        self.doc.nodes[contents_id]
            .flags
            .insert(NodeFlags::IS_TEMPLATE_CONTENTS);
        if let Some(element) = self
            .doc
            .get_node_mut(template_id)
            .and_then(|node| node.element_data_mut())
        {
            element.template_contents = Some(contents_id);
        }
        contents_id
    }

    /// The "template contents" fragment node of a `<template>` element (if any)
    pub fn try_template_contents(&self, template_id: NodeId) -> Option<NodeId> {
        self.doc
            .get_node(template_id)
            .and_then(|node| node.element_data())
            .and_then(|element| element.template_contents)
    }

    // Node mutation methods

    pub fn set_node_text(&mut self, node_id: NodeId, value: &str) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        let node = &mut self.doc.nodes[node_id];

        let text = match node.data {
            NodeData::Text(ref mut text) => text,
            // TODO: otherwise this is basically element.textContent which is a bit different - need to parse as html
            _ => return,
        };

        let changed = text.content != value;
        if changed {
            self.mutations_occurred |= node_is_in_document;
            text.content.clear();
            text.content.push_str(value);
            node.insert_damage(ALL_DAMAGE);
            let parent_id = node.parent;

            // Also insert damage on the parent element, since text content changes
            // affect the parent's layout (text may wrap differently, change size, etc.)
            if let Some(parent_id) = parent_id {
                let parent = &mut self.doc.nodes[parent_id];
                parent.insert_damage(ALL_DAMAGE);
            }

            self.maybe_record_node(parent_id);
            self.doc.acss_text_edited(node_id); // acrender
        }
    }

    pub fn append_text_to_node(
        &mut self,
        node_id: NodeId,
        text: &str,
    ) -> Result<(), AppendTextErr> {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        let node = &mut self.doc.nodes[node_id];
        node.insert_damage(ALL_DAMAGE);
        match node.text_data_mut() {
            Some(data) => {
                data.content += text;
                self.mutations_occurred |= node_is_in_document;
                self.doc.acss_text_edited(node_id); // acrender
                Ok(())
            }
            None => Err(AppendTextErr::NotTextNode),
        }
    }

    pub fn add_attrs_if_missing(&mut self, node_id: NodeId, attrs: Vec<Attribute>) {
        let node = &mut self.doc.nodes[node_id];
        node.insert_damage(ALL_DAMAGE);
        let element_data = node.element_data_mut().expect("Not an element");

        let existing_names = element_data
            .attrs
            .iter()
            .map(|e| e.name.clone())
            .collect::<HashSet<_>>();

        for attr in attrs
            .into_iter()
            .filter(|attr| !existing_names.contains(&attr.name))
        {
            self.set_attribute(node_id, attr.name, &attr.value);
        }
    }

    /// acrender: whether `name` on `node_id` only feeds selector matching and presentational hints
    /// (an HTML element's `class`, `style`, `data-*`…: see `style_only_attribute`)
    fn style_only(&self, node_id: NodeId, name: &QualName) -> bool {
        self.doc.nodes[node_id]
            .element_data()
            .is_some_and(|e| e.name.ns == markup5ever::ns!(html))
            && style_only_attribute(name)
    }

    pub fn set_attribute(&mut self, node_id: NodeId, name: QualName, value: &str) {
        // acrender: acss hears about it after the change
        let changed = name.clone();
        if name.local == local_name!("lang") {
            self.doc.note_language(value);
        }
        self.set_attribute_inner(node_id, name, value);
        self.label_attribute_changed(node_id, &changed);
        self.doc.acss_attribute_changed(node_id, &changed);
    }

    /// acrender: a button input's label follows its `value` and `type`
    fn label_attribute_changed(&mut self, node_id: NodeId, name: &QualName) {
        if name.local == local_name!("value") || name.local == local_name!("type") {
            self.sync_button_input_label(node_id);
        }
    }

    fn set_attribute_inner(&mut self, node_id: NodeId, name: QualName, value: &str) {
        // acrender: setting an attribute to the value it already has changes nothing. Not for `value`
        // (it resets a text input's edited text), `style` (the CSSOM edits the declarations without
        // touching the attribute text) or an <img>'s `src` / `srcset` (setting them, even to the same
        // value, loads the image again, as browsers do after a failed load).
        let image_source = matches!(&*name.local, "src" | "srcset")
            && self.doc.nodes[node_id]
                .element_data()
                .is_some_and(|e| e.name.local == local_name!("img"));
        if !matches!(&*name.local, "value" | "style")
            && !image_source
            && self.doc.nodes[node_id]
                .element_data()
                .is_some_and(|e| e.attrs.iter().any(|a| a.name == name && a.value == value))
        {
            return;
        }

        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        // acrender: acss restyles whatever depends on the attribute (`acss_attribute_changed`), and
        // the damage of a style change comes from the style difference. An attribute that only
        // feeds selectors and presentational hints needs nothing more; any other may change what
        // the box is made of (an image's source, a cell's span, an input's type)
        if node_is_in_document && !self.style_only(node_id, &name) {
            self.doc.nodes[node_id].insert_damage(ALL_DAMAGE);
        }

        if name.local == local_name!("id") && node_is_in_document {
            if let Some(old_id) = self.doc.nodes[node_id]
                .attr(local_name!("id"))
                .map(str::to_owned)
            {
                self.doc.remove_from_id_map(&old_id, node_id);
            }
            self.doc.add_to_id_map(value, node_id);
        }
        if name.local == local_name!("name")
            && node_is_in_document
            && crate::query_selector::names_window(&self.doc.nodes[node_id])
        {
            if let Some(old_name) = self.doc.nodes[node_id]
                .attr(local_name!("name"))
                .map(str::to_owned)
            {
                self.doc.remove_from_name_map(&old_name, node_id);
            }
            self.doc.add_to_name_map(value, node_id);
        }

        let is_svg_link = self.is_svg_link(node_id, &name); // acrender
        let node = &mut self.doc.nodes[node_id];

        let NodeData::Element(ref mut element) = node.data else {
            return;
        };

        self.mutations_occurred |= node_is_in_document;
        element.attrs.set(name.clone(), value);
        // acrender: a <progress> / <meter> paints its gauge from its attributes
        if element.feeds_gauge(&name.local) {
            element.repaint();
        }

        // Focusability is cached on the element and comes from these
        // attributes, so it has to follow a change to one of them: a widget
        // that hands the focus around its own children - a menu, a grid -
        // sets their tabindex after creating them.
        if name.local == local_name!("tabindex")
            || name.local == local_name!("href")
            || name.local == local_name!("disabled")
        {
            element.flush_is_focussable();
        }

        if name.local == local_name!("href") {
            element.flush_link_state();
        }

        let tag = &element.name.local;
        let attr = &name.local;

        if *attr == local_name!("value") {
            if let Some(input_data) = element.text_input_data_mut() {
                // Update text input value
                input_data.set_text(
                    &mut self.doc.font_ctx.lock().unwrap(),
                    &mut self.doc.layout_ctx,
                    value,
                );
            }
            return;
        }

        if *attr == local_name!("style") {
            return;
        }

        if *attr == local_name!("disabled") && element.can_be_disabled() {
            node.disable();
            return;
        }

        // If node if not in the document, then don't apply any special behaviours
        // and simply set the attribute value
        if !node.flags.is_in_document() {
            // acrender: except an <img>'s source, which loads in or out of a document
            // (`new Image()` with a src fires load / error without being inserted)
            if (tag, attr) == tag_and_attr!("img", "src") || is_svg_link {
                self.load_image(node_id);
            }
            return;
        }

        // Custom widgets replace the element's built-in tag-specific behaviour

        if (tag, attr) == tag_and_attr!("input", "checked") {
            set_input_checked_state(element, value.to_string());
        } else if (tag, attr) == tag_and_attr!("img", "src")
            || (tag, attr) == tag_and_attr!("img", "crossorigin")
        {
            // acrender: crossorigin too, the image is fetched again under the new CORS settings
            self.load_image(node_id);
        } else if is_svg_link {
            self.load_image(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "href")
            || (tag, attr) == tag_and_attr!("link", "rel")
            || (tag, attr) == tag_and_attr!("link", "crossorigin")
        {
            // acrender: crossorigin too, the sheet is fetched again under the new CORS settings
            self.load_linked_stylesheet(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "media") {
            // acrender: and a preload link's media chooses whether it fetches
            self.doc.update_stylesheet_media(node_id);
            self.doc.link_preload_changed(node_id);
        } else if (tag, attr) == tag_and_attr!("style", "media") {
            // acrender
            self.doc.update_stylesheet_media(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "as")
            || (tag, attr) == tag_and_attr!("link", "type")
        {
            // acrender: they choose what a preload link fetches
            self.doc.link_preload_changed(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "disabled") {
            // acrender: the disabled attribute disables the link's style sheet
            self.doc.set_stylesheet_disabled(node_id, true);
        } else if (tag, attr) == tag_and_attr!("iframe", "src")
            || (tag, attr) == tag_and_attr!("iframe", "srcdoc")
        {
            self.load_iframe(node_id);
        }
    }

    pub fn clear_attribute(&mut self, node_id: NodeId, name: QualName) {
        // acrender: acss hears about it after the change
        let changed = name.clone();
        self.clear_attribute_inner(node_id, name);
        self.label_attribute_changed(node_id, &changed);
        self.doc.acss_attribute_changed(node_id, &changed);
    }

    fn clear_attribute_inner(&mut self, node_id: NodeId, name: QualName) {
        // acrender: removing an attribute the element does not have changes nothing (checked again below,
        // this skips the snapshot and restyle)
        if !self.doc.nodes[node_id]
            .element_data()
            .is_some_and(|e| e.attrs.iter().any(|a| a.name == name))
        {
            return;
        }

        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        // acrender: as in `set_attribute_inner`
        if node_is_in_document && !self.style_only(node_id, &name) {
            self.doc.nodes[node_id].insert_damage(ALL_DAMAGE);
        }

        if name.local == local_name!("id") && node_is_in_document {
            if let Some(old_id) = self.doc.nodes[node_id]
                .attr(local_name!("id"))
                .map(str::to_owned)
            {
                self.doc.remove_from_id_map(&old_id, node_id);
            }
        }
        if name.local == local_name!("name") && node_is_in_document {
            if let Some(old_name) = crate::query_selector::window_name(&self.doc.nodes[node_id]) {
                self.doc.remove_from_name_map(&old_name, node_id);
            }
        }

        let node = &mut self.doc.nodes[node_id];

        let Some(element) = node.element_data_mut() else {
            return;
        };

        let removed_attr = element.attrs.remove(&name);
        let had_attr = removed_attr.is_some();
        if !had_attr {
            return;
        }
        self.mutations_occurred |= node_is_in_document;
        // acrender: as in `set_attribute`
        if element.feeds_gauge(&name.local) {
            element.repaint();
        }

        // As in `set_attribute`: taking one of these away can make the element
        // unfocusable again.
        if name.local == local_name!("tabindex")
            || name.local == local_name!("href")
            || name.local == local_name!("disabled")
        {
            element.flush_is_focussable();
        }

        if name.local == local_name!("href") {
            element.flush_link_state();
        }

        // Update text input value
        if name.local == local_name!("value") {
            if let Some(input_data) = element.text_input_data_mut() {
                input_data.set_text(
                    &mut self.doc.font_ctx.lock().unwrap(),
                    &mut self.doc.layout_ctx,
                    "",
                );
            }
        }

        let tag = &element.name.local;
        let attr = &name.local;

        if *attr == local_name!("disabled") && element.can_be_disabled() {
            node.enable();
            return;
        }

        if (tag, attr) == tag_and_attr!("input", "checked") {
            element.set_checkbox_input_checked(false);
        } else if (tag, attr) == tag_and_attr!("link", "href")
            || (tag, attr) == tag_and_attr!("link", "rel")
        {
            // acrender: rel too; nothing to unload is not a panic any more
            self.unload_stylesheet(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "crossorigin") {
            // acrender: fetched again, as a request that is not a CORS one
            self.load_linked_stylesheet(node_id);
        } else if (tag, attr) == tag_and_attr!("link", "disabled") {
            // acrender
            self.doc.set_stylesheet_disabled(node_id, false);
        } else if (tag, attr) == tag_and_attr!("link", "media") && node_is_in_document {
            // acrender: see set_attribute_inner
            self.doc.update_stylesheet_media(node_id);
            self.doc.link_preload_changed(node_id);
        } else if (tag, attr) == tag_and_attr!("style", "media") && node_is_in_document {
            // acrender
            self.doc.update_stylesheet_media(node_id);
        } else if ((tag, attr) == tag_and_attr!("link", "as")
            || (tag, attr) == tag_and_attr!("link", "type"))
            && node_is_in_document
        {
            // acrender: see set_attribute_inner
            self.doc.link_preload_changed(node_id);
        } else if (tag, attr) == tag_and_attr!("iframe", "srcdoc") && node_is_in_document {
            // Fall back to loading from the `src` attribute (if any)
            self.load_iframe(node_id);
        }
    }

    pub fn set_style_property(&mut self, node_id: NodeId, name: &str, value: &str) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.set_style_property(node_id, name, value);
        self.mutations_occurred |= node_is_in_document;
    }

    pub fn remove_style_property(&mut self, node_id: NodeId, name: &str) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.remove_style_property(node_id, name);
        self.mutations_occurred |= node_is_in_document;
    }

    pub fn set_sub_document(&mut self, node_id: NodeId, sub_document: Box<dyn Document>) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.set_sub_document(node_id, sub_document);
        self.mutations_occurred |= node_is_in_document;
    }

    pub fn remove_sub_document(&mut self, node_id: NodeId) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.doc.remove_sub_document(node_id);
        self.mutations_occurred |= node_is_in_document;
    }

    /// Remove the node from it's parent but don't drop it
    pub fn remove_node(&mut self, node_id: NodeId) {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        // Process the subtree *before* severing the parent link so that
        // interaction state referencing removed nodes can retarget to the
        // nearest surviving ancestor.
        self.process_removed_subtree(node_id);

        let node = &mut self.doc.nodes[node_id];

        // Update child_idx values
        if let Some(parent_id) = node.parent.take() {
            self.mutations_occurred |= node_is_in_document;
            // acrender: memoised paint geometry may follow the detached subtree (see
            // `BaseDocument::remove_node_from_tree`)
            self.doc.nodes.bump_geometry_generation();
            let parent = &mut self.doc.nodes[parent_id];
            parent.insert_damage(ALL_DAMAGE);
            parent.children.retain(|id| *id != node_id);
            self.maybe_record_node(parent_id);
            self.doc.acss_detached(node_id, parent_id); // acrender
        }
    }

    pub fn remove_and_drop_node(&mut self, node_id: NodeId) -> Option<Node> {
        self.remove_and_drop_node_with(node_id, &mut |_| {})
    }

    /// Like [`Self::remove_and_drop_node`], but calls `on_drop` with the id of
    /// every dropped node (the node itself and all of its descendants).
    pub fn remove_and_drop_node_with(
        &mut self,
        node_id: NodeId,
        on_drop: &mut dyn FnMut(NodeId),
    ) -> Option<Node> {
        let node_is_in_document = self.doc.nodes[node_id].flags.is_in_document();
        self.process_removed_subtree(node_id);

        let node = self.doc.drop_node_ignoring_parent_with(node_id, on_drop);
        self.mutations_occurred |= node_is_in_document;

        // Update child_idx values
        if let Some(parent_id) = node.as_ref().and_then(|node| node.parent) {
            let parent = &mut self.doc.nodes[parent_id];
            parent.insert_damage(ALL_DAMAGE);
            parent.children.retain(|id| *id != node_id);
            self.maybe_record_node(parent_id);
            self.doc.acss_text_changed_in(parent_id); // acrender
        }

        node
    }

    pub fn remove_and_drop_all_children(&mut self, node_id: NodeId) {
        let parent = &mut self.doc.nodes[node_id];
        let parent_is_in_doc = parent.flags.is_in_document();

        let children = mem::take(&mut parent.children);
        self.mutations_occurred |= parent_is_in_doc && !children.is_empty();
        for child_id in children {
            self.process_removed_subtree(child_id);
            let _ = self.doc.drop_node_ignoring_parent(child_id);
        }
        self.maybe_record_node(node_id);
        self.doc.acss_text_changed_in(node_id); // acrender
    }

    // Tree mutation methods
    pub fn remove_node_if_unparented(&mut self, node_id: NodeId) {
        self.remove_node_if_unparented_with(node_id, &mut |_| {});
    }

    /// Like [`Self::remove_node_if_unparented`], but calls `on_drop` with the id of
    /// every dropped node (the node itself and all of its descendants).
    pub fn remove_node_if_unparented_with(
        &mut self,
        node_id: NodeId,
        on_drop: &mut dyn FnMut(NodeId),
    ) {
        if let Some(node) = self.doc.get_node(node_id) {
            if node.parent.is_none() {
                self.remove_and_drop_node_with(node_id, on_drop);
            }
        }
    }

    /// Remove all of the children from old_parent_id and append them to new_parent_id
    pub fn append_children(&mut self, parent_id: NodeId, child_ids: &[NodeId]) {
        self.add_children_to_parent(parent_id, child_ids, &|parent, child_ids| {
            parent.children.extend_from_slice(child_ids);
        });
    }

    pub fn insert_nodes_before(&mut self, anchor_node_id: NodeId, new_node_ids: &[NodeId]) {
        let parent_id = self.doc.nodes[anchor_node_id].parent.unwrap();
        self.add_children_to_parent(parent_id, new_node_ids, &|parent, child_ids| {
            let node_child_idx = parent.index_of_child(anchor_node_id).unwrap();
            parent
                .children
                .splice(node_child_idx..node_child_idx, child_ids.iter().copied());
        });
    }

    fn add_children_to_parent(
        &mut self,
        parent_id: NodeId,
        child_ids: &[NodeId],
        insert_children_fn: &dyn Fn(&mut Node, &[NodeId]),
    ) {
        let new_parent_is_in_document = self.doc.nodes[parent_id].flags.is_in_document();
        self.mutations_occurred |= new_parent_is_in_document && !child_ids.is_empty();

        // If one of the moved subtrees contains the focused node, the ancestors it is
        // detached from stop matching :focus-within. Record them while the parent links
        // are still intact; the state is transferred after the children are reattached.
        let mut focus_within_old_chain: Option<Vec<NodeId>> = None;

        // Detach the children from their old parents *before* inserting them into
        // the new parent (matching DOM `insertBefore` semantics). If a child is
        // being moved within the same parent then detaching it after insertion
        // would remove both the old and the newly-inserted entries from the
        // parent's child list, and anchor indices would be computed against a
        // child list that still contains the moved nodes.
        for child_id in child_ids.iter().copied() {
            let child = &self.doc.nodes[child_id];
            if child.contains_focus() {
                focus_within_old_chain = Some(self.doc.maybe_node_element_ancestors(child.parent));
            }

            let child = &mut self.doc.nodes[child_id];
            let child_was_in_doc = child.flags.is_in_document();
            self.mutations_occurred |= child_was_in_doc;
            let Some(old_parent_id) = child.parent.take() else {
                continue;
            };

            let old_parent = &mut self.doc.nodes[old_parent_id];
            old_parent.insert_damage(ALL_DAMAGE);

            old_parent.children.retain(|id| *id != child_id);
            self.maybe_record_node(old_parent_id);
            self.doc.acss_detached(child_id, old_parent_id); // acrender
        }

        let new_parent = &mut self.doc.nodes[parent_id];
        new_parent.insert_damage(ALL_DAMAGE);

        insert_children_fn(new_parent, child_ids);

        for child_id in child_ids.iter().copied() {
            let child = &mut self.doc.nodes[child_id];
            let child_was_in_doc = child.flags.is_in_document();
            child.parent = Some(parent_id);

            if new_parent_is_in_document && !child_was_in_doc {
                self.process_added_subtree(child_id);
            } else if !new_parent_is_in_document && child_was_in_doc {
                self.process_removed_subtree(child_id);
            }
        }
        // acrender: last first, so each child's next element sibling is already in acss's table
        for child_id in child_ids.iter().rev().copied() {
            self.doc.acss_attached(child_id);
        }

        // Transfer :focus-within from the old ancestor chain to the new one (the
        // shared prefix stays). If the subtree left the document, the focus was
        // cleared with it and only the old chain needs the state removed.
        if let Some(old_chain) = focus_within_old_chain {
            let new_chain = match self.doc.focus_node_id {
                Some(_) => self.doc.node_element_ancestors(parent_id),
                None => Vec::new(),
            };
            let same_count = old_chain
                .iter()
                .zip(&new_chain)
                .take_while(|(o, n)| o == n)
                .count();
            for &id in old_chain.iter().skip(same_count) {
                self.doc.change_state(id, |node| node.remove_focus_within());
            }
            for &id in new_chain.iter().skip(same_count) {
                self.doc.change_state(id, |node| node.add_focus_within());
            }
        }

        self.maybe_record_node(parent_id);
    }

    // Tree mutation methods (that defer to other methods)
    pub fn insert_nodes_after(&mut self, anchor_node_id: NodeId, new_node_ids: &[NodeId]) {
        match self.next_sibling_id(anchor_node_id) {
            Some(id) => self.insert_nodes_before(id, new_node_ids),
            None => {
                let parent_id = self.parent_id(anchor_node_id).unwrap();
                self.append_children(parent_id, new_node_ids)
            }
        }
    }

    pub fn reparent_children(&mut self, old_parent_id: NodeId, new_parent_id: NodeId) {
        let child_ids = std::mem::take(&mut self.doc.nodes[old_parent_id].children);
        self.maybe_record_node(old_parent_id);
        self.append_children(new_parent_id, &child_ids);
    }

    pub fn replace_node_with(&mut self, anchor_node_id: NodeId, new_node_ids: &[NodeId]) {
        self.insert_nodes_before(anchor_node_id, new_node_ids);
        self.remove_node(anchor_node_id);
    }

    // === ParentNode / ChildNode mixin mutation methods ===
    //
    // These implement the DOM spec's mutation semantics for the ParentNode and
    // ChildNode mixins (`append`/`prepend`/`replaceChildren` and
    // `before`/`after`/`replaceWith`). Callers pass lists of node ids with
    // string arguments already converted to (detached) text nodes and
    // DocumentFragment arguments already expanded into their children (per the
    // DOM spec's "insert a node" steps).

    /// Detach (rather than drop) any already-parented nodes, so that references
    /// to them (and their descendants) remain valid
    fn detach_all(&mut self, node_ids: &[NodeId]) {
        for node_id in node_ids {
            if self.node_has_parent(*node_id) {
                self.remove_node(*node_id);
            }
        }
    }

    /// The nearest sibling of `anchor_id` (in the direction given by `offset`:
    /// +1 = following, -1 = preceding) which is not in `excluded` — the spec's
    /// "viable next/previous sibling" for ChildNode mutation methods
    fn viable_sibling(
        &self,
        anchor_id: NodeId,
        offset: isize,
        excluded: &[NodeId],
    ) -> Option<NodeId> {
        let node = self.doc.get_node(anchor_id)?;
        let parent = self.doc.get_node(node.parent?)?;
        let mut index = parent.index_of_child(anchor_id)?;
        loop {
            index = index.checked_add_signed(offset)?;
            let sibling_id = *parent.children.get(index)?;
            if !excluded.contains(&sibling_id) {
                return Some(sibling_id);
            }
        }
    }

    /// ParentNode's `prepend()`: insert the nodes at the start of `parent_id`'s
    /// children (ParentNode's `append()` is [`append_children`](Self::append_children))
    pub fn prepend_nodes(&mut self, parent_id: NodeId, node_ids: &[NodeId]) {
        self.detach_all(node_ids);
        match self.child_ids(parent_id).first().copied() {
            Some(first_child_id) => self.insert_nodes_before(first_child_id, node_ids),
            None => self.append_children(parent_id, node_ids),
        }
    }

    /// ParentNode's `replaceChildren()`: replace all of `parent_id`'s children
    /// with the given nodes. The existing children are detached rather than
    /// dropped, so that references to them remain valid.
    pub fn replace_children(&mut self, parent_id: NodeId, node_ids: &[NodeId]) {
        self.detach_all(node_ids);
        for child_id in self.child_ids(parent_id) {
            self.remove_node(child_id);
        }
        self.append_children(parent_id, node_ids);
    }

    /// ChildNode's `before()`: insert the nodes before `anchor_id`. The
    /// insertion point is after the nearest preceding sibling which isn't
    /// itself being inserted (or at the start of the parent if there is none).
    /// Does nothing if the anchor has no parent.
    pub fn before_node(&mut self, anchor_id: NodeId, node_ids: &[NodeId]) {
        let Some(parent_id) = self.parent_id(anchor_id) else {
            return;
        };
        let viable_prev = self.viable_sibling(anchor_id, -1, node_ids);
        self.detach_all(node_ids);
        match viable_prev {
            Some(prev_id) => self.insert_nodes_after(prev_id, node_ids),
            None => match self.child_ids(parent_id).first().copied() {
                Some(first_child_id) => self.insert_nodes_before(first_child_id, node_ids),
                None => self.append_children(parent_id, node_ids),
            },
        }
    }

    /// ChildNode's `after()`: insert the nodes after `anchor_id`. The insertion
    /// point is before the nearest following sibling which isn't itself being
    /// inserted (or at the end of the parent if there is none). Does nothing if
    /// the anchor has no parent.
    pub fn after_node(&mut self, anchor_id: NodeId, node_ids: &[NodeId]) {
        let Some(parent_id) = self.parent_id(anchor_id) else {
            return;
        };
        let viable_next = self.viable_sibling(anchor_id, 1, node_ids);
        self.detach_all(node_ids);
        match viable_next {
            Some(next_id) => self.insert_nodes_before(next_id, node_ids),
            None => self.append_children(parent_id, node_ids),
        }
    }

    /// ChildNode's `replaceWith()`: replace `anchor_id` with the nodes in its
    /// parent's child list. If the anchor is itself one of the inserted nodes,
    /// they are inserted at its old position (the spec's "viable next sibling"
    /// handling). The anchor is detached rather than dropped, so references to
    /// it remain valid. Does nothing if the anchor has no parent.
    pub fn replace_with_nodes(&mut self, anchor_id: NodeId, node_ids: &[NodeId]) {
        let Some(parent_id) = self.parent_id(anchor_id) else {
            return;
        };
        let viable_next = self.viable_sibling(anchor_id, 1, node_ids);
        self.detach_all(node_ids);
        if self.node_has_parent(anchor_id) {
            self.replace_node_with(anchor_id, node_ids);
        } else {
            match viable_next {
                Some(next_id) => self.insert_nodes_before(next_id, node_ids),
                None => self.append_children(parent_id, node_ids),
            }
        }
    }
}

impl<'doc> DocumentMutator<'doc> {
    pub fn flush(&mut self) {
        // acrender: nodes queued earlier in this batch may have been dropped since (an element
        // created and released in one `apply`, e.g. xterm's <style> elements): skip those
        if let Some(id) = self
            .title_node
            .filter(|id| self.doc.get_node(*id).is_some())
        {
            let title = self.doc.nodes[id].text_content();
            self.doc.shell_provider.set_window_title(title);
        }

        // Add/Update inline stylesheets (<style> elements)
        // acrender: only <style> elements in the document (not a DOMParser / template / detached one) style it
        for id in self.style_nodes.drain() {
            if self
                .doc
                .get_node(id)
                .is_some_and(|n| n.flags.is_in_document())
            {
                self.doc.process_style_element(id);
            }
        }

        #[cfg(feature = "autofocus")]
        if let Some(node_id) = self.node_to_autofocus.take() {
            if self.doc.get_node(node_id).is_some() {
                self.doc.set_focus_to(node_id);
            }
        }
    }

    pub fn set_inner_html(&mut self, node_id: NodeId, html: &str) {
        self.remove_and_drop_all_children(node_id);
        self.doc
            .html_parser_provider
            .clone()
            .parse_inner_html(self, node_id, html);
    }

    fn flush_eager_ops(&mut self) {
        let mut ops = mem::take(&mut self.eager_op_queue);
        for op in ops.drain(0..) {
            match op {
                SpecialOp::LoadImage(node_id) => self.load_image(node_id),
                SpecialOp::LoadIframe(node_id) => self.load_iframe(node_id),
                SpecialOp::LoadStylesheet(node_id) => self.load_linked_stylesheet(node_id),
                SpecialOp::UnloadStylesheet(node_id) => self.unload_stylesheet(node_id),
                SpecialOp::ProcessButtonInput(node_id) => self.process_button_input(node_id),
                SpecialOp::UnloadSubDocument(node_id) => self.remove_sub_document(node_id),
            }
        }

        // Queue is empty, but put Vec back anyway so allocation can be reused.
        self.eager_op_queue = ops;
    }

    fn process_added_subtree(&mut self, node_id: NodeId) {
        self.doc.iter_subtree_mut(node_id, |node_id, doc| {
            let node = &mut doc.nodes[node_id];
            node.flags.set(NodeFlags::IS_IN_DOCUMENT, true);
            node.insert_damage(ALL_DAMAGE);

            // If the node has an "id" attribute, store it in the ID map.
            if let Some(id_attr) = node.attr(local_name!("id")).map(ToString::to_string) {
                doc.add_to_id_map(&id_attr, node_id);
            }
            if let Some(name) = crate::query_selector::window_name(&doc.nodes[node_id]) {
                doc.add_to_name_map(&name, node_id);
            }

            // acrender: an <img> that has already started loading its current src (it was
            // set while the element was out of the document; loaded, failed or still
            // pending) is not loaded again on insertion
            let image_known = doc.image_known(node_id);
            let is_svg_picture = doc.shows_svg_picture(node_id);

            let node = &mut doc.nodes[node_id];
            let NodeData::Element(ref mut element) = node.data else {
                return;
            };

            // Custom post-processing by element tag name
            let tag = element.name.local.as_ref();
            match tag {
                "title" => self.title_node = Some(node_id),
                "style" => {
                    self.style_nodes.insert(node_id);
                }
                "link" => self.eager_op_queue.push(SpecialOp::LoadStylesheet(node_id)),
                "img" if !image_known => self.eager_op_queue.push(SpecialOp::LoadImage(node_id)),
                "image" | "feImage" if is_svg_picture && !image_known => {
                    self.eager_op_queue.push(SpecialOp::LoadImage(node_id));
                }
                "iframe" => self.eager_op_queue.push(SpecialOp::LoadIframe(node_id)),
                "button" | "fieldset" | "input" | "select" | "textarea" | "object" | "output" => {
                    self.eager_op_queue
                        .push(SpecialOp::ProcessButtonInput(node_id));
                }
                _ => {}
            }

            #[cfg(feature = "autofocus")]
            if node.is_focussable() {
                if let NodeData::Element(ref element) = node.data {
                    // `autofocus` is a boolean attribute, so presence alone enables it
                    // (`<input autofocus>`). "false" is still ignored, because Dioxus
                    // writes `autofocus: false` as the string "false".
                    if let Some(value) = element.attr(local_name!("autofocus")) {
                        if value != "false" {
                            self.node_to_autofocus = Some(node_id);
                        }
                    }
                }
            }
        });

        self.flush_eager_ops();
    }

    fn process_removed_subtree(&mut self, node_id: NodeId) {
        self.doc.iter_subtree_mut(node_id, |node_id, doc| {
            doc.nodes[node_id]
                .flags
                .set(NodeFlags::IS_IN_DOCUMENT, false);

            // Clear any interaction state that references this node, running
            // the usual teardown steps (unhover/unactive the surviving
            // ancestor chain, IME disable on blur of a focused input).
            doc.clear_interaction_state_for_removed_node(node_id);

            let node = &mut doc.nodes[node_id];

            // Clear the text selection if one of its endpoints references this node.
            // This prevents stale selection endpoint references.
            if doc.text_selection.anchor.node_or_parent == Some(node_id)
                || doc.text_selection.focus.node_or_parent == Some(node_id)
            {
                doc.text_selection.clear();
            }

            // If the node has an "id" attribute remove it from the ID map.
            if let Some(id_attr) = node.attr(local_name!("id")).map(ToString::to_string) {
                doc.remove_from_id_map(&id_attr, node_id);
            }
            if let Some(name) = crate::query_selector::window_name(&doc.nodes[node_id]) {
                doc.remove_from_name_map(&name, node_id);
            }

            let node = &mut doc.nodes[node_id];
            let NodeData::Element(ref mut element) = node.data else {
                return;
            };

            // acrender: a <link> whose sheet is still being fetched has none to unload, but its
            // fetch must be forgotten
            if element.name.local == local_name!("link")
                && !matches!(element.special_data, SpecialElementData::Stylesheet)
            {
                self.eager_op_queue
                    .push(SpecialOp::UnloadStylesheet(node_id));
            }

            match &element.special_data {
                SpecialElementData::SubDocument(_) => {
                    self.eager_op_queue
                        .push(SpecialOp::UnloadSubDocument(node_id));
                }
                SpecialElementData::Stylesheet => self
                    .eager_op_queue
                    .push(SpecialOp::UnloadStylesheet(node_id)),
                SpecialElementData::Image(_) => {}
                SpecialElementData::TableRoot(_) => {}
                SpecialElementData::TextInput(_) => {}
                SpecialElementData::CheckboxInput(_) => {}
                SpecialElementData::RangeInput(_) | SpecialElementData::ColorInput(_) => {}
                SpecialElementData::Select(_) => {}
                #[cfg(feature = "file-input")]
                SpecialElementData::FileInput(_) => {}
                SpecialElementData::None => {}
            }
        });

        self.flush_eager_ops();
    }

    fn maybe_record_node(&mut self, node_id: impl Into<Option<NodeId>>) {
        let Some(node_id) = node_id.into() else {
            return;
        };

        let Some(tag_name) = self.doc.nodes[node_id]
            .data
            .downcast_element()
            .map(|elem| &elem.name.local)
        else {
            return;
        };

        match tag_name.as_ref() {
            "title" => self.title_node = Some(node_id),
            "style" => {
                self.style_nodes.insert(node_id);
            }
            _ => {}
        }
    }

    // acrender: both moved to BaseDocument (fetch_link, unload_linked_stylesheet)
    fn load_linked_stylesheet(&mut self, target_id: NodeId) {
        self.doc.fetch_link(target_id);
    }

    fn unload_stylesheet(&mut self, node_id: NodeId) {
        self.doc.unload_linked_stylesheet(node_id);
    }

    /// acrender: records whether `node_id`'s node document has no browsing context (see
    /// [`NodeFlags::IN_INERT_DOCUMENT`]); the embedder calls it for each node it adopts. An `<img>`
    /// that comes into a document with one starts the load its `src` asked for while it was inert
    /// (HTML "update the image data" waits for a fully active node document, and adoption runs
    /// it again), unless that load already started
    pub fn set_in_inert_document(&mut self, node_id: NodeId, inert: bool) {
        let Some(node) = self.doc.nodes.get_mut(node_id) else {
            return;
        };
        if node.flags.in_inert_document() == inert {
            return;
        }
        node.flags.set(NodeFlags::IN_INERT_DOCUMENT, inert);
        let is_img = node
            .element_data()
            .is_some_and(|e| e.name.local == local_name!("img"));
        let is_img = is_img || self.doc.shows_svg_picture(node_id);
        if !inert && is_img && !self.doc.image_known(node_id) {
            self.load_image(node_id);
        }
    }

    /// acrender: whether attribute `name` of `node_id` says what picture an SVG `<image>` shows
    fn is_svg_link(&self, node_id: NodeId, name: &QualName) -> bool {
        matches!(&*name.local, "href" | "xlink:href" | "crossorigin")
            && self.doc.shows_svg_picture(node_id)
    }

    fn load_image(&mut self, target_id: NodeId) {
        // acrender: an image in a document without a browsing context is not fetched (HTML
        // "update the image data" step 1); it loads once the element is adopted into one
        if !self.doc.has_browsing_context(target_id) {
            return;
        }
        let node = &self.doc.nodes[target_id];
        if let Some(raw_src) = node.element_data().and_then(|e| e.image_source()) {
            if !raw_src.is_empty() {
                let tried = raw_src.to_owned();
                let cors = ImageKey::cors_of(node.attr(local_name!("crossorigin")));
                let src = self.doc.resolve_url(raw_src);
                if let Some(element) = self.doc.nodes[target_id].element_data_mut() {
                    element.image_tried = Some(tried);
                }
                let Some(src) = src else {
                    return;
                };
                let key = ImageKey::new(src.as_str(), cors);

                // Check cache first
                if let Some(cached_image) = self.doc.image_cache.get(&key) {
                    self.doc.net_provider.reused(&src, "image");
                    #[cfg(feature = "tracing")]
                    tracing::info!("Loading image {} from cache", key.url);
                    let node = &mut self.doc.nodes[target_id];
                    let element = node.element_data_mut().unwrap();
                    element.special_data =
                        SpecialElementData::Image(Box::new(cached_image.clone()));
                    element.image_loads += 1; // acrender: see ElementData::image_loads
                    element.repaint(); // acrender
                    node.clear_layout_cache();
                    node.insert_damage(ALL_DAMAGE);
                    return;
                }

                // Check if there's already a pending request for this URL
                if let Some(waiting_list) = self.doc.pending_images.get_mut(&key) {
                    self.doc.net_provider.reused(&src, "image");
                    #[cfg(feature = "tracing")]
                    tracing::info!(
                        "Image {} already pending, queueing node {target_id}",
                        key.url
                    );
                    waiting_list.push((target_id, ImageType::Image));
                    return;
                }

                // Start fetch and track as pending
                #[cfg(feature = "tracing")]
                tracing::info!("Fetching image {}", key.url);
                self.doc
                    .pending_images
                    .insert(key, vec![(target_id, ImageType::Image)]);

                let handler = ImageHandler::new(&src, cors, self.doc.prefers_dark())
                    .parsing_into(self.doc.svg_images()); // acrender
                self.doc.net_provider.fetch(
                    self.doc.id(),
                    self.doc.build_request(src),
                    ResourceHandler::boxed(
                        self.doc.tx.clone(),
                        None, // Don't pass node_id, we'll handle it via pending_images
                        self.doc.shell_provider.clone(),
                        handler,
                    ),
                );
            }
        }
    }

    fn load_iframe(&mut self, target_id: NodeId) {
        // acrender: see DocumentConfig::skip_iframe_content
        if self.doc.skip_iframe_content {
            return;
        }
        if self.doc.subdocument_depth >= crate::iframe::MAX_SUBDOCUMENT_DEPTH {
            #[cfg(feature = "tracing")]
            tracing::warn!(
                "Not loading iframe: max sub-document nesting depth ({}) reached",
                crate::iframe::MAX_SUBDOCUMENT_DEPTH
            );
            return;
        }

        let node = &self.doc.nodes[target_id];
        let Some(element) = node.element_data() else {
            return;
        };

        // `srcdoc` takes precedence over `src`
        if let Some(srcdoc) = element.attr(local_name!("srcdoc")) {
            let srcdoc = srcdoc.to_string();
            self.doc.load_iframe_srcdoc(target_id, &srcdoc);
            return;
        }

        let Some(raw_src) = element.attr(local_name!("src")) else {
            return;
        };
        if raw_src.is_empty() {
            return;
        }
        let Some(url) = self.doc.url.resolve_relative(raw_src) else {
            #[cfg(feature = "tracing")]
            tracing::warn!("Not loading iframe: could not resolve url {raw_src}");
            return;
        };
        self.doc.start_iframe_load(target_id, url);
    }

    // acrender: the early return is only needless without file-input
    #[cfg_attr(not(feature = "file-input"), allow(clippy::needless_return))]
    /// acrender: gives a button input exactly one child, the text of its label (see
    /// [`button_input_label`]), and takes a former button's label away; called on insertion and
    /// when its `value` or `type` changes. A button input's children (it is void) are only ever
    /// this label
    fn sync_button_input_label(&mut self, input_id: NodeId) {
        let Some(data) = self.doc.nodes[input_id].element_data() else {
            return;
        };
        if data.name.local != local_name!("input") {
            return;
        }
        let label = button_input_label(data).map(str::to_owned);
        let children = self.child_ids(input_id);
        let only_text = match children.as_slice() {
            [only] => self.doc.nodes[*only].text_data().is_some().then_some(*only),
            _ => None,
        };
        match (label, only_text) {
            (Some(label), Some(text)) => self.set_node_text(text, &label),
            (Some(label), None) => {
                self.remove_and_drop_all_children(input_id);
                let text = self.create_text_node(&label);
                self.append_children(input_id, &[text]);
            }
            // acrender: a former button's label; a file input's own children are elements and stay
            (None, _)
                if !children.is_empty()
                    && children
                        .iter()
                        .all(|child| self.doc.nodes[*child].text_data().is_some()) =>
            {
                self.remove_and_drop_all_children(input_id)
            }
            (None, _) => {}
        }
    }

    fn process_button_input(&mut self, target_id: NodeId) {
        let node = &self.doc.nodes[target_id];
        let Some(data) = node.element_data() else {
            return;
        };

        let tagname: &str = data.name.local.as_ref();

        if tagname == "input" && button_input_label(data).is_some() {
            self.sync_button_input_label(target_id);
            return;
        }
        #[cfg(feature = "file-input")]
        if let ("input", Some("file")) = (tagname, data.attr(local_name!("type"))) {
            let button_id = self.create_element(
                qual_name!("button", html),
                vec![
                    Attribute {
                        name: qual_name!("type", html),
                        value: "button".to_string(),
                    },
                    Attribute {
                        name: qual_name!("tabindex", html),
                        value: "-1".to_string(),
                    },
                ],
            );
            let label_id = self.create_element(qual_name!("label", html), vec![]);
            let text_id = self.create_text_node("No File Selected");
            let button_text_id = self.create_text_node("Browse");
            self.append_children(target_id, &[button_id, label_id]);
            self.append_children(label_id, &[text_id]);
            self.append_children(button_id, &[button_text_id]);
        }
    }
}

/// Set 'checked' state on an input based on given attributevalue
fn set_input_checked_state(element: &mut ElementData, value: String) {
    let Ok(checked) = value.parse() else {
        return;
    };
    match element.special_data {
        SpecialElementData::CheckboxInput(_) => element.set_checkbox_input_checked(checked),
        // If we have just constructed the element, set the node attribute,
        // and NodeSpecificData will be created from that later
        // this simulates the checked attribute being set in html,
        // and the element's checked property being set from that
        SpecialElementData::None => element.attrs.push(Attribute {
            name: qual_name!("checked", html),
            value: checked.to_string(),
        }),
        _ => {}
    }
}

/// Type that allows mutable access to the viewport
/// And syncs it back to stylist on drop.
pub struct ViewportMut<'doc> {
    doc: &'doc mut BaseDocument,
    initial_viewport: Viewport,
}

/// acrender: the label a button input shows: its `value`, else a submit or reset button's default
/// label, as Chrome does (https://html.spec.whatwg.org/#submit-button-state-(type=submit)); `None`
/// for an element that is not a button input. The label is there even when empty: the button
/// keeps a line for it (inline layout)
fn button_input_label(element: &ElementData) -> Option<&str> {
    let kind = element.attr(local_name!("type")).and_then(|t| {
        ["button", "submit", "reset"]
            .into_iter()
            .find(|kind| t.eq_ignore_ascii_case(kind))
    })?;
    Some(match (element.attr(local_name!("value")), kind) {
        (Some(value), _) => value,
        (None, "submit") => "Submit",
        (None, "reset") => "Reset",
        (None, _) => "",
    })
}

impl ViewportMut<'_> {
    pub fn new(doc: &mut BaseDocument) -> ViewportMut<'_> {
        let initial_viewport = doc.viewport.clone();
        ViewportMut {
            doc,
            initial_viewport,
        }
    }
}
impl Deref for ViewportMut<'_> {
    type Target = Viewport;

    fn deref(&self) -> &Self::Target {
        &self.doc.viewport
    }
}
impl DerefMut for ViewportMut<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.doc.viewport
    }
}
impl Drop for ViewportMut<'_> {
    fn drop(&mut self) {
        if self.doc.viewport == self.initial_viewport {
            return;
        }

        let changes = DeviceChanges::from_viewports(&self.initial_viewport, &self.doc.viewport);
        self.doc.queue_device_changes(changes);
    }
}

#[cfg(test)]
mod test {
    use crate::{ElementState, MediaType};

    use std::sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    };

    use crate::traits::shell::{ColorScheme, ShellProvider, Viewport};

    use crate::{Attribute, BaseDocument, DocumentConfig, ElementData, NodeData, qual_name};

    #[test]
    fn media_type_defaults_to_screen() {
        let document = BaseDocument::new(DocumentConfig::default());
        assert_eq!(*document.media_type(), MediaType::Screen);
        assert!(!document.acss.engine.borrow().device().print);
    }

    #[test]
    fn media_type_honors_config() {
        let document = BaseDocument::new(DocumentConfig {
            media_type: Some(MediaType::Print),
            ..Default::default()
        });
        assert_eq!(*document.media_type(), MediaType::Print);
        assert!(document.acss.engine.borrow().device().print);
    }

    #[test]
    fn set_media_type_updates_the_device() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        assert!(!document.acss.engine.borrow().device().print);

        document.set_media_type(MediaType::Print);
        assert_eq!(*document.media_type(), MediaType::Print);
        document.flush_pending_device_changes();
        assert!(document.acss.engine.borrow().device().print);
    }

    #[test]
    fn mutator_remove_disabled() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "".into(),
            }],
        ))));

        let node = document.get_node(id).unwrap();
        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is not enabled yet"
        );

        let mut mutator = document.mutate();
        mutator.clear_attribute(id, qual_name!("disabled"));
        drop(mutator);

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is no longer disabled"
        );
        assert!(
            node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );
    }

    #[test]
    fn mutator_set_disabled() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![],
        ))));

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );

        let mut mutator = document.mutate();
        mutator.set_attribute(id, qual_name!("disabled"), "");
        drop(mutator);

        let node = document.get_node(id).unwrap();

        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is no longer enabled enabled"
        );
    }

    #[test]
    fn mutator_set_disabled_invalid_node() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let id = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("a"),
            vec![],
        ))));

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );

        let mut mutator = document.mutate();
        mutator.set_attribute(id, qual_name!("disabled"), "");
        drop(mutator);

        let node = document.get_node(id).unwrap();
        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "form node is not disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is enabled"
        );
    }

    #[test]
    fn mutator_id_attribute_updates_id_map() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;

        let node_id = {
            let mut mutator = document.mutate();
            let node_id = mutator.create_element(
                qual_name!("div"),
                vec![Attribute {
                    name: qual_name!("id"),
                    value: "old".into(),
                }],
            );
            mutator.append_children(root_id, &[node_id]);
            node_id
        };
        assert_eq!(document.get_element_by_id("old"), Some(node_id));

        {
            let mut mutator = document.mutate();
            mutator.set_attribute(node_id, qual_name!("id"), "new");
        }
        assert_eq!(document.get_element_by_id("new"), Some(node_id));
        assert_eq!(document.get_element_by_id("old"), None);

        {
            let mut mutator = document.mutate();
            mutator.clear_attribute(node_id, qual_name!("id"));
        }
        assert_eq!(document.get_element_by_id("new"), None);
    }

    #[test]
    fn get_element_by_id_duplicate_ids_first_in_tree_order_wins() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;

        let (first_id, second_id) = {
            let mut mutator = document.mutate();
            let first_id = mutator.create_element(qual_name!("div"), vec![]);
            let second_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.append_children(root_id, &[first_id, second_id]);
            // Assign the id to the later node first so that insertion order
            // differs from tree order
            mutator.set_attribute(second_id, qual_name!("id"), "dup");
            mutator.set_attribute(first_id, qual_name!("id"), "dup");
            (first_id, second_id)
        };
        assert_eq!(document.get_element_by_id("dup"), Some(first_id));

        {
            let mut mutator = document.mutate();
            mutator.remove_node(first_id);
        }
        assert_eq!(document.get_element_by_id("dup"), Some(second_id));
    }

    #[test]
    fn named_element_follows_ids_and_the_names_of_forms_images_embeds_and_objects() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let root_id = document.root_node().id;
        let (div, img, p, detached) = {
            let mut mutator = document.mutate();
            let div = mutator.create_element(qual_name!("div", html), vec![]);
            let img = mutator.create_element(
                qual_name!("img", html),
                vec![Attribute {
                    name: qual_name!("name"),
                    value: "a".into(),
                }],
            );
            let p = mutator.create_element(
                qual_name!("p", html),
                vec![Attribute {
                    name: qual_name!("name"),
                    value: "b".into(),
                }],
            );
            let detached = mutator.create_element(
                qual_name!("form", html),
                vec![Attribute {
                    name: qual_name!("name"),
                    value: "c".into(),
                }],
            );
            mutator.append_children(root_id, &[div, img, p]);
            (div, img, p, detached)
        };
        let _ = (p, detached);
        assert_eq!(document.named_element("a"), Some(img));
        assert_eq!(
            document.named_element("b"),
            None,
            "a p's name is not a window name"
        );
        assert_eq!(document.named_element("c"), None, "not in the document");
        let svg_img = {
            let mut mutator = document.mutate();
            let svg_img = mutator.create_element(
                qual_name!("img"),
                vec![Attribute {
                    name: qual_name!("name"),
                    value: "d".into(),
                }],
            );
            mutator.append_children(root_id, &[svg_img]);
            svg_img
        };
        let _ = svg_img;
        assert_eq!(document.named_element("d"), None, "only HTML elements");
        {
            let mut mutator = document.mutate();
            mutator.set_attribute(div, qual_name!("id"), "a");
        }
        assert_eq!(
            document.named_element("a"),
            Some(div),
            "an earlier element by id wins"
        );
        {
            let mut mutator = document.mutate();
            mutator.clear_attribute(div, qual_name!("id"));
            mutator.set_attribute(img, qual_name!("name"), "z");
        }
        assert_eq!(document.named_element("a"), None);
        assert_eq!(document.named_element("z"), Some(img));
        {
            let mut mutator = document.mutate();
            mutator.clear_attribute(img, qual_name!("name"));
        }
        assert_eq!(document.named_element("z"), None);
        {
            let mut mutator = document.mutate();
            mutator.set_attribute(img, qual_name!("name"), "z");
            mutator.remove_node(img);
        }
        assert_eq!(
            document.named_element("z"),
            None,
            "removed from the document"
        );
    }

    #[derive(Default)]
    struct RedrawShell {
        redraw_requests: AtomicUsize,
    }

    impl ShellProvider for RedrawShell {
        fn request_redraw(&self) {
            self.redraw_requests.fetch_add(1, Ordering::Relaxed);
        }
    }

    #[test]
    fn mutator_requests_redraw_only_after_mutation() {
        let shell = Arc::new(RedrawShell::default());
        let mut document = BaseDocument::new(DocumentConfig {
            shell_provider: Some(shell.clone()),
            ..Default::default()
        });
        let root_id = document.root_node().id;

        {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("span"), vec![]);
            mutator.append_children(parent_id, &[child_id]);
            mutator.remove_and_drop_all_children(parent_id);
            mutator.set_attribute(parent_id, qual_name!("id"), "detached");
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 0);

        {
            let mutator = document.mutate();
            assert_eq!(mutator.child_ids(root_id).len(), 0);
        }

        {
            let mut mutator = document.mutate();
            let node_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.append_children(root_id, &[node_id]);
            mutator.set_attribute(node_id, qual_name!("id"), "in-document");
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 1);

        {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("span"), vec![]);
            mutator.append_children(root_id, &[parent_id]);
            mutator.append_children(parent_id, &[child_id]);
            mutator.remove_and_drop_all_children(parent_id);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);

        {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("span"), vec![]);
            let detached_target_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.append_children(root_id, &[parent_id]);
            mutator.append_children(parent_id, &[child_id]);
            assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);
            mutator.append_children(detached_target_id, &[child_id]);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 3);
    }

    #[test]
    fn moving_subtree_out_of_document_clears_in_document_flag() {
        let shell = Arc::new(RedrawShell::default());
        let mut document = BaseDocument::new(DocumentConfig {
            shell_provider: Some(shell.clone()),
            ..Default::default()
        });
        let root_id = document.root_node().id;
        let (child_id, grandchild_id, detached_parent_id) = {
            let mut mutator = document.mutate();
            let in_document_parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let child_id = mutator.create_element(qual_name!("div"), vec![]);
            let grandchild_id = mutator.create_element(qual_name!("span"), vec![]);
            let detached_parent_id = mutator.create_element(qual_name!("section"), vec![]);
            mutator.append_children(root_id, &[in_document_parent_id]);
            mutator.append_children(in_document_parent_id, &[child_id]);
            mutator.append_children(child_id, &[grandchild_id]);
            (child_id, grandchild_id, detached_parent_id)
        };
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 1);
        assert!(document.get_node(child_id).unwrap().flags.is_in_document());
        assert!(
            document
                .get_node(grandchild_id)
                .unwrap()
                .flags
                .is_in_document()
        );

        {
            let mut mutator = document.mutate();
            mutator.append_children(detached_parent_id, &[child_id]);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);
        assert!(!document.get_node(child_id).unwrap().flags.is_in_document());
        assert!(
            !document
                .get_node(grandchild_id)
                .unwrap()
                .flags
                .is_in_document()
        );

        {
            let mut mutator = document.mutate();
            mutator.set_attribute(child_id, qual_name!("id"), "detached");
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 2);

        {
            let mut mutator = document.mutate();
            mutator.append_children(root_id, &[child_id]);
        }
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), 3);
        assert!(document.get_node(child_id).unwrap().flags.is_in_document());
        assert!(
            document
                .get_node(grandchild_id)
                .unwrap()
                .flags
                .is_in_document()
        );
    }

    #[test]
    fn style_property_updates_nested_layout() {
        let mut document = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = document.root_node().id;

        let mover_id = {
            let mut mutator = document.mutate();
            let parent_id = mutator.create_element(qual_name!("div"), vec![]);
            let mover_id = mutator.create_element(qual_name!("div"), vec![]);
            mutator.set_style_property(parent_id, "position", "relative");
            mutator.set_style_property(parent_id, "width", "800px");
            mutator.set_style_property(parent_id, "height", "600px");
            mutator.set_style_property(mover_id, "position", "absolute");
            mutator.set_style_property(mover_id, "left", "0px");
            mutator.set_style_property(mover_id, "top", "0px");
            mutator.append_children(parent_id, &[mover_id]);
            mutator.append_children(root_id, &[parent_id]);
            mover_id
        };

        document.resolve(0.0);
        assert_eq!(
            document
                .get_node(mover_id)
                .unwrap()
                .final_layout()
                .location
                .x,
            0.0
        );

        {
            let mut mutator = document.mutate();
            mutator.set_style_property(mover_id, "left", "120px");
        }

        document.resolve(0.0);
        assert_eq!(
            document
                .get_node(mover_id)
                .unwrap()
                .final_layout()
                .location
                .x,
            120.0
        );
    }

    /// acrender: a document with `css` in a <style>, and its <html> element
    fn styled_document(css: &str) -> (BaseDocument, crate::NodeId) {
        let mut document = BaseDocument::new(DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..Default::default()
        });
        let root_id = document.root_node().id;
        let html = {
            let mut mutator = document.mutate();
            let html = mutator.create_element(qual_name!("html", html), vec![]);
            let style = mutator.create_element(qual_name!("style", html), vec![]);
            let text = mutator.create_text_node(css);
            mutator.append_children(style, &[text]);
            mutator.append_children(html, &[style]);
            mutator.append_children(root_id, &[html]);
            html
        };
        document.resolve(0.0);
        (document, html)
    }

    /// acrender: `count` divs appended to `parent`
    fn divs(
        document: &mut BaseDocument,
        parent: crate::NodeId,
        count: usize,
    ) -> Vec<crate::NodeId> {
        let mut mutator = document.mutate();
        let ids: Vec<_> = (0..count)
            .map(|_| mutator.create_element(qual_name!("div", html), vec![]))
            .collect();
        mutator.append_children(parent, &ids);
        ids
    }

    fn width(document: &BaseDocument, id: crate::NodeId) -> f32 {
        document.get_node(id).unwrap().final_layout().size.width
    }

    fn set(document: &mut BaseDocument, id: crate::NodeId, name: &str, value: Option<&str>) {
        let name = qual_name(name);
        {
            let mut mutator = document.mutate();
            match value {
                Some(value) => mutator.set_attribute(id, name, value),
                None => mutator.clear_attribute(id, name),
            }
        }
        document.resolve(0.0);
    }

    fn qual_name(name: &str) -> crate::QualName {
        crate::QualName::new(None, markup5ever::ns!(), name.into())
    }

    #[test]
    fn attribute_restyle_reaches_later_siblings() {
        let (mut document, html) =
            styled_document(".a { width: 10px } .on + .a { width: 20px } .on ~ .b { width: 30px }");
        let ids = divs(&mut document, html, 4);
        let (x, a, y, b) = (ids[0], ids[1], ids[2], ids[3]);
        set(&mut document, a, "class", Some("a"));
        set(&mut document, b, "class", Some("b"));
        assert_eq!((width(&document, a), width(&document, b)), (10.0, 800.0));

        let unrelated = document.get_node(y).unwrap().style().unwrap().clone();
        set(&mut document, x, "class", Some("on"));
        assert_eq!((width(&document, a), width(&document, b)), (20.0, 30.0));
        // The parent's subtree is not restyled: a sibling no selector cares about keeps its style
        let after = document.get_node(y).unwrap().style().unwrap().clone();
        assert!(std::sync::Arc::ptr_eq(&unrelated, &after));

        set(&mut document, x, "class", None);
        assert_eq!((width(&document, a), width(&document, b)), (10.0, 800.0));
    }

    #[test]
    fn added_attribute_restyles_descendants() {
        let (mut document, html) = styled_document("[data-open] .kid { width: 40px }");
        let parent = divs(&mut document, html, 1)[0];
        let kid = divs(&mut document, parent, 1)[0];
        set(&mut document, kid, "class", Some("kid"));
        assert_eq!(width(&document, kid), 800.0);

        set(&mut document, parent, "data-open", Some(""));
        assert_eq!(width(&document, kid), 40.0);
        set(&mut document, parent, "data-open", None);
        assert_eq!(width(&document, kid), 800.0);
    }

    #[test]
    fn attribute_restyle_reaches_has_anchors() {
        let (mut document, html) =
            styled_document(".host:has(.hit) { width: 50px } .prev:has(+ .hit) { width: 60px }");
        let host = divs(&mut document, html, 1)[0];
        let ids = divs(&mut document, host, 2);
        let (prev, kid) = (ids[0], ids[1]);
        set(&mut document, host, "class", Some("host"));
        set(&mut document, prev, "class", Some("prev"));
        assert_eq!(
            (width(&document, host), width(&document, prev)),
            (800.0, 800.0)
        );

        set(&mut document, kid, "class", Some("hit"));
        assert_eq!(
            (width(&document, host), width(&document, prev)),
            (50.0, 60.0)
        );
        set(&mut document, kid, "class", None);
        assert_eq!(
            (width(&document, host), width(&document, prev)),
            (800.0, 800.0)
        );
    }

    #[test]
    fn attribute_restyle_reaches_nth_of_siblings() {
        let (mut document, html) = styled_document(":nth-child(1 of .sel) { width: 70px }");
        let ids = divs(&mut document, html, 2);
        set(&mut document, ids[1], "class", Some("sel"));
        assert_eq!(
            (width(&document, ids[0]), width(&document, ids[1])),
            (800.0, 70.0)
        );
        set(&mut document, ids[0], "class", Some("sel"));
        assert_eq!(
            (width(&document, ids[0]), width(&document, ids[1])),
            (70.0, 800.0)
        );
    }

    #[test]
    fn unchanged_attribute_is_not_a_mutation() {
        let shell = Arc::new(RedrawShell::default());
        let mut document = BaseDocument::new(DocumentConfig {
            shell_provider: Some(shell.clone()),
            ..Default::default()
        });
        let root_id = document.root_node().id;
        let div = {
            let mut mutator = document.mutate();
            let div = mutator.create_element(qual_name!("div", html), vec![]);
            mutator.append_children(root_id, &[div]);
            mutator.set_attribute(div, qual_name!("title"), "a");
            div
        };
        let before = shell.redraw_requests.load(Ordering::Relaxed);
        document
            .mutate()
            .set_attribute(div, qual_name!("title"), "a");
        document.mutate().clear_attribute(div, qual_name!("lang"));
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), before);
        document
            .mutate()
            .set_attribute(div, qual_name!("title"), "b");
        assert_eq!(shell.redraw_requests.load(Ordering::Relaxed), before + 1);
    }

    #[test]
    fn nested_inline_pseudo_elements_are_built() {
        let (mut document, html) =
            styled_document(".i::before { content: \"x\"; display: inline-block; width: 70px }");
        let p = divs(&mut document, html, 1)[0];
        let (span, i) = {
            let mut mutator = document.mutate();
            let span = mutator.create_element(qual_name!("span", html), vec![]);
            let i = mutator.create_element(qual_name!("i", html), vec![]);
            mutator.append_children(span, &[i]);
            mutator.append_children(p, &[span]);
            (span, i)
        };
        let _ = span;
        set(&mut document, i, "class", Some("i"));
        let before = document
            .get_node(i)
            .unwrap()
            .before()
            .expect("::before built");
        assert_eq!(width(&document, before), 70.0);
    }

    #[test]
    fn resolve_without_changes_skips_layout() {
        let (mut document, html) = styled_document(".w { width: 10px }");
        let div = divs(&mut document, html, 1)[0];
        document.resolve(0.0);
        let generation = document.nodes.geometry_generation();
        document.resolve(0.0);
        assert_eq!(document.nodes.geometry_generation(), generation);

        // A repaint-only change still does not lay out
        set(&mut document, div, "style", Some("color: red"));
        assert_eq!(document.nodes.geometry_generation(), generation);

        set(&mut document, div, "class", Some("w"));
        assert!(document.nodes.geometry_generation() > generation);
        assert_eq!(width(&document, div), 10.0);

        // A new viewport lays out again even though no style changed
        let generation = document.nodes.geometry_generation();
        document.set_viewport(Viewport::new(400, 300, 1.0, ColorScheme::Light));
        document.resolve(0.0);
        assert!(document.nodes.geometry_generation() > generation);
        assert_eq!(width(&document, html), 400.0);
    }

    #[test]
    fn singular_transform_is_not_hit() {
        let (mut document, html) =
            styled_document("div { width: 100px; height: 100px } .z { transform: scale(0) }");
        let div = divs(&mut document, html, 1)[0];
        document.resolve(0.0);
        assert_eq!(document.hit(10.0, 10.0).map(|h| h.node_id), Some(div));

        set(&mut document, div, "class", Some("z"));
        assert_ne!(document.hit(10.0, 10.0).map(|h| h.node_id), Some(div));
    }

    #[test]
    fn skip_iframe_content_fetches_nothing() {
        use crate::traits::net::{NetHandler, NetProvider, Request};

        struct Count(AtomicUsize);
        impl NetProvider for Count {
            fn fetch(&self, _: usize, _: Request, _: Box<dyn NetHandler>) {
                self.0.fetch_add(1, Ordering::Relaxed);
            }
        }
        for (skip, fetches) in [(true, 0), (false, 1)] {
            let net = Arc::new(Count(AtomicUsize::new(0)));
            let mut document = BaseDocument::new(DocumentConfig {
                net_provider: Some(net.clone()),
                base_url: Some("http://test.local/".into()),
                skip_iframe_content: skip,
                ..Default::default()
            });
            let root_id = document.root_node().id;
            let mut mutator = document.mutate();
            let iframe = mutator.create_element(qual_name!("iframe", html), vec![]);
            mutator.set_attribute(iframe, qual_name!("src"), "acde:window/1");
            mutator.append_children(root_id, &[iframe]);
            drop(mutator);
            assert_eq!(net.0.load(Ordering::Relaxed), fetches);
        }
    }

    struct CountedFetches(Mutex<Vec<String>>);
    impl crate::traits::net::NetProvider for CountedFetches {
        fn fetch(
            &self,
            _: usize,
            request: crate::traits::net::Request,
            _: Box<dyn crate::traits::net::NetHandler>,
        ) {
            self.0.lock().unwrap().push(request.url.path().to_owned());
        }
    }

    fn counted_document() -> (BaseDocument, Arc<CountedFetches>) {
        let net = Arc::new(CountedFetches(Mutex::new(Vec::new())));
        let document = BaseDocument::new(DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("http://test.local/".into()),
            ..Default::default()
        });
        (document, net)
    }

    fn fetched(net: &CountedFetches) -> Vec<String> {
        net.0.lock().unwrap().clone()
    }

    #[test]
    fn image_in_inert_document_loads_once_adopted() {
        let (mut document, net) = counted_document();
        let root_id = document.root_node().id;
        let mut mutator = document.mutate();
        let own = mutator.create_element(qual_name!("img", html), vec![]);
        mutator.set_attribute(own, qual_name!("src"), "/own.png");
        let [inert, appended] = [(); 2].map(|_| {
            let img = mutator.create_element(qual_name!("img", html), vec![]);
            mutator.set_in_inert_document(img, true);
            img
        });
        mutator.set_attribute(inert, qual_name!("src"), "/inert.png");
        mutator.set_attribute(appended, qual_name!("src"), "/appended.png");
        drop(mutator);
        assert_eq!(
            fetched(&net),
            ["/own.png"],
            "an image out of the page's document loads, one in an inert one does not"
        );

        let mut mutator = document.mutate();
        mutator.set_in_inert_document(inert, false);
        mutator.append_children(root_id, &[appended]);
        mutator.set_in_inert_document(appended, false);
        mutator.set_in_inert_document(own, false);
        drop(mutator);
        assert_eq!(
            fetched(&net),
            ["/own.png", "/inert.png", "/appended.png"],
            "adopted into the page's document, each loads once"
        );
    }

    #[test]
    fn image_in_template_contents_loads_once_inserted() {
        let (mut document, net) = counted_document();
        let root_id = document.root_node().id;
        let mut mutator = document.mutate();
        let template = mutator.create_element(qual_name!("template", html), vec![]);
        mutator.append_children(root_id, &[template]);
        let contents = mutator.template_contents(template);
        let img = mutator.create_element(qual_name!("img", html), vec![]);
        mutator.append_children(contents, &[img]);
        mutator.set_attribute(img, qual_name!("src"), "/template.png");
        drop(mutator);
        assert!(fetched(&net).is_empty());

        let mut mutator = document.mutate();
        mutator.append_children(root_id, &[img]);
        drop(mutator);
        assert_eq!(fetched(&net), ["/template.png"]);
    }

    #[test]
    fn inline_element_restyle_repaints_its_inline_root() {
        let (mut document, html) = styled_document(".red { color: red }");
        let p = divs(&mut document, html, 1)[0];
        let i = {
            let mut mutator = document.mutate();
            let b = mutator.create_element(qual_name!("b", html), vec![]);
            let i = mutator.create_element(qual_name!("i", html), vec![]);
            let text = mutator.create_text_node("text");
            mutator.append_children(i, &[text]);
            mutator.append_children(b, &[i]);
            mutator.append_children(p, &[b]);
            i
        };
        document.resolve(0.0);
        let epoch = |d: &BaseDocument| d.get_node(p).unwrap().element_data().unwrap().paint_epoch;
        let before = epoch(&document);
        set(&mut document, i, "class", Some("red"));
        assert!(epoch(&document) > before);
    }

    mod deep {
        use crate::{BaseDocument, DocumentConfig, NodeId, qual_name};

        const DEPTH: usize = 10_000;

        fn connected_body(document: &mut BaseDocument) -> NodeId {
            let root = document.root_node().id;
            let mut m = document.mutate();
            let html = m.create_element(qual_name!("html"), vec![]);
            let body = m.create_element(qual_name!("body"), vec![]);
            m.append_children(root, &[html]);
            m.append_children(html, &[body]);
            body
        }

        /// A detached chain of `DEPTH` divs with a text node at the bottom: its top and the div under the top.
        fn detached(document: &mut BaseDocument) -> (NodeId, NodeId) {
            let mut m = document.mutate();
            let mut inside = m.create_text_node("x");
            let mut below = inside;
            for _ in 0..DEPTH {
                let div = m.create_element(qual_name!("div"), vec![]);
                m.append_children(div, &[inside]);
                below = inside;
                inside = div;
            }
            (inside, below)
        }

        fn height(document: &BaseDocument, mut at: NodeId) -> usize {
            let mut height = 0;
            while let Some(&child) = document.get_node(at).and_then(|n| n.children.first()) {
                at = child;
                height += 1;
            }
            height
        }

        #[test]
        fn a_deep_detached_subtree_goes_into_the_document_and_back_out() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let body = connected_body(&mut document);
            let (top, _) = detached(&mut document);
            document.mutate().append_children(body, &[top]);
            assert!(document.get_node(top).unwrap().flags.is_in_document());
            assert_eq!(height(&document, body), DEPTH + 1);
            document.mutate().remove_node(top);
            assert!(!document.get_node(top).unwrap().flags.is_in_document());
            assert_eq!(height(&document, top), DEPTH);
        }

        #[test]
        fn a_node_is_taken_out_of_a_deep_detached_subtree() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let (top, below) = detached(&mut document);
            document.mutate().remove_node(below);
            assert!(document.get_node(top).unwrap().children.is_empty());
            assert_eq!(height(&document, below), DEPTH - 1);
        }

        #[test]
        fn the_children_of_a_deep_detached_subtree_are_dropped() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let (top, below) = detached(&mut document);
            document.mutate().remove_and_drop_all_children(top);
            assert!(document.get_node(top).unwrap().children.is_empty());
            assert!(document.get_node(below).is_none());
        }

        #[test]
        fn a_deep_tree_built_in_the_document_a_node_at_a_time_is_removed_and_dropped() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let body = connected_body(&mut document);
            let mut m = document.mutate();
            let mut at = body;
            let mut first = None;
            for _ in 0..DEPTH {
                let div = m.create_element(qual_name!("div"), vec![]);
                m.append_children(at, &[div]);
                first.get_or_insert(div);
                at = div;
            }
            drop(m);
            let first = first.unwrap();
            assert_eq!(height(&document, body), DEPTH);
            document.mutate().remove_node(first);
            assert!(document.get_node(body).unwrap().children.is_empty());
            document.mutate().remove_and_drop_node(first);
            assert!(document.get_node(first).is_none() && document.get_node(at).is_none());
        }

        #[test]
        fn a_deep_detached_subtree_gives_its_text_content() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let mut m = document.mutate();
            let mut top = m.create_text_node("x");
            for _ in 0..10 * DEPTH {
                let div = m.create_element(qual_name!("div"), vec![]);
                m.append_children(div, &[top]);
                top = div;
            }
            drop(m);
            assert_eq!(document.get_node(top).unwrap().text_content(), "x");
        }

        #[test]
        fn a_deep_detached_subtree_is_cloned() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let (top, _) = detached(&mut document);
            let copy = document.mutate().deep_clone_node(top);
            assert_eq!(height(&document, copy), DEPTH);
            let mut at = copy;
            while let Some(&child) = document.get_node(at).unwrap().children.first() {
                assert_eq!(document.get_node(child).unwrap().parent, Some(at));
                at = child;
            }
            assert_eq!(document.get_node(copy).unwrap().text_content(), "x");
            assert_ne!(at, top);
        }

        #[test]
        fn a_deep_detached_subtree_is_dropped() {
            let mut document = BaseDocument::new(DocumentConfig::default());
            let (top, below) = detached(&mut document);
            document.mutate().remove_and_drop_node(top);
            assert!(document.get_node(top).is_none() && document.get_node(below).is_none());
        }
    }
}
