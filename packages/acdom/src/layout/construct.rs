use crate::generated::GeneratedImage;
use crate::layout::editable::holds_line_when_empty;
use crate::layout::text_transform::CaseTransform;
use crate::text_fonts::Fonts;
use crate::traits::node_id::NodeId;
use acss::values::text::OverflowSide;
use core::str;
use std::sync::{Arc, PoisonError};

use markup5ever::{LocalName, QualName, local_name, ns};
use parley::StyleProperty;

use super::display::{Display, DisplayInside, DisplayOutside};
use thin_vec::ThinVec;

use crate::{
    BaseDocument, ElementData, Node, NodeData, acss_to_parley,
    generated::Piece,
    image_request::ImageUpdate,
    layout::damage::{
        CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC, sort_layout_children_by_order,
    },
    node::{
        InputPart, ListItemLayoutPosition, NodeFlags, NodeKind, SpecialElementData, TextBrush,
        TextInputData, TextLayout,
    },
    qual_name,
};

use super::{
    damage::ALL_DAMAGE,
    list::{build_marker, push_marker_image},
    replaced::is_inline_box_element,
    split::split_inline,
    table::build_table_context,
};

pub(super) const DUMMY_NAME: QualName = qual_name!("div", html);

#[derive(Clone)]
pub(crate) struct ConstructionTask {
    pub(crate) node_id: NodeId,
    pub(crate) data: ConstructionTaskData,
}

pub(crate) struct ConstructionTaskResult {
    pub(crate) node_id: NodeId,
    pub(crate) data: ConstructionTaskResultData,
}

#[derive(Clone)]
pub(crate) enum ConstructionTaskData {
    InlineLayout(Box<TextLayout>),
}

pub(crate) enum ConstructionTaskResultData {
    InlineLayout(Box<TextLayout>),
}

/// Accumulator threaded through layout-child collection.
///
/// `children` is the list of layout children being built up, and
/// `anonymous_block_id` is the currently-open anonymous block container (if
/// any) that wrapping children are being appended to.
#[derive(Default)]
pub(crate) struct LayoutChildren {
    pub(crate) children: ThinVec<NodeId>,
    pub(crate) anonymous_block_id: Option<NodeId>,
    /// The currently-open anonymous table box that consecutive table parts
    /// outside a table are being appended to (CSS 2.1 §17.2.1)
    pub(crate) anonymous_table_id: Option<NodeId>,
    /// All anonymous boxes (blocks and tables) created while collecting these layout children.
    ///
    /// These are recorded on the container node so they can be deallocated the
    /// next time it is reconstructed.
    pub(crate) anonymous_blocks: ThinVec<NodeId>,
}

impl LayoutChildren {
    /// Append a single layout child.
    pub(super) fn push(&mut self, child_id: NodeId, doc: &mut BaseDocument) {
        self.maybe_push_anon_block(doc);
        self.children.push(child_id);
    }

    /// Append all layout children in `slice`.
    fn extend(&mut self, slice: &[NodeId], doc: &mut BaseDocument) {
        self.maybe_push_anon_block(doc);
        self.children.extend_from_slice(slice);
    }

    fn maybe_push_anon_block(&mut self, doc: &mut BaseDocument) {
        // If anonymous block node only contains whitespace then delete it
        if let Some(anon_id) = self.anonymous_block_id {
            if block_is_only_whitespace(doc, anon_id) {
                // Remove by identity, not pop(): hoisted display:contents
                // children may have been pushed after the anon block.
                if let Some(pos) = self.children.iter().rposition(|id| *id == anon_id) {
                    self.children.remove(pos);
                }
                self.anonymous_blocks.retain(|id| *id != anon_id);
                doc.remove_node_from_tree(anon_id);
            }
        }

        self.anonymous_block_id = None;
        self.anonymous_table_id = None;
    }

    /// acrender: whether the open anonymous block holds inline content, which a float or an
    /// out-of-flow box that follows joins
    pub(super) fn inline_run_open(&self, doc: &BaseDocument) -> bool {
        self.anonymous_block_id
            .is_some_and(|anon_id| !block_is_only_whitespace(doc, anon_id))
    }

    fn push_wrapped(
        &mut self,
        container_node_id: NodeId,
        child_id: NodeId,
        doc: &mut BaseDocument,
    ) {
        let block = self.open_run(container_node_id, doc);
        doc.nodes[block].children.push(child_id);
    }

    /// acrender: puts the out-of-flow box `child_id`, which would be in a line were it not, in an
    /// anonymous block with nothing else, whose line says where it is
    fn push_alone_in_line(
        &mut self,
        container_node_id: NodeId,
        child_id: NodeId,
        doc: &mut BaseDocument,
    ) {
        self.maybe_push_anon_block(doc);
        let block = self.create_anonymous_box(container_node_id, NodeFlags::empty(), doc);
        doc.nodes[block].children.push(child_id);
    }

    /// The open anonymous block, which is opened if there is none
    pub(super) fn open_run(&mut self, container_node_id: NodeId, doc: &mut BaseDocument) -> NodeId {
        self.anonymous_table_id = None;
        let block = self.anonymous_block_id.unwrap_or_else(|| {
            self.create_anonymous_box(container_node_id, NodeFlags::empty(), doc)
        });
        self.anonymous_block_id = Some(block);
        block
    }

    /// Append a table part (row, row group, column, caption, cell) whose parent is not a
    /// table to the open anonymous table, opening one if needed (CSS 2.1 §17.2.1)
    pub(super) fn push_table_part(
        &mut self,
        container_node_id: NodeId,
        child_id: NodeId,
        doc: &mut BaseDocument,
    ) {
        if self.anonymous_table_id.is_none() {
            self.maybe_push_anon_block(doc);
            let table = NodeFlags::IS_ANONYMOUS_TABLE;
            self.anonymous_table_id =
                Some(self.create_anonymous_box(container_node_id, table, doc));
        }
        doc.nodes[self.anonymous_table_id.unwrap()]
            .children
            .push(child_id);
    }

    /// acrender: opens the anonymous block that holds the inside marker of the list item
    /// `container_node_id`, the first of its content, which the inline content that follows joins
    /// (its lines draw the marker: `inline::build`)
    fn open_marker_block(&mut self, container_node_id: NodeId, doc: &mut BaseDocument) {
        let item = doc.nodes[container_node_id]
            .element_data()
            .and_then(|e| e.list_item_data.clone());
        let anon_id = self.create_anonymous_box(container_node_id, NodeFlags::empty(), doc);
        if let Some(element) = doc.nodes[anon_id].element_data_mut() {
            element.list_item_data = item;
        }
        self.anonymous_block_id = Some(anon_id);
    }

    /// acrender: puts `child_id`, which is no box, with the inline content or the parts of a table it is
    /// among; `false` when it is among neither
    fn push_not_displayed(&mut self, child_id: NodeId, doc: &mut BaseDocument) -> bool {
        let open = self.anonymous_table_id.or(self.anonymous_block_id);
        if let Some(open) = open {
            doc.nodes[open].children.push(child_id);
        }
        open.is_some()
    }

    fn create_anonymous_box(
        &mut self,
        container_node_id: NodeId,
        kind: NodeFlags,
        doc: &mut BaseDocument,
    ) -> NodeId {
        let node_id = create_anonymous_box_node(doc, container_node_id, kind);
        self.children.push(node_id);
        self.anonymous_blocks.push(node_id);
        node_id
    }
}

fn block_is_only_whitespace(doc: &BaseDocument, node_id: NodeId) -> bool {
    let node = &doc.nodes[node_id];
    // acrender: the block holding a list item's inside marker has the marker in it
    !has_inside_marker(node)
        && node.children.iter().all(|child_id| {
            let child = &doc.nodes[*child_id];
            child.is_collapsible_whitespace_node() || is_not_displayed(child)
        })
}

/// acrender: whether `node` has `display: none`. It is no box, which among inline content ends no line
/// (`a <script></script> b`) and between the parts of a table does not divide it
fn is_not_displayed(node: &Node) -> bool {
    (node.display_style()).is_some_and(|display| display.is_none())
}

/// acrender: whether `node` is a float or an absolutely or fixed positioned box. Among the
/// children of a block container whose other children mix inline and block-level boxes, such a
/// box goes into the anonymous block holding the inline content before it, if there is one, as
/// Blink's `LayoutBlockFlow::AddChild` puts it: it stays a placeholder on that line, and the
/// inline content after it goes on in the same line instead of starting another anonymous block
/// (an absolutely positioned inline-block, blockified, would otherwise end the line it sits on)
pub(crate) fn joins_inline_run(node: &Node) -> bool {
    node.leaves_the_flow()
}

/// acrender: whether `node` is out of the flow and would be in a line, were it not
fn is_inline_out_of_flow(node: &Node) -> bool {
    node.is_out_of_flow()
        && node.style().is_some_and(|style| {
            Display::from_acss(style.original_display).outside() == DisplayOutside::Inline
        })
}

/// acrender: whether a wrapping policy puts inline-level boxes in anonymous blocks, as a block
/// container's does (a flex or grid container's wraps text only)
fn wraps_inline_boxes(needs_wrap: fn(NodeKind, DisplayOutside) -> bool) -> bool {
    needs_wrap(NodeKind::Element, DisplayOutside::Inline)
}

/// Create an anonymous box of `kind` (no flag: a block) whose style inherits from `parent_id`'s,
/// laid out under it until construction says otherwise. It is no one's layout child or owned
/// anonymous block yet: the caller records it.
pub(crate) fn create_anonymous_box_node(
    doc: &mut BaseDocument,
    parent_id: NodeId,
    kind: NodeFlags,
) -> NodeId {
    const NAME: QualName = QualName {
        prefix: None,
        ns: ns!(html),
        local: local_name!("div"),
    };
    let node_id = doc.create_node(NodeData::AnonymousBlock(Box::new(ElementData::new(
        NAME,
        Vec::new(),
    ))));

    doc.nodes[node_id].flags.insert(kind);
    if doc.nodes[parent_id]
        .flags
        .contains(NodeFlags::IS_IN_DOCUMENT)
    {
        doc.nodes[node_id].flags.insert(NodeFlags::IS_IN_DOCUMENT);
    }
    doc.nodes[node_id].parent = Some(parent_id);
    doc.nodes[node_id].layout_parent.set(Some(parent_id));
    doc.acss_refresh_box(node_id); // acrender
    node_id
}

fn push_children_and_pseudos(layout_children: &mut ThinVec<NodeId>, node: &Node) {
    let boxes = node.boxes_and_pseudos();
    layout_children.extend(boxes.into_iter().filter(|child_id| {
        let child_node = node.with(*child_id);
        child_node.data.kind() != NodeKind::Comment && !child_node.is_in_top_layer()
    }));
}

/// Wrapping policy of the nearest non-contents ancestor container. Children
/// hoisted out of display:contents nodes must be wrapped in anonymous blocks
/// exactly as if they were direct children of that container: without this,
/// a bare text node could end up as the layout child of a block/flex/grid
/// container, which cannot be laid out (text nodes carry no style).
#[derive(Copy, Clone)]
struct WrapContext {
    /// The container whose style anonymous blocks inherit from.
    container_node_id: NodeId,
    needs_wrap: fn(NodeKind, DisplayOutside) -> bool,
}

fn block_item_needs_wrap(child_node_kind: NodeKind, display_outside: DisplayOutside) -> bool {
    child_node_kind == NodeKind::Text || display_outside == DisplayOutside::Inline
}

/// Used for flex/grid containers, and for flow containers whose in-flow
/// children are all out-of-flow (where inline elements are pushed raw, but
/// bare text still cannot be laid out directly).
fn text_item_needs_wrap(child_node_kind: NodeKind, _display_outside: DisplayOutside) -> bool {
    child_node_kind == NodeKind::Text
}

/// Push a single hoisted child, recursing through display:contents nodes and
/// wrapping text/inline children per the ancestor container's `WrapContext`.
fn push_hoisted_child(
    doc: &mut BaseDocument,
    child_id: NodeId,
    out: &mut LayoutChildren,
    wrap: Option<WrapContext>,
) {
    let child = &doc.nodes[child_id];
    let child_display = child.display_style().unwrap_or(Display::inline());
    if matches!(child_display.inside(), DisplayInside::Contents) {
        collect_layout_children_with_wrap(doc, child_id, out, wrap);
        return;
    }
    if is_not_displayed(child) && out.push_not_displayed(child_id, doc) {
        return;
    }
    let child = &doc.nodes[child_id];
    if let Some(wrap_ctx) = wrap {
        if is_table_part(child_display.outside()) {
            out.push_table_part(wrap_ctx.container_node_id, child_id, doc);
            return;
        }
        let child_node_kind = child.kind_among_items();
        let contains_block = child.is_or_contains_block();
        if contains_block
            && wraps_inline_boxes(wrap_ctx.needs_wrap)
            && split_inline(doc, wrap_ctx.container_node_id, child_id, out)
        {
            return;
        }
        let child = &doc.nodes[child_id];
        let display_outside = if contains_block {
            DisplayOutside::Block
        } else {
            child_display.outside()
        };
        // acrender: a float or out-of-flow box joins the open anonymous block holding inline content
        let joins = wraps_inline_boxes(wrap_ctx.needs_wrap)
            && joins_inline_run(child)
            && out.inline_run_open(doc);
        if joins || (wrap_ctx.needs_wrap)(child_node_kind, display_outside) {
            out.push_wrapped(wrap_ctx.container_node_id, child_id, doc);
            return;
        }
        if wraps_inline_boxes(wrap_ctx.needs_wrap) && is_inline_out_of_flow(&doc.nodes[child_id]) {
            out.push_alone_in_line(wrap_ctx.container_node_id, child_id, doc);
            return;
        }
    }
    out.push(child_id, doc);
}

/// acrender: drops the boxes `node_id` was laid out as when it had one of its own: a span that no
/// longer has a block in it is part of its inline root's text, a `display: contents` element's
/// children are laid out in its parent, and those of a table's rows and row groups in the table
pub(super) fn forget_boxes(doc: &mut BaseDocument, node_id: NodeId) {
    doc.nodes.splits.forget(node_id);
    let node = &mut doc.nodes[node_id];
    *node.layout_children.borrow_mut() = None;
    *node.paint_children.borrow_mut() = None;
    for anonymous in std::mem::take(&mut node.anonymous_blocks) {
        doc.deallocate_anonymous_block(anonymous);
    }
}

/// The same for an element that is no box now, but a span of the text around it or
/// `display: contents`: it has no lines of its own (an `<object>` that stopped showing a document
/// had some), and nothing transforms it
fn leave_box(doc: &mut BaseDocument, node_id: NodeId) {
    forget_boxes(doc, node_id);
    let node = &mut doc.nodes[node_id];
    node.flags.reset_construction_flags();
    if let Some(element) = node.element_data_mut() {
        element.take_inline_layout();
    }
    *node.transform_mut() = None;
    if node.layout_data().space.is_some() {
        node.layout_data_mut().space = None;
    }
}

/// Push the container's children (and ::before/::after pseudos) as layout
/// children, hoisting transparently through display:contents nodes and
/// filtering out comments and whitespace.
fn push_hoisted_children_and_pseudos(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
    wrap: Option<WrapContext>,
) {
    let wraps_inlines = wrap.is_some_and(|wrap| wraps_inline_boxes(wrap.needs_wrap));
    for child_id in doc.nodes[container_node_id].boxes_and_pseudos() {
        let child = &doc.nodes[child_id];
        // acrender: white space after inline content separates it from the next; between the items
        // of a flex or grid container it is nothing, whatever `white-space` says
        let is_space = match wraps_inlines || wrap.is_none() {
            true => child.is_collapsible_whitespace_node(),
            false => child.is_whitespace_node(),
        };
        if child.data.kind() == NodeKind::Comment
            || is_space && !out.inline_run_open(doc)
            || child.is_in_top_layer()
        {
            continue;
        }
        crate::with_stack(|| push_hoisted_child(doc, child_id, out, wrap));
    }
}

fn push_non_whitespace_children_and_pseudos(layout_children: &mut ThinVec<NodeId>, node: &Node) {
    let boxes = node.boxes_and_pseudos();
    layout_children.extend(boxes.into_iter().filter(|child_id| {
        let child_node = node.with(*child_id);
        !child_node.is_whitespace_node()
            && child_node.data.kind() != NodeKind::Comment
            && !child_node.is_in_top_layer()
    }));
}

/// Result of classifying the in-flow children of a flow container as
/// all-block, all-inline and/or all-out-of-flow, and whether any of them is a
/// table part that needs an anonymous table (CSS 2.1 §17.2.1).
struct FlowClassification {
    all_block: bool,
    all_inline: bool,
    all_out_of_flow: bool,
    /// acrender: a box is out of flow that would be in a line, were it not
    has_inline_out_of_flow: bool,
    has_contents: bool,
    has_table_parts: bool,
}

impl Default for FlowClassification {
    fn default() -> Self {
        Self {
            all_block: true,
            all_inline: true,
            all_out_of_flow: true,
            has_inline_out_of_flow: false,
            has_contents: false,
            has_table_parts: false,
        }
    }
}

/// Classify a flow container's children (including its ::before/::after
/// pseudo-elements) for inline-vs-block layout, recursing transparently
/// through display:contents nodes (whose children participate in the
/// container's formatting context).
fn classify_flow_children(
    doc: &BaseDocument,
    container_node_id: NodeId,
    classification: &mut FlowClassification,
) {
    let node = &doc.nodes[container_node_id];
    // acrender: ::before / ::after count as children do: a block-level one after text starts a line
    // of its own (`::after { content: ""; display: block }`), an inline one before blocks is on a
    // line of its own
    let pseudo_ids = node.before().into_iter().chain(node.after());
    let child_ids = node.box_children().chain(pseudo_ids);
    // acrender: a fieldset's rendered legend is block-level whatever its display
    let legend = super::fieldset::legend_candidate(&doc.nodes, container_node_id);
    for child_id in child_ids {
        let child = &doc.nodes[child_id];
        if child.is_in_top_layer() {
            continue;
        }
        if Some(child_id) == legend {
            classification.all_out_of_flow = false;
            classification.all_inline = false;
            continue;
        }

        // Comment nodes generate no boxes and must not affect the
        // inline-vs-block classification: an unstyled comment would
        // default to display:inline below and force an inline
        // formatting context on the container, swallowing element
        // siblings into the inline layout (zero-sizing any
        // out-of-flow ones).
        if child.data.kind() == NodeKind::Comment {
            continue;
        }

        let display = child.display_style().unwrap_or(Display::inline());
        if matches!(display.inside(), DisplayInside::Contents) {
            // Transparent for box generation: the contents node casts
            // no vote itself — its children decide.
            classification.has_contents = true;
            crate::with_stack(|| classify_flow_children(doc, child_id, classification));
        } else if matches!(display.inside(), DisplayInside::None) {
            // display:none children generate no boxes and cast no vote.
            continue;
        } else {
            // Ignore nodes whose whitespace is entirely collapsed away
            if child.is_collapsible_whitespace_node() {
                continue;
            }

            // display:none children generate no boxes and cast no vote
            if matches!(display.outside(), DisplayOutside::None) {
                continue;
            }

            if child.leaves_the_flow() {
                doc.nodes.note_float(child);
                // acrender: an initial letter is in the first line, which is there for it
                if doc
                    .nodes
                    .initial_letter(child_id)
                    .is_some_and(|letter| letter.in_line)
                {
                    classification.all_out_of_flow = false;
                    classification.all_block = false;
                }
                classification.has_inline_out_of_flow |= is_inline_out_of_flow(child);
                continue;
            }

            classification.all_out_of_flow = false;
            match display.outside() {
                DisplayOutside::None => {}
                DisplayOutside::Block => classification.all_inline = false,
                DisplayOutside::TableCaption | DisplayOutside::InternalTable => {
                    classification.all_inline = false;
                    classification.has_table_parts = true;
                }
                DisplayOutside::Inline => {
                    classification.all_block = false;

                    // We need the "complex" tree fixing when an inline contains a block
                    // acrender: not when it is a part of one that holds none
                    let is_part = doc.nodes.splits.part(container_node_id, child_id).is_some();
                    if !is_part && child.is_or_contains_block() {
                        classification.all_inline = false;
                    }
                }
            }
        }
    }
}

/// acrender: whether what is in the flow of the inline `node_id`, which blocks split, is blocks
/// alone, in it or in the inlines in it: no line has anything of it
pub(super) fn holds_only_blocks(nodes: &crate::NodeTree, node_id: NodeId) -> bool {
    let inside = |node: &Node| {
        let pseudos = node.before().into_iter().chain(node.after());
        pseudos.chain(node.box_children()).collect::<Vec<_>>()
    };
    let mut pending = inside(&nodes[node_id]);
    while let Some(id) = pending.pop() {
        let node = &nodes[id];
        let display = node.display_style().unwrap_or(Display::inline());
        let ignored = node.data.kind() == NodeKind::Comment
            || node.is_collapsible_whitespace_node()
            || display.is_none()
            || node.is_in_top_layer();
        if ignored {
            continue;
        }
        if display.is_contents() {
            pending.extend(inside(node));
            continue;
        }
        let beside =
            |node: &Node| (node.style()).is_some_and(|s| crate::node::InlineEdge::beside(s));
        if node.is_non_atomic_inline() && !beside(node) {
            pending.extend(inside(node));
        } else if display.outside() == DisplayOutside::Inline && !node.is_out_of_flow() {
            return false;
        }
    }
    true
}

pub(crate) fn collect_layout_children(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
) {
    collect_layout_children_with_wrap(doc, container_node_id, out, None)
}

fn collect_layout_children_with_wrap(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
    wrap: Option<WrapContext>,
) {
    // Record the `display` the box is being constructed with
    if let Some(display) = doc.nodes[container_node_id].display_style() {
        *doc.nodes[container_node_id].display_constructed_as_mut() = display;
    }

    // Reset construction flags
    // TODO: make incremental and only remove this if the element is no longer an inline root
    doc.nodes[container_node_id]
        .flags
        .reset_construction_flags();
    doc.nodes.splits.forget(container_node_id); // acrender
    let is_table = doc.nodes[container_node_id]
        .display_style()
        .is_some_and(|display| display.inside() == DisplayInside::Table);
    if let Some(element_data) = doc.nodes[container_node_id].element_data_mut() {
        element_data.take_inline_layout();
        // acrender: a table that is something else now has the borders of that
        if !is_table && matches!(element_data.special_data, SpecialElementData::TableRoot(_)) {
            element_data.special_data = SpecialElementData::None;
        }
    }

    build_marker(doc, container_node_id);
    flush_pseudo_elements(doc, container_node_id);
    flush_pseudo_elements_of_contents(doc, container_node_id);

    let checkbox = doc.nodes[container_node_id]
        .data
        .downcast_element()
        .is_some_and(|el| {
            el.name.local == local_name!("input")
                && el.attr(local_name!("type")).is_some_and(|t| {
                    t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
                })
        });
    if checkbox {
        create_checkbox_input(doc, container_node_id);
        // acrender: with `appearance: none` it is an ordinary box, its ::before / ::after are laid out
        if doc.nodes[container_node_id].has_native_appearance() {
            return;
        }
    }

    // acrender: a select draws its own rows (layout::select), its children are not boxes unless it
    // has base appearance (base_select.rs)
    let select = doc.nodes[container_node_id]
        .element_data()
        .is_some_and(|el| {
            el.name.ns == ns!(html)
                && el.name.local == local_name!("select")
                && el.content_image().is_none()
        });
    if select {
        super::select::create_select(doc, container_node_id);
        if !doc.nodes[container_node_id].has_base_select_appearance() {
            return;
        }
    }

    if let Some(el) = doc.nodes[container_node_id].data.downcast_element() {
        // Handle text inputs
        let tag_name = el.name.local.as_ref();
        // acrender: a <progress> / <meter> draws its gauge (render::form_controls); its children are
        // fallback content for browsers without one and are never rendered. One made of parts has them
        // in place of those (control_parts.rs)
        if el.gauge().is_some() && !doc.nodes[container_node_id].shows_parts() {
            return;
        }
        // acrender: `content` put an image in place of what is in it
        if el.content_image().is_some() {
            return;
        }
        if matches!(tag_name, "input" | "textarea") {
            let type_attr: Option<&str> = doc.nodes[container_node_id]
                .data
                .downcast_element()
                .and_then(|el| el.attr(local_name!("type")));
            if tag_name == "textarea" {
                create_text_editor(doc, container_node_id, true);
                return;
            } else if is_text_field_type(type_attr) {
                create_text_editor(doc, container_node_id, false);
                // acrender: its button and the room of its text are boxes in it (control_parts.rs)
                let container = doc.nodes[container_node_id].field_container();
                out.children.extend(container);
                return;
            }
        }

        #[cfg(feature = "svg")]
        if matches!(tag_name, "svg") {
            return super::svg::construct_inline_svg(doc, container_node_id, out);
        }
    }

    // Skip further construction if the node has no children or psuedo-children
    // acrender: or an inside marker, which is a box of its own content, or a line to type in
    let holds_line = holds_line_when_empty(&doc.nodes, container_node_id);
    {
        let node = &doc.nodes[container_node_id];
        // acrender: a table is one without anything in it, but for a picture that is one
        let is_table = node
            .display_style()
            .is_some_and(|display| display.inside() == DisplayInside::Table)
            && !(node.data.downcast_element()).is_some_and(super::replaced::is_replaced_element);
        if node.children.is_empty()
            && !is_table
            && node.before().is_none()
            && node.after().is_none()
            && !has_inside_marker(node)
            && !holds_line
        {
            return;
        }
    }

    let container_display = doc.nodes[container_node_id].display_style().unwrap_or(
        match doc.nodes[container_node_id].data.kind() {
            NodeKind::AnonymousBlock => Display::BLOCK,
            _ => Display::INLINE,
        },
    );

    match container_display.inside() {
        DisplayInside::None => {}
        DisplayInside::Contents => {
            doc.nodes[container_node_id]
                .remove_damage(CONSTRUCT_BOX | CONSTRUCT_DESCENDENT | CONSTRUCT_FC);
            leave_box(doc, container_node_id);
            // display:contents is transparent for box generation: hoist the
            // children THEMSELVES (not their layout children) into the
            // parent, recursing only through nested contents nodes.
            push_hoisted_children_and_pseudos(doc, container_node_id, out, wrap);
        }
        DisplayInside::Flex | DisplayInside::Grid | DisplayInside::GridLanes => {
            // ::before/::after pseudos must be checked too: a pseudo with
            // display:contents hoists its text content into the container.
            let container = &doc.nodes[container_node_id];
            let has_text_node_or_contents = container
                .box_children()
                .chain(container.before())
                .chain(container.after())
                .map(|child_id| &doc.nodes[child_id])
                .any(|child| {
                    let display = child.display_style().unwrap_or(Display::inline());
                    let node_kind = child.kind_among_items();
                    display.inside() == DisplayInside::Contents || node_kind == NodeKind::Text
                });

            if !has_text_node_or_contents {
                push_non_whitespace_children_and_pseudos(
                    &mut out.children,
                    &doc.nodes[container_node_id],
                );
            } else {
                collect_complex_layout_children(
                    doc,
                    container_node_id,
                    out,
                    true,
                    text_item_needs_wrap,
                );
            }

            if holds_line && out.children.is_empty() {
                return push_inline_layout(doc, container_node_id, out);
            }

            // Flex/grid items are laid out in order-modified document order.
            sort_layout_children_by_order(&doc.nodes, container_node_id, &mut out.children);
        }

        // acrender: a formula has boxes of elements only: text and what `::before` makes are none of it
        DisplayInside::Math => {
            let container = &doc.nodes[container_node_id];
            let holds_nothing = container.is_math_space();
            let boxes = container.box_children().filter(|&child| {
                let child = &doc.nodes[child];
                let is_contents = |display: Display| display.is_contents();
                !holds_nothing
                    && child.is_element()
                    && !child.is_in_top_layer()
                    && !child.display_style().is_some_and(is_contents)
            });
            out.children.extend(boxes);
        }

        DisplayInside::Table => {
            // acrender: the table's ::before / ::after are among the children its fixup wraps in
            // anonymous rows and cells (table.rs), so they are not pushed here
            let (table_context, tlayout_children) =
                build_table_context(doc, container_node_id, &mut out.anonymous_blocks);
            #[allow(clippy::arc_with_non_send_sync)]
            let data = SpecialElementData::TableRoot(Arc::new(table_context));
            doc.nodes[container_node_id]
                .flags
                .insert(NodeFlags::IS_TABLE_ROOT);
            let element = doc.nodes[container_node_id]
                .data
                .downcast_element_mut()
                .unwrap();
            element.special_data = data;
            element.repaint(); // acrender
            out.extend(&tlayout_children, doc);
        }

        // Flow, FlowRoot and TableCell. Table parts among the children whose
        // parent is not a table are wrapped in anonymous tables (CSS 2.1
        // §17.2.1). Any other display reaching this arm is laid out as a flow
        // container, which ensures its text children get wrapped rather than
        // being pushed as bare layout children (text nodes carry no style and
        // cannot be laid out as block/flex/grid items).
        _ => {
            let mut classification = FlowClassification::default();
            classify_flow_children(doc, container_node_id, &mut classification);
            // acrender: an inside marker is the first inline box of the item's content
            // (css-lists-3 `::marker`): an item with nothing else holds a line for it, and a
            // block first in the item puts it on a line of its own above (Chrome 159: an empty
            // `<li>` 20px tall in a 20px line height, 40px around a 20px block)
            let inside_marker = has_inside_marker(&doc.nodes[container_node_id]);
            if inside_marker {
                classification.all_block = false;
                classification.all_out_of_flow = false;
            }
            // acrender: the top layer's boxes are children of the root element, which no line holds
            if doc.holds_top_layer(container_node_id) {
                classification.all_inline = false;
            }
            // acrender: an input's own parts are one line of inline content; a button input keeps
            // it even for an empty label (Chrome's `-internal-empty-line-height: fabricated`)
            let fabricated_line = classification.all_out_of_flow
                && (holds_line
                    || doc.nodes[container_node_id]
                        .element_data()
                        .is_some_and(|e| e.input_part(true).is_some()));

            // acrender: an inline box out of the flow is where it would be in the line, which
            // `text-align` and `text-indent` say though there is nothing on it
            let places_in_line = classification.all_out_of_flow
                && classification.all_inline
                && classification.has_inline_out_of_flow;

            if classification.all_out_of_flow && !fabricated_line && !places_in_line {
                // Contents-transparent: a display:contents child may be
                // holding the out-of-flow elements (otherwise the contents
                // node itself would be pushed as a layout box).
                let wrap = Some(WrapContext {
                    container_node_id,
                    needs_wrap: text_item_needs_wrap,
                });
                return push_hoisted_children_and_pseudos(doc, container_node_id, out, wrap);
            }

            // TODO: fix display:contents
            if classification.all_inline || fabricated_line {
                return push_inline_layout(doc, container_node_id, out);
            }

            if doc.nodes[container_node_id].is_non_atomic_inline() {
                let flags = match holds_only_blocks(&doc.nodes, container_node_id) {
                    true => NodeFlags::IS_SPLIT_INLINE | NodeFlags::HOLDS_ONLY_BLOCKS,
                    false => NodeFlags::IS_SPLIT_INLINE,
                };
                doc.nodes[container_node_id].flags.insert(flags);
            }

            // If the children are either all inline or all block then simply return the regular children
            // as the layout children
            if classification.all_block
                & !classification.has_inline_out_of_flow
                & !classification.has_contents
                & !classification.has_table_parts
            {
                return push_non_whitespace_children_and_pseudos(
                    &mut out.children,
                    &doc.nodes[container_node_id],
                );
            } else if classification.all_inline & !classification.has_contents {
                return push_children_and_pseudos(&mut out.children, &doc.nodes[container_node_id]);
            }

            if inside_marker {
                out.open_marker_block(container_node_id, doc);
            }
            collect_complex_layout_children(
                doc,
                container_node_id,
                out,
                false,
                block_item_needs_wrap,
            );
        }
    }
}

/// Lays out the node's children as inline content
fn push_inline_layout(doc: &mut BaseDocument, container_node_id: NodeId, out: &mut LayoutChildren) {
    let existing_layout = doc.nodes[container_node_id]
        .element_data_mut()
        .and_then(|el| el.inline_layout_data.take());
    let layout = existing_layout.unwrap_or_else(|| Box::new(TextLayout::new()));

    // Queue node for inline layout construction. Deferring construction of inline layouts to a
    // dedicated phase allows us to multithread the expensive text shaping step.
    doc.deferred_construction_nodes.push(ConstructionTask {
        node_id: container_node_id,
        data: ConstructionTaskData::InlineLayout(layout),
    });
    doc.nodes[container_node_id]
        .flags
        .insert(NodeFlags::IS_INLINE_ROOT);

    find_inline_layout_embedded_boxes(doc, container_node_id, &mut out.children);
}

/// acrender: whether the node is a list item with an inside marker
pub(super) fn has_inside_marker(node: &Node) -> bool {
    node.element_data()
        .and_then(|e| e.list_item_data.as_deref())
        .is_some_and(|item| matches!(item.position, ListItemLayoutPosition::Inside))
}

/// acrender: the `::before` / `::after` of the elements with `display: contents` in `container_id`
/// are boxes of the container's, which is laid out by what they are, and so are blocks that are those
/// of its inline elements, which they split. (An anonymous block has what its container was laid out by,
/// an anonymous table cell has what its row, which is not laid out by it, was not looked through for)
fn flush_pseudo_elements_of_contents(doc: &mut BaseDocument, container_id: NodeId) {
    let mut pending = vec![container_id];
    let mut found = Vec::new();
    let container = &doc.nodes[container_id];
    let is_cell = |display: Display| display.inside() == DisplayInside::TableCell;
    let is_anonymous = container.is_anonymous() && !container.display_style().is_some_and(is_cell);
    while let Some(node_id) = pending.pop() {
        for &child in &doc.nodes[node_id].children {
            let node = &doc.nodes[child];
            let Some(display) = node.display_style().filter(|_| node.is_element()) else {
                continue;
            };
            let is_inline = !is_anonymous
                && display.outside() == DisplayOutside::Inline
                && display.inside() == DisplayInside::Flow;
            if display.inside() == DisplayInside::Contents {
                found.push(child);
            } else if is_inline {
                pending.push(child);
                let is_block = |display: Display| display.outside() == DisplayOutside::Block;
                let will_be = |before| {
                    let style = doc.acss_pseudo_style(child, before);
                    style.is_some_and(|style| is_block(Display::from_acss(*style.groups.display())))
                };
                let was = |pseudo: Option<NodeId>| {
                    let display = pseudo.and_then(|pseudo| doc.nodes[pseudo].display_style());
                    display.is_some_and(is_block)
                };
                if will_be(true) || will_be(false) || was(node.before()) || was(node.after()) {
                    found.push(child);
                }
            }
        }
        for child in found.drain(..) {
            flush_pseudo_elements(doc, child);
            if (doc.nodes[child].display_style())
                .is_some_and(|display| display.inside() == DisplayInside::Contents)
            {
                pending.push(child);
            }
        }
    }
}

pub(super) fn flush_pseudo_elements(doc: &mut BaseDocument, node_id: NodeId) {
    // acrender: whether a ::before / ::after box exists, and what is in it, follow acss's styles
    let (before_node_id, after_node_id) = {
        let node = &doc.nodes[node_id];
        (node.before(), node.after())
    };
    // acrender: what a button or file input draws in itself takes these boxes
    // (`ElementData::input_part`); its style is not acss's `::before` / `::after`
    let wanted = |before| {
        let part = doc.nodes[node_id]
            .element_data()
            .and_then(|e| e.input_part(before));
        let pseudo = match before {
            true => acss::Pseudo::Before,
            false => acss::Pseudo::After,
        };
        match part {
            Some((InputPart::Icon, _)) => Some(Vec::new()),
            Some((_, text)) => Some(vec![Piece::Text(text.to_owned())]),
            None => doc
                .acss_pseudo_style(node_id, before)
                .map(|style| (doc.content_pieces(node_id, pseudo, &style)).unwrap_or_default()),
        }
    };
    let (before_pieces, after_pieces) = (wanted(true), wanted(false));

    if doc.nodes[node_id]
        .element_data()
        .is_some_and(|e| e.is_file_input())
    {
        doc.file_inputs.insert(node_id);
    }

    // Sync pseudo element
    // TODO: Make incremental
    for (idx, pieces, pe_node_id) in [
        (1, before_pieces, before_node_id),
        (0, after_pieces, after_node_id),
    ] {
        match (pe_node_id, pieces) {
            (None, None) => {}
            // Delete psuedo element if it exists but shouldn't
            (Some(pe_node_id), None) => {
                doc.remove_and_drop_pe(pe_node_id);
                let node = &mut doc.nodes[node_id];
                node.set_pe_by_index(idx, None);
                node.insert_damage(ALL_DAMAGE);
            }
            // Create pseudo element if it should exist but doesn't
            (None, Some(pieces)) => {
                let data = ElementData::new(DUMMY_NAME, Vec::new());
                let new_node_id = create_generated(doc, node_id, data);
                doc.nodes[node_id].set_pe_by_index(idx, Some(new_node_id));
                doc.nodes[node_id].insert_damage(ALL_DAMAGE);
                doc.acss_refresh_box(new_node_id);
                sync_pieces(doc, new_node_id, &pieces);
                doc.pending_style_image_nodes.push(new_node_id);
            }
            // Else: Update psuedo element
            (Some(pe_node_id), Some(pieces)) => {
                let old = doc.nodes[pe_node_id].style().cloned();
                doc.acss_refresh_box(pe_node_id);
                // its `content` may have changed (e.g. `details[open] summary::after { content: ... }`)
                if sync_pieces(doc, pe_node_id, &pieces) {
                    doc.nodes[node_id].insert_damage(ALL_DAMAGE);
                }
                let restyled = match (&old, doc.nodes[pe_node_id].style()) {
                    (Some(old), Some(new)) => !Arc::ptr_eq(old, new),
                    _ => true,
                };
                if restyled {
                    doc.pending_style_image_nodes.push(pe_node_id);
                }
            }
        }
    }
}

/// acrender: a box that CSS makes in `parent_id`: a pseudo-element's, or an image in one
pub(super) fn create_generated(
    doc: &mut BaseDocument,
    parent_id: NodeId,
    data: ElementData,
) -> NodeId {
    let id = doc.create_node(NodeData::AnonymousBlock(Box::new(data)));
    let shown = doc.nodes[parent_id].flags.is_in_document();
    let node = &mut doc.nodes[id];
    node.parent = Some(parent_id);
    node.layout_parent.set(Some(parent_id));
    node.flags.set(NodeFlags::IS_IN_DOCUMENT, shown);
    id
}

/// acrender: what an image that CSS puts in the page is made as: an `<img>` that says nothing when
/// it cannot be shown
pub(super) fn generated_image(image: &GeneratedImage) -> ElementData {
    let name = |local| QualName::new(None, ns!(html), local);
    let attr = |local: LocalName, value: &str| crate::Attribute {
        name: QualName::new(None, ns!(), local),
        value: value.into(),
    };
    let source = image
        .attribute()
        .map(|(source, value)| attr(source, &value));
    let attributes = source.into_iter().chain([attr(local_name!("alt"), "")]);
    let mut element = ElementData::new(name(local_name!("img")), attributes.collect());
    if let GeneratedImage::Drawn(image) = image {
        element.content_image = Some(Box::new(crate::node::ContentImage::Drawn(image.clone())));
    }
    element
}

/// acrender: gives a pseudo-element's box what its `content` says; whether that is something else
/// than it had
pub(super) fn sync_pieces(doc: &mut BaseDocument, box_id: NodeId, pieces: &[Piece]) -> bool {
    let children = doc.nodes[box_id].children.clone();
    let same_kinds = children.len() == pieces.len()
        && children.iter().zip(pieces).all(|(&child, piece)| {
            let child = &doc.nodes[child];
            match piece {
                Piece::Text(_) => child.is_text_node(),
                Piece::Image(image) => image.is_shown_by(child),
            }
        });
    if same_kinds {
        let mut changed = false;
        for (&child, piece) in children.iter().zip(pieces) {
            match piece {
                Piece::Image(_) => doc.acss_refresh_box(child),
                Piece::Text(text) => {
                    let data = doc.nodes[child].text_data_mut().unwrap();
                    if data.content != *text {
                        data.content.clone_from(text);
                        changed = true;
                    }
                }
            }
        }
        return changed;
    }
    for child in children {
        doc.remove_and_drop_pe(child);
    }
    doc.nodes[box_id].children.clear();
    for piece in pieces {
        let child = match piece {
            Piece::Text(text) => {
                let child = doc.create_text_node(text);
                doc.nodes[child].parent = Some(box_id);
                child
            }
            Piece::Image(image) => {
                let child = create_generated(doc, box_id, generated_image(image));
                doc.acss_refresh_box(child);
                doc.update_image(child, ImageUpdate::Element);
                child
            }
        };
        doc.nodes[box_id].children.push(child);
    }
    true
}

fn is_table_part(display_outside: DisplayOutside) -> bool {
    matches!(
        display_outside,
        DisplayOutside::InternalTable | DisplayOutside::TableCaption
    )
}

/// Handles the cases where there are text nodes or inline nodes that need to be wrapped in an anonymous block node
fn collect_complex_layout_children(
    doc: &mut BaseDocument,
    container_node_id: NodeId,
    out: &mut LayoutChildren,
    hide_whitespace: bool,
    needs_wrap: fn(NodeKind, DisplayOutside) -> bool,
) {
    // acrender: a fieldset's rendered legend is block-level whatever its display
    let legend = super::fieldset::legend_candidate(&doc.nodes, container_node_id);
    doc.iter_children_and_pseudos_mut(container_node_id, |child_id, doc| {
        // acrender: its box is in the root element (layout::top_layer)
        if doc.nodes[child_id].is_in_top_layer() {
            return;
        }
        if Some(child_id) == legend {
            // (what is before and after it goes on in the same lines)
            out.children.push(child_id);
            return;
        }
        if is_not_displayed(&doc.nodes[child_id]) && out.push_not_displayed(child_id, doc) {
            return;
        }
        // Get node kind (text, element, comment, etc)
        let child_node_kind = doc.nodes[child_id].kind_among_items();

        // Get Display style. Default to inline because nodes without styles are probably text nodes
        let contains_block = doc.nodes[child_id].is_or_contains_block();
        // acrender: what is in an inline element that blocks split is among this container's content
        if contains_block
            && wraps_inline_boxes(needs_wrap)
            && split_inline(doc, container_node_id, child_id, out)
        {
            return;
        }
        let child_display = &doc.nodes[child_id]
            .display_style()
            .unwrap_or(Display::inline());
        let display_inside = child_display.inside();
        let display_outside = if contains_block {
            DisplayOutside::Block
        } else {
            child_display.outside()
        };

        let is_whitespace_node = doc.nodes[child_id].is_whitespace_node();
        let between_table_parts = out.anonymous_table_id.is_some()
            && doc.nodes[child_id].is_collapsible_whitespace_node();

        // Skip comment nodes. Note that we do *not* skip `Display::None` nodes as they may need to be hidden.
        // Taffy knows how to deal with `Display::None` children.
        //
        // Also hide all-whitespace flexbox children as these should be ignored (after other text they
        // go on with it: `{first} {last}` of a template is three text nodes), and collapsible
        // whitespace after a table part, which generates no box in the anonymous table
        if child_node_kind == NodeKind::Comment
            || (hide_whitespace && is_whitespace_node && !out.inline_run_open(doc))
            || between_table_parts
        {
            // return;
        }
        // Recurse into `Display::Contents` nodes, wrapping hoisted text and
        // inline children as if they were direct children of this container
        else if display_inside == DisplayInside::Contents {
            let wrap = Some(WrapContext {
                container_node_id,
                needs_wrap,
            });
            collect_layout_children_with_wrap(doc, child_id, out, wrap)
        }
        // Table parts whose parent is not a table go into the current anonymous table
        else if is_table_part(child_display.outside()) {
            out.push_table_part(container_node_id, child_id, doc);
        }
        // Push nodes that need wrapping into the current "anonymous block container".
        // If there is not an open one then we create one.
        // acrender: a float or out-of-flow box joins the open one holding inline content
        else if needs_wrap(child_node_kind, display_outside)
            || (wraps_inline_boxes(needs_wrap)
                && joins_inline_run(&doc.nodes[child_id])
                && out.inline_run_open(doc))
        {
            out.push_wrapped(container_node_id, child_id, doc);
        } else if wraps_inline_boxes(needs_wrap) && is_inline_out_of_flow(&doc.nodes[child_id]) {
            out.push_alone_in_line(container_node_id, child_id, doc);
        }
        // Else push the child directly (and close any open "anonymous block container")
        else {
            out.push(child_id, doc);
        }
    });

    // If anonymous block node only contains whitespace then delete it, else push it
    out.maybe_push_anon_block(doc);
}

/// acrender: whether an `<input>` of this `type` is a one-line text field: the text types, and any
/// value the HTML standard does not know, which falls back to the Text state
/// (https://html.spec.whatwg.org/#attr-input-type)
pub(crate) fn is_text_field_type(type_attr: Option<&str>) -> bool {
    const OTHER: [&str; 15] = [
        "hidden",
        "checkbox",
        "radio",
        "file",
        "submit",
        "image",
        "reset",
        "button",
        "color",
        "range",
        "date",
        "month",
        "week",
        "time",
        "datetime-local",
    ];
    type_attr.is_none_or(|t| !OTHER.iter().any(|other| t.eq_ignore_ascii_case(other)))
}

/// acrender: what a text field of `kind` shows for its `value` attribute, which HTML's value
/// sanitization makes a value of the type: in a line, and nothing for what is no number
fn shown_value(kind: &str, value: &str) -> String {
    let line = value.replace(['\r', '\n'], "");
    if kind.eq_ignore_ascii_case("number") {
        return match is_number(value) {
            true => line,
            false => String::new(),
        };
    }
    match kind.eq_ignore_ascii_case("email") || kind.eq_ignore_ascii_case("url") {
        true => (line.trim_matches(|c: char| c.is_ascii_whitespace())).to_owned(),
        false => line,
    }
}

/// Whether `text` is a valid floating-point number
/// (<https://html.spec.whatwg.org/#valid-floating-point-number>)
fn is_number(text: &str) -> bool {
    let digits = |text: &str| !text.is_empty() && text.bytes().all(|b| b.is_ascii_digit());
    let (number, exponent) = match text.split_once(['e', 'E']) {
        Some((number, exponent)) => (number, Some(exponent)),
        None => (text, None),
    };
    let number = number.strip_prefix('-').unwrap_or(number);
    let whole = match number.split_once('.') {
        Some((whole, part)) => (whole.is_empty() || digits(whole)) && digits(part),
        None => digits(number),
    };
    let scaled = exponent
        .is_none_or(|exponent| digits(exponent.strip_prefix(['+', '-']).unwrap_or(exponent)));
    whole && scaled && text.parse::<f64>().is_ok_and(f64::is_finite)
}

/// acrender: how the text of a text field, or its placeholder, is laid out
struct FieldLook {
    style: parley::TextStyle<'static, 'static, TextBrush>,
    alignment: parley::layout::Alignment,
    base_direction: parley::BaseDirection,
    transform: CaseTransform,
}

fn create_text_editor(doc: &mut BaseDocument, input_element_id: NodeId, is_multiline: bool) {
    let web_fonts = doc.nodes.web_fonts.clone();
    // acrender: the placeholder has a style of its own
    let placeholder_style = doc.nodes[input_element_id]
        .attr(local_name!("placeholder"))
        .is_some()
        .then(|| doc.placeholder_style(input_element_id))
        .flatten();
    if placeholder_style.is_some() {
        doc.placeholders.insert(input_element_id);
    }
    let font_ctx = doc.font_ctx.clone();
    let scale = doc.viewport.scale_f64() as f32;
    let node = &mut doc.nodes[input_element_id];
    let style = node.style().cloned();
    let language = node.language();
    let look = |style: Option<&std::sync::Arc<acss::ComputedStyle>>| FieldLook {
        style: style
            .map(|s| {
                let mut font_ctx = font_ctx.lock().unwrap_or_else(PoisonError::into_inner);
                let fonts = Fonts::of(&mut font_ctx, s, &web_fonts);
                let own = acss_to_parley::style(node.id, s, language, scale);
                let mut look = fonts.first().without_caps().styled_at(scale, own, s);
                super::inline::with_vertical_forms(s, &mut look.font_features);
                look
            })
            .unwrap_or_default(),
        alignment: style
            .map(|s| acss_to_parley::text_align(s))
            .unwrap_or(parley::layout::Alignment::Start),
        base_direction: style
            .map(|s| acss_to_parley::base_direction(s))
            .unwrap_or(parley::BaseDirection::Auto),
        transform: style.map_or(CaseTransform::NONE, |s| {
            CaseTransform::from_style(s, language)
        }),
    };
    let mut own = look(style.as_ref());
    let of_placeholder = look(placeholder_style.as_ref().or(style.as_ref()));

    let initial_text = if is_multiline {
        node.text_content()
    } else {
        shown_value(
            node.attr(local_name!("type")).unwrap_or(""),
            node.attr(local_name!("value")).unwrap_or(""),
        )
    };
    let placeholder = node
        .attr(local_name!("placeholder"))
        .map(|text| match is_multiline {
            true => text.replace("\r\n", "\n").replace('\r', "\n"),
            false => text.replace(['\r', '\n'], ""),
        })
        .filter(|text| !text.is_empty());
    let element = &mut node.data.downcast_element_mut().unwrap();
    if !matches!(element.special_data, SpecialElementData::TextInput(_)) {
        let mut text_input_data = TextInputData::new(is_multiline);
        let editor = &mut text_input_data.editor;
        editor.set_text(&initial_text);
        element.special_data = SpecialElementData::TextInput(text_input_data);
    }

    let SpecialElementData::TextInput(text_input_data) = &mut element.special_data else {
        unreachable!();
    };

    text_input_data.own_line.0 = own.style.line_height;
    own.style.line_height = text_input_data.shown_line();

    // acrender: what is shown for the text is of the style
    let selected = text_input_data.set_transform(own.transform.clone());

    let configure = |editor: &mut parley::PlainEditor<TextBrush>, look: &FieldLook| {
        let parley_style = look.style.clone();
        editor.set_scale(scale);
        editor.set_width(None);

        let styles = editor.edit_styles();
        styles.retain(|_| false);
        styles.insert(StyleProperty::FontFamily(parley_style.font_family.clone()));
        styles.insert(StyleProperty::FontSize(parley_style.font_size));
        styles.insert(StyleProperty::FontWidth(parley_style.font_width));
        styles.insert(StyleProperty::FontStyle(parley_style.font_style));
        styles.insert(StyleProperty::FontWeight(parley_style.font_weight));
        styles.insert(StyleProperty::FontVariations(
            parley_style.font_variations.clone(),
        ));
        styles.insert(StyleProperty::FontFeatures(
            parley_style.font_features.clone(),
        ));
        styles.insert(StyleProperty::LineHeight(parley_style.line_height));
        styles.insert(StyleProperty::WordSpacing(parley_style.word_spacing));
        styles.insert(StyleProperty::LetterSpacing(parley_style.letter_spacing));
        styles.insert(StyleProperty::WordBreak(parley_style.word_break));
        styles.insert(StyleProperty::OverflowWrap(parley_style.overflow_wrap));
        styles.insert(StyleProperty::TextWrapMode(parley_style.text_wrap_mode));
        styles.insert(StyleProperty::WhiteSpaceCollapse(
            parley_style.white_space_collapse,
        ));
        styles.insert(StyleProperty::Brush(parley_style.brush));
        // acrender: the language picks CJK fallback variants (zh-Hans puts a full-width colon at the left)
        styles.insert(StyleProperty::Locale(parley_style.locale));
        editor.set_alignment(look.alignment);
        editor.set_base_direction(look.base_direction);
    };
    configure(&mut text_input_data.editor, &own);
    text_input_data.placeholder = placeholder.map(|text| {
        let mut editor = Box::new(parley::PlainEditor::new(16.0));
        editor.set_text(&of_placeholder.transform.in_place(&text));
        configure(&mut editor, &of_placeholder);
        editor
    });

    let (font_ctx, layout_ctx) = (&mut doc.font_ctx.lock().unwrap(), &mut doc.layout_ctx);
    if let Some(style) = &style {
        // (the lines of an empty one are as high as its font makes them)
        if text_input_data.editor.raw_text().is_empty() {
            web_fonts.want_styled(font_ctx, style, " ");
        }
        for piece in text_input_data.editor.text() {
            web_fonts.want_styled(font_ctx, style, piece);
        }
    }
    let placeholder = text_input_data.placeholder.as_ref();
    if let Some((style, editor)) = placeholder_style
        .as_ref()
        .or(style.as_ref())
        .zip(placeholder)
    {
        for piece in editor.text() {
            web_fonts.want_styled(font_ctx, style, piece);
        }
    }
    text_input_data.placeholder_style = placeholder_style;
    // acrender: the fallbacks of the value's and the placeholder's scripts, before they are shaped
    for editor in std::iter::once(&text_input_data.editor).chain(&text_input_data.placeholder) {
        for piece in editor.text() {
            crate::fonts::seed_fallbacks(&mut font_ctx.collection, piece);
        }
    }
    text_input_data.editor.refresh_layout(font_ctx, layout_ctx);
    if let Some(selected) = selected {
        let mut driver = text_input_data.editor.driver(font_ctx, layout_ctx);
        driver.select_byte_range(selected.start, selected.end);
    }
    if let Some(placeholder) = text_input_data.placeholder.as_mut() {
        placeholder.refresh_layout(font_ctx, layout_ctx);
    }
    // acrender: what its lines end in where they are cut; the placeholder's too, unless either says so
    let cut = |style: Option<&std::sync::Arc<acss::ComputedStyle>>| {
        let sides = &style?.groups.text_overflow().0;
        match sides.last()? {
            OverflowSide::Clip => None,
            OverflowSide::Ellipsis => Some("\u{2026}".to_owned()),
            OverflowSide::String(text) => Some(text.replace(['\r', '\n'], " ")),
        }
    };
    let own_cut = cut(style.as_ref());
    let placeholder_cut = (own_cut.as_ref())
        .and_then(|_| {
            cut(text_input_data
                .placeholder_style
                .as_ref()
                .or(style.as_ref()))
        })
        .filter(|_| text_input_data.placeholder.is_some());
    text_input_data.marks =
        [(own_cut, &own), (placeholder_cut, &of_placeholder)].map(|(mark, look)| {
            let mark = mark.filter(|mark| !mark.is_empty())?;
            let mut editor = Box::new(parley::PlainEditor::new(16.0));
            crate::fonts::seed_fallbacks(&mut font_ctx.collection, &mark);
            editor.set_text(&mark);
            configure(&mut editor, look);
            editor.refresh_layout(font_ctx, layout_ctx);
            Some(editor)
        });
    // acrender: the field's average and widest character widths size it by its `size` / `cols`
    let mut zero = parley::PlainEditor::new(16.0);
    zero.set_text("0");
    configure(&mut zero, &own);
    let parley_style = own.style;
    zero.refresh_layout(font_ctx, layout_ctx);
    // acrender: Blink checks the first family the page names; a generic family is never one it
    // distrusts
    let family = match &parley_style.font_family {
        parley::FontFamily::List(families) => families.first().and_then(|family| match family {
            // (after the family's own name there may be which of its ascents it is)
            parley::FontFamilyName::Named(name) => {
                Some(name.split('\u{1}').next().unwrap_or_default().to_string())
            }
            parley::FontFamilyName::Generic(_) => None,
        }),
        _ => None,
    };
    (text_input_data.char_width, text_input_data.extra_width) =
        zero.try_layout().map_or((0.0, 0.0), |layout| {
            control_char_widths(layout, family.as_deref(), parley_style.font_size, scale)
        });
    text_input_data.line_height = zero
        .try_layout()
        .and_then(|layout| {
            crate::font_metrics::rounded_font_lines(layout, parley_style.font_size, scale)
        })
        .map_or(0.0, |font| font.spacing);
}

/// acrender: Blink's families whose OS/2 average character width it does not trust
/// (`kFontFamiliesWithInvalidCharWidth`): a control in one of them is sized by the width of "0"
const INVALID_CHAR_WIDTH_FAMILIES: [&str; 34] = [
    "American Typewriter",
    "Arial Hebrew",
    "Chalkboard",
    "Cochin",
    "Corsiva Hebrew",
    "Courier",
    "Euphemia UCAS",
    "Geneva",
    "Gill Sans",
    "Hei",
    "Helvetica",
    "Hoefler Text",
    "InaiMathi",
    "Kai",
    "Lucida Grande",
    "Marker Felt",
    "Monaco",
    "Mshtakan",
    "New Peninim MT",
    "Osaka",
    "Raanana",
    "STHeiti",
    "Symbol",
    "Times",
    "Apple Braille",
    "Apple LiGothic",
    "Apple LiSung",
    "Apple Symbols",
    "AppleGothic",
    "AppleMyungjo",
    "#GungSeo",
    "#HeadLineA",
    "#PCMyungjo",
    "#PilGi",
];

/// acrender: the average character width a text control of `layout`'s font (whose text is "0") is
/// sized by and how much its widest character adds to a one-line field, in CSS px, as Blink computes
/// them on this platform (`SimpleFontData::PlatformInit`, `layout_text_control::GetAvgCharWidth`,
/// `TextFieldIntrinsicInlineSize`): on macOS the width of "x" and the ascent, elsewhere the OS/2
/// average width and the font's bounding box; the width of "0" alone for a family whose average
/// Blink does not trust, or one wider than 1.7 zeros (a CJK font's full-width average)
fn control_char_widths(
    layout: &parley::Layout<TextBrush>,
    family: Option<&str>,
    font_size: f32,
    scale: f32,
) -> (f32, f32) {
    use skrifa::MetadataProvider as _;
    use skrifa::instance::{LocationRef, Size};
    use skrifa::metrics::{GlyphMetrics, Metrics};

    let zero = layout.full_width() / scale;
    let run = layout.lines().next().and_then(|line| {
        line.items().find_map(|item| match item {
            parley::PositionedLayoutItem::GlyphRun(run) => Some(*run.run()),
            parley::PositionedLayoutItem::InlineBox(_) => None,
        })
    });
    let Some(run) = run else {
        return (zero, 0.0);
    };
    let font = run.font();
    let Ok(font_ref) = skrifa::FontRef::from_index(font.data.as_ref(), font.index) else {
        return (zero, 0.0);
    };
    let size = Size::new(font_size);
    // what the text is drawn with: a system font is wider at the optical size of small text
    let coords: Vec<_> = (run.normalized_coords().iter())
        .map(|coord| skrifa::instance::NormalizedCoord::from_bits(coord.to_bits()))
        .collect();
    let location = LocationRef::new(&coords);
    let metrics = Metrics::new(&font_ref, size, location);
    let x_width = font_ref
        .charmap()
        .map('x')
        .and_then(|glyph| GlyphMetrics::new(&font_ref, size, location).advance_width(glyph))
        .or(metrics.x_height)
        .unwrap_or(0.0);
    let (average, widest) = if cfg!(target_os = "macos") {
        let ascent = crate::fonts::whole_ascent(font.data.id(), font_size);
        (x_width, ascent.unwrap_or_else(|| metrics.ascent.round()))
    } else {
        (
            metrics
                .average_width
                .filter(|width| *width > 0.0)
                .unwrap_or(x_width),
            metrics
                .bounds
                .map_or(0.0, |bounds| (bounds.x_max - bounds.x_min).round()),
        )
    };
    let trusted = family.is_none_or(|family| !INVALID_CHAR_WIDTH_FAMILIES.contains(&family))
        && !(zero > 0.0 && average > zero * 1.7);
    if !trusted || average <= 0.0 {
        return (zero, 0.0);
    }
    let average = average.max(average.round());
    (average, (widest - average).max(0.0))
}

fn create_checkbox_input(doc: &mut BaseDocument, input_element_id: NodeId) {
    let node = &mut doc.nodes[input_element_id];

    let element = &mut node.data.downcast_element_mut().unwrap();
    if !matches!(element.special_data, SpecialElementData::CheckboxInput(_)) {
        let checked = element.has_attr(local_name!("checked"));
        element.special_data = SpecialElementData::CheckboxInput(checked);
        element.set_checkbox_input_checked(checked);
        doc.acss_state_changed(input_element_id); // acrender
    }
}

/// acrender: builds the list markers, `::before` and `::after` of the inline element `element` and of
/// those in it
pub(super) fn flush_inline_pseudos(doc: &mut BaseDocument, element: NodeId) {
    build_marker(doc, element);
    flush_pseudo_elements(doc, element);
    flush_inline_pseudos_in(doc, element);
}

/// acrender: builds those of what is in the lines of `root`, an inline root or an inline element. It
/// is gone through with a stack of its own rather than recursively, as it can nest deeper than a
/// thread's stack holds frames
fn flush_inline_pseudos_in(doc: &mut BaseDocument, root: NodeId) {
    let mut pending = vec![root];
    while let Some(node_id) = pending.pop() {
        let children: Vec<NodeId> = match doc.nodes.splits.part(root, node_id) {
            Some(part) => part.children.clone(),
            None => doc.nodes[node_id].children.to_vec(),
        };
        for child_id in children {
            build_marker(doc, child_id);
            flush_pseudo_elements(doc, child_id);
            // acrender: recurse on the child's display, not the parent's
            // (upstream read `node_id`, so nested inline elements' pseudos
            // were never built)
            let display = doc.nodes[child_id]
                .display_style()
                .unwrap_or(Display::inline());
            let do_recurse = match (display.outside(), display.inside()) {
                (DisplayOutside::None, DisplayInside::Contents) => true,
                (DisplayOutside::Inline, DisplayInside::Flow) => true,
                (_, _) => false,
            };
            if do_recurse {
                pending.push(child_id);
            }
        }
    }
}

/// Find and return the "layout_children" (inline boxes) for an inline layout
/// without actually constructing the layout. This allows us to defer the expensive
/// construction of the Parley layout (which invokes text shaping) to a paralell phase.
pub(crate) fn find_inline_layout_embedded_boxes(
    doc: &mut BaseDocument,
    inline_context_root_node_id: NodeId,
    layout_children: &mut ThinVec<NodeId>,
) {
    flush_inline_pseudos_in(doc, inline_context_root_node_id);

    let root = inline_context_root_node_id;
    push_marker_image(doc, root, root, layout_children);
    let node = &doc.nodes[root];
    for child_id in node.boxes_and_pseudos() {
        find_inline_layout_embedded_boxes_recursive(doc, root, child_id, layout_children);
    }

    /// acrender: goes through `node_id` and what is in it in document order (a node's `::before`,
    /// children and `::after`), with a stack of its own rather than recursively, as inline content
    /// can nest deeper than a thread's stack holds frames
    fn find_inline_layout_embedded_boxes_recursive(
        doc: &mut BaseDocument,
        root: NodeId,
        node_id: NodeId,
        layout_children: &mut ThinVec<NodeId>,
    ) {
        // what is left to go through, last first, each with the node its layout parent is
        let mut pending = vec![(root, node_id)];
        while let Some((parent_id, node_id)) = pending.pop() {
            let node = &mut doc.nodes[node_id];
            if node.is_in_top_layer() {
                continue;
            }
            // acrender: a part of an element that blocks split
            if let Some(part) = doc.nodes.splits.part(root, node_id) {
                let inside = part.children.iter().rev();
                pending.extend(inside.map(|&child| (root, child)));
                if part.starts {
                    push_marker_image(doc, node_id, root, layout_children);
                }
                continue;
            }
            let node = &mut doc.nodes[node_id];

            // Set layout_parent for node.
            node.layout_parent.set(Some(parent_id));

            let inside: Option<NodeId> = match &node.data {
                NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                    // if the input type is hidden, hide it
                    if *element_data.name.local == *"input"
                        && let Some("hidden") = element_data.attr(local_name!("type"))
                    {
                        continue;
                    }

                    let display = node.display_style().unwrap_or(Display::inline());

                    match (display.outside(), display.inside()) {
                        (DisplayOutside::None, DisplayInside::None) => {
                            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                            // acrender: nothing is where its box was, or its parts
                            doc.nodes.splits.forget(node_id);
                            let node = &mut doc.nodes[node_id];
                            *node.unrounded_layout_mut() = Default::default();
                            *node.final_layout_mut() = Default::default();
                            None
                        }
                        (DisplayOutside::None, DisplayInside::Contents) => {
                            node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                            Some(parent_id)
                        }
                        (DisplayOutside::Inline, DisplayInside::Flow) => {
                            let tag_name = &element_data.name.local;

                            if is_inline_box_element(element_data) {
                                layout_children.push(node_id);
                                None
                            } else if *tag_name == local_name!("br") {
                                node.remove_damage(
                                    CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX,
                                );
                                None
                            } else {
                                node.remove_damage(
                                    CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX,
                                );
                                Some(node_id)
                            }
                        }
                        // Inline box
                        (_, _) => {
                            layout_children.push(node_id);
                            None
                        }
                    }
                }
                NodeData::Comment { .. } | NodeData::Text(_) => {
                    node.remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                    None
                }
                NodeData::Document(_) => unreachable!(),
            };
            // its content, to go through next: that of a `display: contents` element is laid out in
            // its parent
            if let Some(layout_parent) = inside {
                leave_box(doc, node_id);
                push_marker_image(doc, node_id, parent_id, layout_children);
                let node = &doc.nodes[node_id];
                let (before, after) = (node.before(), node.after());
                pending.extend(after.map(|after| (layout_parent, after)));
                pending.extend(
                    node.box_children()
                        .rev()
                        .map(|child| (layout_parent, child)),
                );
                pending.extend(before.map(|before| (layout_parent, before)));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};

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
        let viewport = Some(Viewport::new(300, 300, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    #[test]
    fn a_line_break_without_a_box_is_no_part_of_the_text() {
        let height = |doc: &BaseDocument| doc.nodes[by_id(doc, "x")].final_layout().size.height;
        for tag in ["br", "wbr"] {
            for hidden in ["hidden", "style='display: contents'"] {
                for around in ["block", "flex", "grid", "table", "inline-block"] {
                    let gone = format!("<{tag} {hidden}>");
                    let alone = load(&format!("<div id=x style='display: {around}'>{gone}</div>"));
                    assert_eq!(height(&alone), 0.0, "{gone} in {around}");
                    let style = format!("line-height: 20px; display: {around}");
                    let html = format!("<div id=x style='{style}'>one{gone}two</div>");
                    assert_eq!(height(&load(&html)), 20.0, "{gone} in {around}");
                }
            }
        }
        let mut doc = load("<div id=x style='line-height: 20px'><br id=b>");
        let line = by_id(&doc, "b");
        assert_eq!(height(&doc), 20.0);
        (doc.mutate()).set_attribute(line, crate::qual_name!("hidden"), "");
        doc.resolve(0.0);
        assert_eq!(height(&doc), 0.0);
    }

    #[test]
    fn a_field_shows_a_value_of_its_type() {
        for (field, shown) in [
            ("value='a&#10;b'", "ab"),
            ("value=' a '", " a "),
            ("type=EMAIL value=' a@b&#13; '", "a@b"),
            ("type=url value='&#9;a:b '", "a:b"),
            ("type=number value=-1.5e+3", "-1.5e+3"),
            ("type=number value=.5", ".5"),
            ("type=number value=1.", ""),
            ("type=number value=+1", ""),
            ("type=number value=1e999", ""),
            ("type=number value=' 1'", ""),
        ] {
            let doc = load(&format!("<input id=a {field}>"));
            let node = &doc.nodes[by_id(&doc, "a")];
            let text = node.element_data().unwrap().text_input_data().unwrap();
            assert_eq!(text.editor.raw_text(), shown, "{field}");
        }
    }

    #[test]
    fn a_placeholder_has_the_lines_its_field_has() {
        let shown = |html: &str| {
            let doc = load(html);
            let node = &doc.nodes[by_id(&doc, "a")];
            let text = node.element_data().unwrap().text_input_data().unwrap();
            let placeholder = text.placeholder.as_ref();
            placeholder.map(|editor| editor.raw_text().to_owned())
        };
        let text = "placeholder='a&#13;&#10;b&#10;&#13;c'";
        assert_eq!(shown(&format!("<input id=a {text}>")).unwrap(), "abc");
        let area = shown(&format!("<textarea id=a {text}></textarea>"));
        assert_eq!(area.unwrap(), "a\nb\n\nc");
        assert_eq!(shown("<input id=a placeholder='&#10;'>"), None);
    }

    /// Chrome 159 (but `ß` is `SS` there: here the caret counts the characters shown)
    #[test]
    fn a_field_shows_its_text_as_text_transform_has_it() {
        for (field, shown) in [
            (
                "<input style='text-transform: uppercase' value='abc stra\u{df}e'>",
                "ABC STRA\u{df}E",
            ),
            (
                "<input style='text-transform: capitalize' value='abc stra\u{df}e'>",
                "Abc Stra\u{df}e",
            ),
            (
                "<input style='text-transform: lowercase' value='AB \u{c9}'>",
                "ab \u{e9}",
            ),
            (
                "<textarea style='text-transform: uppercase'>a\nb</textarea>",
                "A\nB",
            ),
            (
                "<div style='text-transform: uppercase'><input value=abc></div>",
                "abc",
            ),
            (
                "<input type=password style='text-transform: uppercase' value=ab>",
                "\u{2022}\u{2022}",
            ),
        ] {
            let html = field.replacen("<input", "<input id=a", 1);
            let doc = load(&html.replacen("<textarea", "<textarea id=a", 1));
            let node = &doc.nodes[by_id(&doc, "a")];
            let text = node.element_data().unwrap().text_input_data().unwrap();
            assert_eq!(text.editor.raw_text(), shown, "{field}");
            assert_ne!(text.value(), "", "{field}");
        }
    }

    /// Chrome 159: a placeholder has the font, the case and the alignment of `::placeholder`, and
    /// in a field of one line the baseline of the text
    #[test]
    fn a_placeholder_is_laid_out_as_its_own_style_has_it() {
        let html = "<style>input { width: 200px; font-size: 20px; padding: 0 }\
            input::placeholder { font-size: 10px; text-transform: uppercase; text-align: right }\
            .big::placeholder { font-size: 40px; text-transform: none }</style>\
            <input id=a placeholder=hint><input id=b placeholder=hint style='text-align: center'>";
        let mut doc = load(html);
        let look = |doc: &BaseDocument, id: &str| {
            let node = &doc.nodes[by_id(doc, id)];
            let input = node.element_data().unwrap().text_input_data().unwrap();
            let placeholder = input.placeholder.as_ref().unwrap();
            let layout = placeholder.try_layout().unwrap();
            let baseline = |layout: &parley::Layout<crate::node::TextBrush>| {
                f64::from(layout.get(0).unwrap().metrics().baseline)
            };
            let (across, down) = node.placeholder_place(layout);
            let own = baseline(input.editor.try_layout().unwrap());
            assert!((down + baseline(layout) - own).abs() < 0.01, "{id}");
            assert!((across + f64::from(layout.full_width()) - 200.0).abs() < 0.01);
            (placeholder.raw_text().to_owned(), layout.full_width())
        };
        let (text, small) = look(&doc, "a");
        assert_eq!(text, "HINT");
        assert_eq!(look(&doc, "b"), (text, small));

        let field = by_id(&doc, "a");
        let class = crate::qual_name!("class");
        doc.mutate().set_attribute(field, class, "big");
        doc.resolve(0.0);
        let (text, big) = look(&doc, "a");
        assert_eq!(text, "hint");
        assert!(big > small * 2.5, "{big} {small}");
    }

    #[test]
    fn a_table_cell_outside_a_table_shrinks_to_its_text_in_an_anonymous_table() {
        let doc = load(
            "<style>body { margin: 0 } .c { display: table-cell; white-space: nowrap }</style>\
             <div style=\"display: table\"><div id=r class=c>Hello world</div></div>\
             <div style=\"width: 0\"><div id=c class=c>Hello world</div></div>",
        );
        let (r, c) = (by_id(&doc, "r"), by_id(&doc, "c"));
        let width = doc.nodes[c].final_layout().size.width;
        assert!(width > 0.0);
        assert_eq!(width, doc.nodes[r].final_layout().size.width);
    }

    #[test]
    fn consecutive_table_parts_outside_a_table_share_one_anonymous_table() {
        let doc = load(
            "<style>body { margin: 0 } span { display: table-cell }</style>\
             <div><span id=a>a</span> <span id=b>b</span></div>\
             <p><i style='display: contents'><span id=c>c</span></i> <span id=d>d</span></p>",
        );
        shares_a_table(&doc, "a", "b");
        // (they are the box's own where 'display: contents' is around them)
        shares_a_table(&doc, "c", "d");
    }

    /// Neither a transform nor lines are of an element that has no box any more
    #[test]
    fn a_box_that_is_none_any_more_leaves_its_transform_and_its_lines() {
        for display in ["inline", "contents"] {
            let mut doc = load("<div id=a style='transform: translate(5px)'><b id=b>b</b></div>");
            let a = by_id(&doc, "a");
            assert!(doc.nodes[a].transform().is_some());
            doc.mutate().set_style_property(a, "display", display);
            doc.resolve(0.0);
            assert!(doc.nodes[a].transform().is_none(), "{display}");
            let root = doc.nodes[by_id(&doc, "b")].inline_root_ancestor();
            assert_ne!(root.unwrap().id, a, "{display}");
        }
    }

    fn shares_a_table(doc: &BaseDocument, a: &str, b: &str) {
        let (a, b) = (by_id(doc, a), by_id(doc, b));
        let parent = doc.nodes[a].layout_parent.get();
        assert_eq!(parent, doc.nodes[b].layout_parent.get());
        assert!(doc.nodes[parent.unwrap()].flags.is_anonymous_table());
        let (a, b) = (
            doc.nodes[a].final_layout().location,
            doc.nodes[b].final_layout().location,
        );
        assert!(b.x > a.x && a.y == b.y);
    }

    /// acrender: a span a block was in, a layer, is laid out as a block of its own, with anonymous boxes for
    /// the inline content around the block; without the block, or as `display: contents`, it has no
    /// box, and must not keep the boxes it had (every resolve of a debug build checks that a box's
    /// layout children point back at it)
    #[test]
    fn a_span_that_stops_being_a_box_keeps_none_of_its_boxes() {
        for change in ["", "class=c"] {
            let mut doc = load(
                "<style>.c, .c div { display: contents } span { opacity: .5 }</style>text \
                 <span id=s>in \
                 <canvas width=5 height=5></canvas><b id=b><div>block</div></b></span> text",
            );
            let (s, b) = (by_id(&doc, "s"), by_id(&doc, "b"));
            assert!(!doc.nodes[s].anonymous_blocks.is_empty());
            let boxes = doc.nodes.len();
            if change.is_empty() {
                doc.mutate().remove_node(b);
            } else {
                let class = crate::QualName::new(None, crate::ns!(), "class".into());
                doc.mutate().set_attribute(s, class, "c");
            }
            doc.resolve(0.0);
            doc.resolve(0.0);
            assert!(doc.nodes[s].anonymous_blocks.is_empty(), "{change}");
            assert!(doc.nodes[s].layout_children.borrow().is_none(), "{change}");
            assert!(doc.nodes.len() < boxes, "{change}");
        }
    }

    /// acrender: a float or an out-of-flow box among inline content, in a block that also has a
    /// block child, stays on the line it sits on, and the inline content after it goes on in that
    /// line. Chrome 159 puts each group here on one line at these x (the same page headless,
    /// `getBoundingClientRect`); the lines' heights follow the machine's fonts, so only the x and
    /// the shared line are compared. The inline blocks sit at the top of their line, where an
    /// out-of-flow box's static position is, so that the line is shared in any font: on the
    /// baseline they sit lower when the font's ascent is taller than they are (Chrome 159 puts
    /// `aa` at 0 and `a1` at 5 in a font with `ascent-override: 150%`). The float's line is
    /// compared at Chrome's x with the `floats` feature (as libacde builds): without it a float is
    /// laid out as an inline box
    #[test]
    fn floats_and_out_of_flow_boxes_among_inline_content_stay_in_its_line() {
        let doc = load(
            "<style>body { margin: 0; font: 10px sans-serif } .w { width: 200px } \
             .ib { display: inline-block; width: 90px; height: 10px; vertical-align: top } \
             .abs { position: absolute; width: 5px; height: 5px }</style>\
             <div class=w><span class=ib id=a1></span><span class=abs id=aa></span>\
             <span class=ib id=a2></span><div>block</div></div>\
             <div class=w><span class=ib id=b1></span>\
             <span id=bf style=\"float: left; width: 20px; height: 10px\"></span>\
             <span class=ib id=b2></span><div>block</div></div>\
             <div class=w><span class=ib id=c1></span>\
             <span style=\"display: contents\"><span class=abs id=ca></span></span>\
             <span class=ib id=c2></span><div>block</div></div>\
             <div class=w><div>block</div><span class=abs id=da></span><span class=ib id=d1></span></div>\
             <div class=w><span class=ib id=e1></span>\
             <span style=\"position: fixed; width: 5px; height: 5px\" id=ef></span>\
             <span class=ib id=e2></span><div>block</div></div>",
        );
        let at = |id: &str| doc.nodes[by_id(&doc, id)].absolute_position(0.0, 0.0);
        let float = |x: f32| cfg!(feature = "floats").then_some(x);
        let lines: [&[(&str, Option<f32>)]; 5] = [
            &[("a1", Some(0.0)), ("aa", Some(90.0)), ("a2", Some(90.0))],
            &[
                ("b1", float(20.0)),
                ("bf", float(0.0)),
                ("b2", float(110.0)),
            ],
            &[("c1", Some(0.0)), ("ca", Some(90.0)), ("c2", Some(90.0))],
            &[("da", Some(0.0)), ("d1", Some(0.0))],
            &[("e1", Some(0.0)), ("ef", Some(90.0)), ("e2", Some(90.0))],
        ];
        for line in lines {
            let y = at(line[0].0).y;
            for (id, x) in line {
                let ours = at(id);
                assert_eq!(ours.y, y, "{id} is on the line of {}", line[0].0);
                if let Some(x) = x {
                    assert_eq!(ours.x, *x, "{id} at Chrome's x");
                }
            }
        }
    }

    /// Chrome 159: a block out of the flow is at the top of the line that nothing before it is on,
    /// else below it; an inline box out of the flow is where it would be in the line, though
    /// nothing is on it
    #[test]
    fn a_box_out_of_the_flow_is_where_it_would_be() {
        let abs = |tag: &str, id: &str| format!("<{tag} class=abs id={id}></{tag}>");
        let (block, box_) = (abs("div", "at"), "<b class=ib></b>");
        let span = abs("span", "at");
        let cases = [
            (format!("{block}<b class=ib></b>"), (0.0, 0.0)),
            (format!("<!-- x --> {block}text"), (0.0, 0.0)),
            (format!("<i>{block}</i>text"), (0.0, 0.0)),
            (format!("{box_}{block}"), (0.0, 20.0)),
            (format!("{box_}{block}{box_}"), (0.0, 20.0)),
            (format!("text{block}text"), (0.0, 20.0)),
            (format!("text<br>{block}text"), (0.0, 20.0)),
            (format!("<div class=r>{span}</div>"), (100.0, 0.0)),
            (format!("<div class=c>{span}</div>"), (50.0, 0.0)),
            (format!("<div class=c>{block}</div>"), (0.0, 0.0)),
            (format!("<div class=c dir=rtl>{span}</div>"), (45.0, 0.0)),
        ];
        for (body, (x, y)) in cases {
            let doc = load(&format!(
                "<style>body {{ margin: 0; width: 100px; font: 10px/20px sans-serif }} \
                 .r {{ text-align: right }} .c {{ text-align: center }} \
                 .ib {{ display: inline-block; width: 9px; height: 5px }} \
                 .abs {{ position: absolute; width: 5px; height: 5px }}</style>{body}"
            ));
            let at = doc.nodes[by_id(&doc, "at")].absolute_position(0.0, 0.0);
            assert_eq!((at.x, at.y), (x, y), "{body}");
        }
    }

    /// Chrome 159: `<a>` around a block has no box of its own where no line holds a piece of it
    #[test]
    fn an_inline_split_by_blocks_is_no_box() {
        for style in [
            "",
            "width:50px;height:5px",
            "max-width:100px;min-height:90px",
            "padding:10px 0",
            "margin:10px 0",
            "border-bottom:2px solid",
            "overflow:hidden;height:5px",
            "transform:translateX(50px)",
            "aspect-ratio:1",
        ] {
            let mut doc = load(&format!(
                "<!doctype html><body style=\"margin:0;width:600px\"><div id=around>\
                 <a id=a style=\"{style}\"><div id=d style=\"height:20px\"></div></a></div></body>"
            ));
            doc.resolve(0.0);
            for name in ["around", "a", "d"] {
                let rect = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
                let rect = [rect.x, rect.y, rect.width, rect.height];
                assert_eq!(rect, [0.0, 0.0, 600.0, 20.0], "{style}: {name}");
            }
        }
    }

    /// The same of one with text in it
    #[test]
    fn an_inline_split_by_blocks_takes_no_size() {
        for style in ["width:50px;height:5px", "margin:10px 0", "overflow:hidden"] {
            let mut doc = load(&format!(
                "<!doctype html><body style=\"margin:0;width:600px;line-height:20px\">\
                 <a id=a style=\"{style}\">a<div id=d style=\"height:20px\"></div></a></body>"
            ));
            doc.resolve(0.0);
            let rect = doc.get_client_bounding_rect(by_id(&doc, "a")).unwrap();
            let rect = [rect.x, rect.y, rect.width, rect.height];
            assert_eq!((rect[0], rect[2]), (0.0, 600.0), "{style}");
            assert_eq!(doc.nodes[by_id(&doc, "d")].final_layout().location.y, 20.0);
        }
    }

    /// The texts in the lines of `id` and of the boxes in it, with the font sizes in them
    fn lines_in(doc: &BaseDocument, id: &str) -> Vec<(String, Vec<f32>)> {
        let root = by_id(doc, id);
        let mut lines = Vec::new();
        for (_, node) in doc.nodes.iter() {
            let mut around = Some(node.id);
            while let Some(id) = around.filter(|&id| id != root) {
                around = doc.nodes[id].parent;
            }
            let inline = node
                .element_data()
                .and_then(|e| e.inline_layout_data.as_ref());
            if let (Some(_), Some(inline)) = (around, inline) {
                let mut sizes = Vec::new();
                for line in inline.layout.lines() {
                    sizes.extend(line.runs().map(|run| run.font_size()));
                }
                lines.push((inline.text.clone(), sizes));
            }
        }
        lines
    }

    /// Chrome 159: text right in an element with `display: contents` is that element's, whatever
    /// box holds it, and its `::before` and `::after` are there with it
    #[test]
    fn text_in_an_element_without_a_box_looks_as_the_element_does() {
        let flex = |display: &str| format!("<div id=t style=display:{display}>C</div>");
        for (around, before, texts) in [
            (
                "<div id=t>C<div></div></div>".to_owned(),
                "none",
                &["AB"][..],
            ),
            (
                "<div id=t>C<div></div></div>".to_owned(),
                "'cd'",
                &["CDABCD"],
            ),
            (flex("flex"), "none", &["AB"]),
            (flex("flex"), "'cd'", &["AB", "CD", "CD"]),
            (flex("grid"), "none", &["AB"]),
        ] {
            let html = around.replace('C', "<span class=c>ab</span>");
            let mut doc = load(&format!(
                "<!doctype html><style>body {{ font: 16px sans-serif }} \
                 .c {{ display: contents; font-size: 32px; text-transform: uppercase }} \
                 .c::before, .c::after {{ content: {before} }}</style>{html}",
            ));
            doc.resolve(0.0);
            let mut lines = lines_in(&doc, "t");
            lines.sort_by(|a, b| a.0.cmp(&b.0));
            let shown: Vec<&str> = lines.iter().map(|(text, _)| text.as_str()).collect();
            assert_eq!(shown, texts, "{around} {before}");
            let sizes = || lines.iter().flat_map(|(_, sizes)| sizes);
            assert!(sizes().all(|&size| size == 32.0), "{around}: {lines:?}");
        }
    }

    /// Two boxes on one line, as they are around text
    #[test]
    fn what_is_before_and_after_nothing_in_an_element_without_a_box_shares_a_line() {
        let mut doc = load(
            "<!doctype html><style>body { font: 16px/20px sans-serif } .c { display: contents } \
             .c::before { content: 'ab' } .c::after { content: 'cd' }</style>\
             <div id=t><span class=c></span></div><div id=u><i class=c><b class=c></b></i></div>",
        );
        doc.resolve(0.0);
        for id in ["t", "u"] {
            let rect = doc.get_client_bounding_rect(by_id(&doc, id)).unwrap();
            assert_eq!(rect.height, 20.0, "{id}");
        }
    }

    #[test]
    fn white_space_in_an_element_without_a_box_separates_what_is_on_a_line() {
        let mut doc = load(
            "<!doctype html><style>.c { display: contents }</style>\
             <div id=t><div class=c> <b>ab</b> <i>cd</i> <div>ef</div> <b>gh</b> </div></div>",
        );
        doc.resolve(0.0);
        let texts: Vec<String> = lines_in(&doc, "t").into_iter().map(|line| line.0).collect();
        assert_eq!(texts, ["ef", "ab cd", "gh"]);
    }

    /// Chrome 159: `-webkit-text-security` shows a character for each UTF-16 unit, whatever
    /// `text-transform` makes of the text
    #[test]
    fn a_text_kept_secret_is_laid_out_as_dots() {
        let mut doc = load(
            "<!doctype html><style>.disc { -webkit-text-security: disc } \
             .square { -webkit-text-security: square; text-transform: uppercase }</style>\
             <p id=t class=disc>a b\u{1f600}<b>c</b></p>",
        );
        doc.resolve(0.0);
        let text = |doc: &BaseDocument| lines_in(doc, "t").remove(0).0;
        assert_eq!(text(&doc), "\u{2022}".repeat(6));
        let t = by_id(&doc, "t");
        for (class, shown) in [
            ("square", "\u{25a0}".repeat(6)),
            ("", "a b\u{1f600}c".to_owned()),
        ] {
            doc.mutate()
                .set_attribute(t, crate::qual_name!("class"), class);
            doc.resolve(0.0);
            assert_eq!(text(&doc), shown);
        }
    }
}
