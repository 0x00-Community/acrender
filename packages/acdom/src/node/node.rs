use super::{ElementState, HitWalk, TextBrush, TextLayout, pointer_events};
use crate::Document;
use crate::layout::damage::RestyleDamage;
use crate::layout::display::{Display, DisplayInside, DisplayOutside};
use crate::layout::paint_tree::{HoistedPaintChild, StackingContext};
#[cfg(feature = "svg")]
use crate::svg::SvgHit;
use crate::traits::events::{
    BlitzPointerEvent, BlitzPointerId, DomEventData, HitResult, PointerCoords,
};
use crate::traits::node_id::NodeId;
use crate::traits::shell::ShellProvider;
use acss::properties::keywords;
use acss::properties::keywords::{
    ContentVisibility, Isolation, MixBlendMode, Position, WhiteSpaceCollapse,
};
use acss::values::number::ComputedZIndex;
use acss::values::transform::{ComputedRotate, ComputedScale, ComputedTranslate};
use bitflags::bitflags;
use keyboard_types::Modifiers;
use kurbo::{Affine, Rect as KurboRect};
use markup5ever::{LocalName, local_name, ns};
use parley::{Cluster, ClusterSide};
use std::cell::{Cell, RefCell};
use std::fmt::Write;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use taffy::{Cache, prelude::Layout};
use thin_vec::ThinVec;

use super::{Attribute, DocumentData, ElementData, LayoutData};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DisplayOuter {
    Block,
    Inline,
    None,
}

bitflags! {
    #[derive(Clone, Copy, PartialEq)]
    pub struct NodeFlags: u32 {
        /// Whether the node is the root node of an Inline Formatting Context
        const IS_INLINE_ROOT = 0b00000001;
        /// Whether the node is the root node of an Table formatting context
        const IS_TABLE_ROOT = 0b00000010;
        /// Whether the node is "in the document" (~= has a parent and isn't a template node)
        const IS_IN_DOCUMENT = 0b00000100;
        /// Whether the node's node document is an XML document (not an HTML document)
        const IN_XML_DOCUMENT = 0b00001000;
        /// Whether the node is an anonymous table box wrapping table parts outside a table
        /// (CSS 2.1 §17.2.1) rather than an anonymous block box
        const IS_ANONYMOUS_TABLE = 0b00010000;
        /// acrender: whether the node is an anonymous table-row box wrapping children of a table or
        /// row group that are not rows (CSS Tables 3 §3.3 table fixup)
        const IS_ANONYMOUS_TABLE_ROW = 0b01000000;
        /// acrender: whether the node is an anonymous table-cell box wrapping children of a table row
        /// that are not cells (CSS Tables 3 §3.3 table fixup)
        const IS_ANONYMOUS_TABLE_CELL = 0b10000000;
        /// acrender: whether the node's node document has no browsing context (one made by
        /// `createHTMLDocument`, `createDocument` or `DOMParser`); the embedder keeps it, through
        /// `DocumentMutator::set_in_inert_document`
        const IN_INERT_DOCUMENT = 0b1_00000000;
        /// acrender: whether the node is a `<template>`'s contents fragment, whose node document
        /// is the template's inert template contents owner document
        const IS_TEMPLATE_CONTENTS = 0b10_00000000;
        /// acrender: whether the node's box is in the top layer (an element shown there, or its
        /// `::backdrop`): laid out in the root element and painted above everything in it
        const IN_TOP_LAYER = 0b100_00000000;
        /// acrender: whether the node is an inline that blocks in it split (CSS2 §9.2.1.1), which is
        /// laid out as a block around them
        const IS_SPLIT_INLINE = 1 << 11;
        /// acrender: whether such an inline has nothing but blocks in it
        const HOLDS_ONLY_BLOCKS = 1 << 12;
        /// acrender: whether the node is a table cell that starts in a row or column taken out by
        /// `visibility: collapse`, which neither it nor what is in it is seen of
        const IS_IN_COLLAPSED_TRACK = 1 << 13;
        /// acrender: whether the node is painted in a view transition, not in its own place
        const SHOWN_IN_TRANSITION = 1 << 14;
        /// acrender: whether the element has `content-visibility: auto` and is too far off the screen
        /// for what is in it to be laid out (or it is not known yet whether it is)
        const IS_FAR_OFF = 1 << 15;
        /// acrender: whether what is in such an element is laid out all the same, for a script
        const IS_LAID_OUT_FAR_OFF = 1 << 16;
        /// acrender: whether the text of the inline root is not built, being in such an element
        const TEXT_IS_LEFT_OUT = 1 << 17;
    }
}

impl NodeFlags {
    #[inline(always)]
    pub fn is_inline_root(&self) -> bool {
        self.contains(Self::IS_INLINE_ROOT)
    }

    #[inline(always)]
    pub fn is_table_root(&self) -> bool {
        self.contains(Self::IS_TABLE_ROOT)
    }

    #[inline(always)]
    pub fn is_in_document(&self) -> bool {
        self.contains(Self::IS_IN_DOCUMENT)
    }

    #[inline(always)]
    pub fn in_xml_document(&self) -> bool {
        self.contains(Self::IN_XML_DOCUMENT)
    }

    /// acrender: see [`NodeFlags::IN_INERT_DOCUMENT`]
    #[inline(always)]
    pub fn in_inert_document(&self) -> bool {
        self.contains(Self::IN_INERT_DOCUMENT)
    }

    #[inline(always)]
    pub fn is_anonymous_table(&self) -> bool {
        self.contains(Self::IS_ANONYMOUS_TABLE)
    }

    /// acrender: whether the node is an anonymous table box (table, row or cell) made by the table
    /// fixup; its `parent` is the box whose children it wraps
    #[inline(always)]
    pub fn is_anonymous_table_box(&self) -> bool {
        self.intersects(
            Self::IS_ANONYMOUS_TABLE | Self::IS_ANONYMOUS_TABLE_ROW | Self::IS_ANONYMOUS_TABLE_CELL,
        )
    }

    #[inline(always)]
    pub fn reset_construction_flags(&mut self) {
        self.remove(Self::IS_INLINE_ROOT);
        self.remove(Self::IS_TABLE_ROOT);
        self.remove(Self::IS_SPLIT_INLINE | Self::HOLDS_ONLY_BLOCKS);
        self.remove(Self::TEXT_IS_LEFT_OUT);
    }
}

pub struct Node {
    // The actual tree we belong to. This is unsafe!!
    tree: *mut crate::NodeTree,

    /// Our Id
    pub id: NodeId,
    /// Our parent's ID (acrender: in the flat tree; see `shadow.rs` and [`Node::dom_parent`])
    pub parent: Option<NodeId>,
    /// What are our children? (acrender: in the flat tree; see [`Node::dom_children`])
    pub children: ThinVec<NodeId>,
    /// acrender: the links of the DOM where they are not those of the flat tree
    pub(crate) shadow: Option<Box<crate::shadow::ShadowLinks>>,
    /// Our parent in the layout hierachy: a separate list that includes anonymous collections of inline elements
    pub layout_parent: Cell<Option<NodeId>>,
    /// A separate child list that includes anonymous collections of inline elements
    pub layout_children: RefCell<Option<ThinVec<NodeId>>>,
    /// Out-of-flow (absolutely/fixed positioned) boxes for which this node is the
    /// containing block. Recorded by Taffy's out-of-flow positioning pass. The
    /// `Layout.location` of these boxes is relative to this node's border box.
    pub hoisted_children: RefCell<ThinVec<NodeId>>,
    /// For an out-of-flow box that was hoisted by Taffy's out-of-flow positioning
    /// pass, the node whose `hoisted_children` list contains it (its containing
    /// block). The box's `Layout.location` is relative to this node rather than
    /// to its `layout_parent`. `None` for in-flow boxes.
    pub oof_containing_block: Cell<Option<NodeId>>,
    /// Anonymous block boxes created for this node during layout construction.
    ///
    /// Anonymous blocks live only in the slab (they are not part of the DOM
    /// `children` list), so we track the ones we own here to be able to
    /// deallocate them when this node is reconstructed.
    pub anonymous_blocks: ThinVec<NodeId>,
    /// The same as layout_children, but sorted by z-index
    pub paint_children: RefCell<Option<ThinVec<NodeId>>>,
    pub stacking_context: Option<Box<StackingContext>>,
    /// The hoisted entries this node's subtree pushed into the enclosing
    /// stacking context on its last (non-skipped) paint-tree build. Replayed
    /// when the subtree is skipped as clean. Empty for stacking-context roots.
    pub sc_contribution_cache: RefCell<ThinVec<HoistedPaintChild>>,
    /// acrender: this scroll container's overlay scrollbars are painted by an entry of its
    /// stacking context after the layers it contains, not by the box itself (see
    /// `HoistedPaintChild::scrollbars`)
    pub hoisted_scrollbars: Cell<bool>,
    /// acrender: the layout pass that last asked for [`Self::layout_flags`], and what they were
    pub(crate) known_layout_flags: Cell<(u32, acss_taffy::StyleFlags)>,

    // Flags
    pub flags: NodeFlags,
    /// Whether the node's box is out of flow (absolutely positioned and not `display: none`).
    /// Written by the style traversal from the node's new primary style, so that layout
    /// passes can test it without reading styles.
    pub out_of_flow: AtomicBool,

    /// Node type (Element, TextNode, etc) specific data.
    ///
    /// For element nodes this holds the [`ElementData`], which stores most of
    /// the per-node style/layout state. For the document node it holds the
    /// [`DocumentData`]. Access the moved fields through the forwarding methods
    /// on [`Node`] (e.g. [`Node::style`], [`Node::final_layout`]).
    pub data: NodeData,
}

unsafe impl Send for Node {}
unsafe impl Sync for Node {}

/// Generates forwarding accessors for fields that live on both [`ElementData`]
/// (element / anonymous block nodes) and [`DocumentData`] (the document node).
macro_rules! universal_accessors {
    ($($(#[$meta:meta])* $field:ident / $field_mut:ident : $ty:ty),* $(,)?) => {
        impl Node {
            $(
                $(#[$meta])*
                #[inline]
                pub fn $field(&self) -> &$ty {
                    match &self.data {
                        NodeData::Element(data) | NodeData::AnonymousBlock(data) => &data.$field,
                        NodeData::Document(data) => &data.$field,
                        _ => panic!(concat!("`", stringify!($field), "` is not available on this node kind")),
                    }
                }

                $(#[$meta])*
                #[inline]
                pub fn $field_mut(&mut self) -> &mut $ty {
                    match &mut self.data {
                        NodeData::Element(data) | NodeData::AnonymousBlock(data) => &mut data.$field,
                        NodeData::Document(data) => &mut data.$field,
                        _ => panic!(concat!("`", stringify!($field), "` is not available on this node kind")),
                    }
                }
            )*
        }
    };
}

universal_accessors! {
    transform / transform_mut: Option<Box<Affine>>,
    display_constructed_as / display_constructed_as_mut: Display,
}

impl Node {
    /// This node's layout output state, or a shared default if layout has
    /// never written to this node.
    ///
    /// Panics for node kinds which do not participate in layout (text and
    /// comment nodes).
    #[inline]
    pub fn layout_data(&self) -> &LayoutData {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.layout_data(),
            NodeData::Document(data) => data.layout_data(),
            _ => panic!("`layout_data` is not available on this node kind"),
        }
    }

    /// Mutable access to this node's layout output state, allocating it if it
    /// does not yet exist.
    ///
    /// Panics for node kinds which do not participate in layout (text and
    /// comment nodes).
    #[inline]
    pub fn layout_data_mut(&mut self) -> &mut LayoutData {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.layout_data_mut(),
            NodeData::Document(data) => data.layout_data_mut(),
            _ => panic!("`layout_data` is not available on this node kind"),
        }
    }

    /// Mutable access to this node's layout output state, if it has been
    /// allocated. Never allocates. Returns `None` for node kinds which do not
    /// participate in layout.
    #[inline]
    pub fn try_layout_data(&self) -> Option<&LayoutData> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.layout_data.as_deref(),
            NodeData::Document(data) => data.layout_data.as_deref(),
            _ => None,
        }
    }

    pub fn try_layout_data_mut(&mut self) -> Option<&mut LayoutData> {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                data.layout_data.as_deref_mut()
            }
            NodeData::Document(data) => data.layout_data.as_deref_mut(),
            _ => None,
        }
    }

    /// acrender: what moves the contents of a table cell down to the baseline of its row, physical
    pub(crate) fn baseline_shift(&self) -> taffy::Rect<f32> {
        let data = self.try_layout_data();
        data.map_or(taffy::Rect::ZERO, |data| data.baseline_shift)
    }

    /// Clear this node's taffy layout cache without allocating `LayoutData`
    /// for nodes that have never been laid out.
    #[inline]
    pub fn clear_layout_cache(&mut self) {
        if let Some(layout_data) = self.try_layout_data_mut() {
            layout_data.clear_caches();
            layout_data.cell_baseline = None;
        }
    }

    /// Clear this node's taffy layout cache and any cached inline
    /// `content_widths`, forcing a full relayout of it on the next pass.
    pub fn invalidate_layout_cache(&mut self) {
        self.clear_layout_cache();
        if let Some(inline_layout) = self
            .data
            .downcast_element_mut()
            .and_then(|el| el.inline_layout_data.as_mut())
        {
            inline_layout.content_widths = None;
        }
    }

    #[inline]
    pub fn cache(&self) -> &Cache {
        &self.layout_data().cache
    }

    #[inline]
    pub fn cache_mut(&mut self) -> &mut Cache {
        &mut self.layout_data_mut().cache
    }

    #[inline]
    pub fn unrounded_layout(&self) -> &Layout {
        &self.layout_data().unrounded_layout
    }

    #[inline]
    pub fn unrounded_layout_mut(&mut self) -> &mut Layout {
        &mut self.layout_data_mut().unrounded_layout
    }

    #[inline]
    pub fn final_layout(&self) -> &Layout {
        &self.layout_data().final_layout
    }

    /// acrender: where the text of this box starts from its border box, in CSS px: its content edge,
    /// across at the place it has before rounding (`LayoutData::text_shift`)
    pub fn text_origin(&self) -> kurbo::Point {
        let data = self.layout_data();
        let layout = &data.final_layout;
        // (lines that start at the right are as far from that side as they were laid out)
        let text = (self.element_data()).and_then(|e| e.inline_layout_data.as_deref());
        if let Some(text) = text.filter(|text| text.line_space().is_turned()) {
            let left = match text.frame.is_vertical_lr() {
                true => layout.padding.left + layout.border.left,
                false => {
                    let right = layout.padding.right + layout.border.right;
                    layout.size.width - right - text.content_size.height
                }
            };
            return kurbo::Point::new(
                f64::from(left),
                f64::from(layout.padding.top + layout.border.top + data.text_shift),
            );
        }
        kurbo::Point::new(
            f64::from(layout.padding.left + layout.border.left + data.text_shift),
            f64::from(layout.padding.top + layout.border.top + data.text_drop),
        )
    }

    #[inline]
    pub fn final_layout_mut(&mut self) -> &mut Layout {
        &mut self.layout_data_mut().final_layout
    }

    #[inline]
    pub fn scroll_offset(&self) -> &crate::Point<f64> {
        &self.layout_data().scroll_offset
    }

    #[inline]
    pub fn scroll_offset_mut(&mut self) -> &mut crate::Point<f64> {
        &mut self.layout_data_mut().scroll_offset
    }

    /// acrender: how far `position: sticky` moves the box from its place in the flow (see
    /// `LayoutData::sticky_offset`)
    #[inline]
    pub fn sticky_offset(&self) -> taffy::Point<f32> {
        self.layout_data().sticky_offset
    }

    #[inline]
    pub fn scrollable_overflow(&self) -> &KurboRect {
        &self.layout_data().scrollable_overflow
    }

    #[inline]
    pub fn scrollable_overflow_mut(&mut self) -> &mut KurboRect {
        &mut self.layout_data_mut().scrollable_overflow
    }

    /// acrender: the area the box and what it holds may paint, its shadows, outlines and text
    /// ink included (see `layout::ink`): in the box's own space (before its transform), in
    /// device pixels, as [`scrollable_overflow`](Self::scrollable_overflow)
    #[inline]
    pub fn ink_overflow(&self) -> &KurboRect {
        &self.layout_data().ink_overflow
    }

    /// [`ink_overflow`](Self::ink_overflow) as the box's own `filter` spreads it: what is seen of
    /// the box from outside
    #[inline]
    pub fn filtered_ink(&self) -> &KurboRect {
        let data = self.layout_data();
        data.filtered_ink.as_deref().unwrap_or(&data.ink_overflow)
    }

    /// The `damaged_descendants` flag, if this node kind carries it (element or
    /// document nodes). Returns `None` for text/comment nodes.
    #[inline]
    fn damaged_descendants_flag(&self) -> Option<&AtomicBool> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => {
                Some(&data.damaged_descendants)
            }
            NodeData::Document(data) => Some(&data.damaged_descendants),
            _ => None,
        }
    }

    #[inline]
    pub fn before(&self) -> Option<NodeId> {
        self.element_data().and_then(|data| data.before)
    }

    #[inline]
    pub fn after(&self) -> Option<NodeId> {
        self.element_data().and_then(|data| data.after)
    }

    /// acrender: the `::backdrop` box of an element in the top layer
    #[inline]
    pub fn backdrop(&self) -> Option<NodeId> {
        self.element_data().and_then(|data| data.backdrop)
    }

    /// acrender: the box of this list item's marker when it has a style of its own or is an image
    /// (see `layout::list`)
    #[inline]
    pub fn marker(&self) -> Option<NodeId> {
        self.element_data().and_then(|data| data.marker)
    }

    /// acrender: whether it is an image that `content` or `list-style-image` puts in the page
    pub(crate) fn is_generated_image(&self) -> bool {
        matches!(&self.data, NodeData::AnonymousBlock(element) if element.name.local == local_name!("img"))
    }

    /// acrender: whether it is an open popover, a modal dialog or a fullscreen element
    pub fn is_asked_into_top_layer(&self) -> bool {
        let states = self.element_data().map(|e| e.element_state);
        states.is_some_and(|states| states.intersects(ElementState::TOP_LAYER))
    }

    /// acrender: whether its box is in the top layer (see `layout::top_layer`), not in its parent
    #[inline]
    pub fn is_in_top_layer(&self) -> bool {
        self.flags.contains(NodeFlags::IN_TOP_LAYER)
    }
}

impl Node {
    pub(crate) fn new(tree: *mut crate::NodeTree, id: NodeId, data: NodeData) -> Self {
        Self {
            tree,

            id,
            parent: None,
            children: ThinVec::new(),
            shadow: None,
            layout_parent: Cell::new(None),
            oof_containing_block: Cell::new(None),
            layout_children: RefCell::new(None),
            hoisted_children: RefCell::new(ThinVec::new()),
            anonymous_blocks: ThinVec::new(),
            paint_children: RefCell::new(None),
            stacking_context: None,
            sc_contribution_cache: RefCell::new(ThinVec::new()),
            hoisted_scrollbars: Cell::new(false),
            known_layout_flags: Cell::default(),

            flags: NodeFlags::empty(),
            out_of_flow: AtomicBool::new(false),
            data,
        }
    }

    pub(crate) fn set_transform(
        &mut self,
        scale: f32,
        offset: Option<crate::layout::offset::Offset>,
    ) -> Option<Affine> {
        let style = self.style().filter(|_| !self.is_split_inline());
        let transform = style.and_then(|s| {
            // Resolve the transform in CSS pixels, then convert it to device-pixel space
            // (S * T * S^-1): translation components are scaled, linear components are not.
            let reference = self.transform_reference();
            crate::acss_to_kurbo::resolve_2d_transform(s, reference, offset).map(|t| {
                let scale = scale as f64;
                let [m11, m12, m21, m22, m41, m42] = t.as_coeffs();
                Affine::new([m11, m12, m21, m22, m41 * scale, m42 * scale])
            })
        });

        let slot = self.transform_mut();
        match (slot.as_deref_mut(), transform) {
            (Some(existing), Some(new)) => *existing = new,
            (None, Some(new)) => *slot = Some(Box::new(new)),
            (_, None) => *slot = None,
        }
        transform
    }

    /// acrender: the box its `transform-origin` and the percentages of its transforms are of
    /// (`transform-box`), from the top left of its border box, in layout px. As in Blink it is not
    /// rounded to whole pixels, as the painted box is: `translateX(-50%)` of a box 69.3px wide
    /// moves it by 34.65px
    pub(crate) fn transform_reference(&self) -> kurbo::Rect {
        let mut layout = *self.final_layout();
        layout.size = self.layout_data().exact_size;
        self.transform_reference_in(&layout)
    }

    pub(crate) fn transform_reference_in(&self, layout: &taffy::Layout) -> kurbo::Rect {
        let of_content = self.style().is_some_and(|style| {
            matches!(
                style.groups.transform_box(),
                keywords::TransformBox::ContentBox | keywords::TransformBox::FillBox
            )
        });
        let (at, size) = match of_content {
            true => (
                (
                    layout.border.left + layout.padding.left,
                    layout.border.top + layout.padding.top,
                ),
                (layout.content_box_width(), layout.content_box_height()),
            ),
            false => ((0.0, 0.0), (layout.size.width, layout.size.height)),
        };
        kurbo::Rect::from_origin_size(
            (f64::from(at.0), f64::from(at.1)),
            (f64::from(size.0), f64::from(size.1)),
        )
    }

    pub fn pe_by_index(&self, index: usize) -> Option<NodeId> {
        match index {
            0 => self.after(),
            1 => self.before(),
            _ => panic!("Invalid pseudo element index"),
        }
    }

    pub fn set_pe_by_index(&mut self, index: usize, value: Option<NodeId>) {
        let Some(data) = self.element_data_mut() else {
            return;
        };
        match index {
            0 => data.after = value,
            1 => data.before = value,
            _ => panic!("Invalid pseudo element index"),
        }
    }

    /// acrender: the box's display from acss's computed `display` (button-like inputs are
    /// atomic boxes); `None` for boxes without a style
    pub fn display_style(&self) -> Option<Display> {
        let display = Display::from_acss(*self.style()?.groups.display());
        let element = self.element_data();
        Some(match element {
            Some(element) if element.is_button_input() => display.for_button_input(),
            // acrender: a replaced element and a form control are no part of a table (CSS Display
            // 3 §2.4)
            Some(element) if display.is_of_table() && element.is_never_of_table() => {
                Display::INLINE
            }
            // acrender: a fieldset holds its content in a box of its own, which is no table, and has no
            // marker (HTML's rendering of fieldset)
            Some(element) if element.name.local == local_name!("fieldset") => {
                display.for_fieldset()
            }
            // acrender: a token of a formula is a block container of text
            Some(_) if display.inside() == DisplayInside::Math && self.is_math_token() => {
                display.as_flow_root()
            }
            // acrender: a line break is text, whatever box its style asks for
            Some(_) if self.is_line_break() && !display.is_none() && !display.is_contents() => {
                Display::INLINE
            }
            _ => display,
        })
    }

    /// acrender: whether this is a `<br>` or a `<wbr>`, which is a part of the text around it like a
    /// character, whatever its `display` and `content` are (Chrome 159). (The root element is a
    /// box whatever it is, as no line could hold it)
    pub(crate) fn is_line_break(&self) -> bool {
        self.element_data().is_some_and(|element| {
            let name = &element.name;
            matches!(name.local, local_name!("br") | local_name!("wbr"))
                && name.ns == ns!(html)
                && !self.is_root_box()
        })
    }

    fn is_root_box(&self) -> bool {
        // (of a subtree that is dropped the parent goes before its children)
        (self.dom_parent().and_then(|parent| self.tree().get(parent)))
            .is_some_and(|parent| parent.data.kind() == NodeKind::Document)
    }

    /// acrender: the kind of this node in a flex or grid container, where a line break is among the
    /// text that anonymous items hold
    pub(crate) fn kind_among_items(&self) -> NodeKind {
        let is_shown = |display: Display| !display.is_none() && !display.is_contents();
        match self.is_line_break() && self.display_style().is_none_or(is_shown) {
            true => NodeKind::Text,
            false => self.data.kind(),
        }
    }

    /// acrender: the descendants are gone through with a stack of their own rather than
    /// recursively, as inline content can nest deeper than a thread's stack holds frames
    pub fn is_or_contains_block(&self) -> bool {
        let tree = self.tree();
        let mut pending = vec![self.id];
        while let Some(id) = pending.pop() {
            match tree[id].block_level_in_flow() {
                Some(true) => return true,
                Some(false) => {}
                None => {
                    let node = &tree[id];
                    pending.extend(node.children.iter().copied());
                    pending.extend(node.before().into_iter().chain(node.after()));
                }
            }
        }
        false
    }

    /// For [`is_or_contains_block`](Self::is_or_contains_block): `Some(true)` for an in-flow
    /// block-level box, `None` for an in-flow inline whose children decide, and `Some(false)` for
    /// anything else (its children do not count)
    fn block_level_in_flow(&self) -> Option<bool> {
        let display = self.display_style().unwrap_or(Display::inline());
        // it has no box to float or to take out of the flow
        if display.is_contents() {
            return None;
        }

        // Out-of-flow items do not count, and floated boxes do not break up the inline flow: they
        // participate in the inline formatting context as out-of-flow inline boxes
        if self.leaves_the_flow() {
            return Some(false);
        }
        match display.outside() {
            DisplayOutside::None => Some(false),
            DisplayOutside::Block => Some(true),
            // acrender: nor is what a script put in a line break
            _ if self.is_line_break() => Some(false),
            // acrender: what is in a replaced element (fallback content, the HTML in an `<svg>`) is not
            // laid out around it
            _ if (self.element_data())
                .is_some_and(crate::layout::replaced::is_replaced_element) =>
            {
                Some(false)
            }
            _ if display.inside() == DisplayInside::Flow => None,
            _ => Some(false),
        }
    }

    pub fn is_whitespace_node(&self) -> bool {
        match &self.data {
            NodeData::Text(data) => data.content.chars().all(|c| c.is_ascii_whitespace()),
            _ => false,
        }
    }

    /// Whether this is an empty or whitespace-only text node whose whitespace may be collapsed
    /// away under the `white-space-collapse` it inherits from its parent.
    pub fn is_collapsible_whitespace_node(&self) -> bool {
        let NodeData::Text(data) = &self.data else {
            return false;
        };
        if data.content.is_empty() {
            return true;
        }
        if !data.content.chars().all(|c| c.is_ascii_whitespace()) {
            return false;
        }
        let white_space_collapse = self
            .parent
            .and_then(|parent_id| self.with(parent_id).style())
            .map(|style| *style.groups.white_space_collapse());
        match white_space_collapse {
            Some(
                WhiteSpaceCollapse::Preserve
                | WhiteSpaceCollapse::BreakSpaces
                | WhiteSpaceCollapse::PreserveSpaces,
            ) => false,
            Some(WhiteSpaceCollapse::PreserveBreaks) => !data.content.contains('\n'),
            Some(WhiteSpaceCollapse::Collapse | WhiteSpaceCollapse::Discard) | None => true,
        }
    }

    /// acrender: `text`, that of this text node, as its parent's `text-transform` and
    /// `-webkit-text-security` show it after `preceding`, shown text it may go on a word of. What
    /// is in the first line of a block that styles it is shown as that says
    pub fn text_as_shown(&self, text: &str, preceding: &str) -> String {
        let Some((line, rest)) =
            (self.len_in_first_line()).map(|len| text.split_at_checked(len).unwrap_or((text, "")))
        else {
            return self.shown_in_line((0, text), preceding, false);
        };
        let mut shown = self.shown_in_line((0, line), preceding, true);
        if !rest.is_empty() {
            let before = format!("{preceding}{shown}");
            shown.push_str(&self.shown_in_line((line.len(), rest), &before, false));
        }
        shown
    }

    /// acrender: [`Self::text_as_shown`] of a `text` that is this node's from byte `start` on, but
    /// that `::first-line` has no part in it (Chrome's selection has the text of a first line
    /// without what that makes of it, though its `innerText` has it so)
    pub fn text_as_shown_from(&self, start: usize, text: &str, preceding: &str) -> String {
        self.shown_in_line((start, text), preceding, false)
    }

    /// acrender: how much of this text node is in a first line with styles of its own
    fn len_in_first_line(&self) -> Option<usize> {
        let root = self.inline_root_ancestor()?;
        let letter = (self.tree().first_letter_in(self.id)).map_or(0, |(_, len)| len);
        Some(letter + self.tree().in_first_line(root.id, self.id)?)
    }

    fn shown_in_line(
        &self,
        (start, text): (usize, &str),
        preceding: &str,
        first_line: bool,
    ) -> String {
        use crate::layout::text_transform::TextTransformer;
        // a first letter is shown as its box says
        let letter = self.tree().first_letter_in(self.id);
        if let Some((boxed, len)) = letter
            && start < len
            && let Some((letter, rest)) = text.split_at_checked((len - start).min(text.len()))
            && let Some(&inner) = self.with(boxed).children.first()
        {
            let mut shown = self.with(inner).text_as_shown(letter, preceding);
            let transform = self.case_transform(first_line);
            let mut transformer = TextTransformer::default();
            let before = format!("{preceding}{shown}");
            shown.push_str(transformer.transform_after(rest, &transform, &before));
            return shown;
        }
        TextTransformer::default()
            .transform_after(text, &self.case_transform(first_line), preceding)
            .to_owned()
    }

    /// acrender: what the parent of this text node makes of its letters
    fn case_transform(&self, first_line: bool) -> crate::layout::text_transform::CaseTransform {
        use crate::layout::text_transform::CaseTransform;
        let parent = self.parent.map(|parent| self.with(parent));
        let transform = parent.and_then(|parent| {
            let line = first_line.then(|| {
                let of = |id| self.tree().first_line_style(id);
                of(parent.id).or_else(|| of(self.inline_root_ancestor()?.id))
            });
            let style = line.flatten().or(parent.style())?;
            Some(CaseTransform::from_style(style, parent.language()))
        });
        transform.unwrap_or(CaseTransform::NONE)
    }

    pub fn is_focussable(&self) -> bool {
        self.data
            .downcast_element()
            .map(|el| el.is_focussable)
            .unwrap_or(false)
    }

    /// Returns whether this node or any of its descendants may carry damage.
    pub fn has_damaged_descendants(&self) -> bool {
        self.damaged_descendants_flag()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    }

    /// Clears the damaged_descendants flag on this node.
    pub fn unset_damaged_descendants(&self) {
        if let Some(flag) = self.damaged_descendants_flag() {
            flag.store(false, Ordering::Relaxed);
        }
    }

    /// Marks this node and all of its ancestors as (potentially) carrying
    /// damage, so that the damage propagation pass visits this node's subtree.
    ///
    /// The invariant is: if a node carries damage (or needs damage-phase
    /// processing such as pseudo-element style syncing), then it and all of
    /// its ancestors have `damaged_descendants` set.
    pub fn mark_damaged(&self) {
        if let Some(flag) = self.damaged_descendants_flag() {
            if flag.swap(true, Ordering::Relaxed) {
                return;
            }
        }
        let mut current_id = self.parent;
        while let Some(parent_id) = current_id {
            let parent = &self.tree()[parent_id];
            // If this ancestor already has damaged_descendants set, we can stop
            // because all further ancestors must also have it set
            if let Some(flag) = parent.damaged_descendants_flag() {
                if flag.swap(true, Ordering::Relaxed) {
                    break;
                }
            }
            current_id = parent.parent;
        }
    }

    /// acrender: the damage on this box (elements, anonymous boxes and the document node)
    pub fn damage(&self) -> Option<RestyleDamage> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => Some(data.damage),
            NodeData::Document(data) => Some(data.damage),
            _ => None,
        }
    }

    fn damage_slot(&mut self) -> Option<&mut RestyleDamage> {
        match &mut self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => Some(&mut data.damage),
            NodeData::Document(data) => Some(&mut data.damage),
            _ => None,
        }
    }

    pub fn set_damage(&mut self, damage: RestyleDamage) {
        if let Some(slot) = self.damage_slot() {
            *slot = damage;
        }
    }

    pub fn insert_damage(&mut self, damage: RestyleDamage) {
        if let Some(slot) = self.damage_slot() {
            *slot |= damage;
        }
        if !damage.is_empty() {
            self.mark_damaged();
        }
    }

    pub fn remove_damage(&mut self, damage: RestyleDamage) {
        if let Some(slot) = self.damage_slot() {
            slot.remove(damage);
        }
    }

    pub fn clear_damage_mut(&mut self) {
        if let Some(slot) = self.damage_slot() {
            *slot = RestyleDamage::empty();
        }
    }

    // State changes (hover/focus/active/disabled) only flip `element_state` bits: the document
    // tells acss the element's state changed (`acss_state_changed`) and acss restyles whatever
    // depends on it.
    pub fn hover(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.insert(ElementState::HOVER);
        }
    }

    pub fn unhover(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.remove(ElementState::HOVER);
        }
    }

    pub fn is_hovered(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::HOVER))
    }

    /// Mark this node as containing focus (`:focus-within`). Set on the
    /// focused element and all of its DOM ancestors.
    pub fn add_focus_within(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.insert(ElementState::FOCUS_WITHIN);
        }
    }

    /// Mark this node as no longer containing focus (`:focus-within`).
    pub fn remove_focus_within(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.remove(ElementState::FOCUS_WITHIN);
        }
    }

    /// Whether this node is the focused node or one of its DOM ancestors (`:focus-within`).
    pub fn contains_focus(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::FOCUS_WITHIN))
    }

    pub fn focus(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        if let Some(data) = self.element_data_mut() {
            data.element_state
                .insert(ElementState::FOCUS | ElementState::FOCUSRING);
        }

        // If focussing a text input, enable IME and set IME area
        if self
            .element_data()
            .and_then(|elem| elem.text_input_data())
            .is_some()
        {
            shell_provider.set_ime_enabled(true);
            let mut pos = self.absolute_position(0.0, 0.0);
            pos.x += self.final_layout().content_box_x();
            pos.y += self.final_layout().content_box_y();
            let width = self.final_layout().content_box_width();
            let height = self.final_layout().content_box_height();
            shell_provider.set_ime_cursor_area(pos.x, pos.y, width, height);
        }
    }

    pub fn blur(&mut self, shell_provider: Arc<dyn ShellProvider>) {
        if let Some(data) = self.element_data_mut() {
            data.element_state
                .remove(ElementState::FOCUS | ElementState::FOCUSRING);
        }

        // If blurring a text input, disable IME
        if self
            .element_data()
            .and_then(|elem| elem.text_input_data())
            .is_some()
        {
            shell_provider.set_ime_enabled(false);
        }
    }

    pub fn is_focussed(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::FOCUS))
    }

    pub fn active(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.insert(ElementState::ACTIVE);
        }
    }

    pub fn unactive(&mut self) {
        if let Some(data) = self.element_data_mut() {
            data.element_state.remove(ElementState::ACTIVE);
        }
    }

    pub fn is_active(&self) -> bool {
        self.element_data()
            .is_some_and(|data| data.element_state.contains(ElementState::ACTIVE))
    }

    // Marks the node as disabled if it can be.
    // It does not disable any children which should be disabled as well (relevant for the `select` element).
    pub fn disable(&mut self) {
        if let Some(data) = self.element_data_mut() {
            if data.can_be_disabled() {
                data.element_state.insert(ElementState::DISABLED);
                data.element_state.remove(ElementState::ENABLED);
            }
        }
    }

    // Marks the node as enabled if it can be.
    // It does not enable any children which should be enabled as well (relevant for the `select` element).
    pub fn enable(&mut self) {
        if let Some(data) = self.element_data_mut() {
            if data.can_be_disabled() {
                data.element_state.insert(ElementState::ENABLED);
                data.element_state.remove(ElementState::DISABLED);
            }
        }
    }

    pub fn subdoc(&self) -> Option<&dyn Document> {
        self.element_data().and_then(|el| el.sub_doc_data())
    }

    pub fn subdoc_mut(&mut self) -> Option<&mut dyn Document> {
        self.element_data_mut().and_then(|el| el.sub_doc_data_mut())
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NodeKind {
    Document,
    Element,
    AnonymousBlock,
    Text,
    Comment,
}

/// The different kinds of nodes in the DOM.
#[derive(Debug, Clone)]
pub enum NodeData {
    /// The `Document` itself - the root node of a HTML document.
    Document(Box<DocumentData>),

    /// An element with attributes.
    Element(Box<ElementData>),

    /// An anonymous block box
    AnonymousBlock(Box<ElementData>),

    /// A text node.
    Text(TextNodeData),

    /// A comment.
    Comment {
        /// The textual content of the comment
        contents: String,
    },
    // /// A `DOCTYPE` with name, public id, and system id. See
    // /// [document type declaration on wikipedia][https://en.wikipedia.org/wiki/Document_type_declaration]
    // Doctype { name: String, public_id: String, system_id: String },

    // /// A Processing instruction.
    // ProcessingInstruction { target: String, contents: String },
}

impl NodeData {
    pub fn downcast_element(&self) -> Option<&ElementData> {
        match self {
            Self::Element(data) => Some(data),
            Self::AnonymousBlock(data) => Some(data),
            _ => None,
        }
    }

    pub fn downcast_element_mut(&mut self) -> Option<&mut ElementData> {
        match self {
            Self::Element(data) => Some(data),
            Self::AnonymousBlock(data) => Some(data),
            _ => None,
        }
    }

    pub fn is_element_with_tag_name(&self, name: &impl PartialEq<LocalName>) -> bool {
        let Some(elem) = self.downcast_element() else {
            return false;
        };
        *name == elem.name.local
    }

    pub fn attrs(&self) -> Option<&[Attribute]> {
        Some(&self.downcast_element()?.attrs)
    }

    pub fn attr(&self, name: impl PartialEq<LocalName>) -> Option<&str> {
        self.downcast_element()?.attr(name)
    }

    pub fn has_attr(&self, name: impl PartialEq<LocalName>) -> bool {
        self.downcast_element()
            .is_some_and(|elem| elem.has_attr(name))
    }

    pub fn kind(&self) -> NodeKind {
        match self {
            NodeData::Document(_) => NodeKind::Document,
            NodeData::Element(_) => NodeKind::Element,
            NodeData::AnonymousBlock(_) => NodeKind::AnonymousBlock,
            NodeData::Text(_) => NodeKind::Text,
            NodeData::Comment { .. } => NodeKind::Comment,
        }
    }
}

#[derive(Debug, Clone)]
pub struct TextNodeData {
    /// The textual content of the text node
    pub content: String,
}

impl TextNodeData {
    pub fn new(content: String) -> Self {
        Self { content }
    }
}

/*
-> Computed styles
-> Layout
-----> Needs to happen only when styles are computed
*/

// type DomRefCell<T> = RefCell<T>;

// pub struct DomData {
//     // ... we can probs just get away with using the html5ever types directly. basically just using the servo dom, but without the bindings
//     local_name: html5ever::LocalName,
//     tag_name: html5ever::QualName,
//     namespace: html5ever::Namespace,
//     prefix: DomRefCell<Option<html5ever::Prefix>>,
//     attrs: DomRefCell<Vec<Attr>>,
//     // attrs: DomRefCell<Vec<Dom<Attr>>>,
//     id_attribute: DomRefCell<Option<Atom>>,
//     is: DomRefCell<Option<LocalName>>,
//     // style_attribute: DomRefCell<Option<Arc<Locked<PropertyDeclarationBlock>>>>,
//     // attr_list: MutNullableDom<NamedNodeMap>,
//     // class_list: MutNullableDom<DOMTokenList>,
//     state: Cell<ElementState>,
// }

impl Node {
    pub fn tree(&self) -> &crate::NodeTree {
        unsafe { &*self.tree }
    }

    #[track_caller]
    pub fn with(&self, id: NodeId) -> &Node {
        self.tree().get(id).unwrap()
    }

    /// The element state of this node (empty for nodes that are not elements)
    pub fn element_state(&self) -> ElementState {
        self.element_data()
            .map_or(ElementState::empty(), |data| data.element_state)
    }

    /// The parent node, if any
    pub fn parent_node(&self) -> Option<&Node> {
        self.parent.map(|id| self.with(id))
    }

    /// The first child that is an element, if any
    pub fn first_element_child(&self) -> Option<&Node> {
        self.children
            .iter()
            .map(|&id| self.with(id))
            .find(|child| child.is_element())
    }

    pub fn print_tree(&self, level: usize) {
        println!(
            "{} {} {:?} {} {:?}",
            "  ".repeat(level),
            self.id,
            self.parent,
            self.node_debug_str().replace('\n', ""),
            self.children
        );
        // println!("{} {:?}", "  ".repeat(level), self.children);
        for child_id in self.children.iter() {
            let child = self.with(*child_id);
            child.print_tree(level + 1)
        }
    }

    // Get the index of the current node in the parents child list
    pub fn index_of_child(&self, child_id: NodeId) -> Option<usize> {
        self.dom_children().iter().position(|id| *id == child_id)
    }

    // Get the index of the current node in the parents child list
    pub fn child_index(&self) -> Option<usize> {
        self.tree()[self.dom_parent()?].index_of_child(self.id)
    }

    // Get the nth node in the parents child list
    pub fn forward(&self, n: usize) -> Option<&Node> {
        let child_idx = self.child_index().unwrap_or(0);
        self.tree()[self.dom_parent()?]
            .dom_children()
            .get(child_idx + n)
            .map(|id| self.with(*id))
    }

    pub fn backward(&self, n: usize) -> Option<&Node> {
        let child_idx = self.child_index().unwrap_or(0);
        if child_idx < n {
            return None;
        }

        self.tree()[self.dom_parent()?]
            .dom_children()
            .get(child_idx - n)
            .map(|id| self.with(*id))
    }

    pub fn is_element(&self) -> bool {
        matches!(self.data, NodeData::Element { .. })
    }

    pub fn is_anonymous(&self) -> bool {
        matches!(self.data, NodeData::AnonymousBlock { .. })
    }

    pub fn is_text_node(&self) -> bool {
        matches!(self.data, NodeData::Text { .. })
    }

    pub fn element_data(&self) -> Option<&ElementData> {
        match self.data {
            NodeData::Element(ref data) => Some(data),
            NodeData::AnonymousBlock(ref data) => Some(data),
            _ => None,
        }
    }

    pub fn element_data_mut(&mut self) -> Option<&mut ElementData> {
        match self.data {
            NodeData::Element(ref mut data) => Some(data),
            NodeData::AnonymousBlock(ref mut data) => Some(data),
            _ => None,
        }
    }

    pub fn text_data(&self) -> Option<&TextNodeData> {
        match self.data {
            NodeData::Text(ref data) => Some(data),
            _ => None,
        }
    }

    pub fn text_data_mut(&mut self) -> Option<&mut TextNodeData> {
        match self.data {
            NodeData::Text(ref mut data) => Some(data),
            _ => None,
        }
    }

    pub fn node_debug_str(&self) -> String {
        let mut s = String::new();

        match &self.data {
            NodeData::Document(_) => write!(s, "DOCUMENT"),
            // NodeData::Doctype { name, .. } => write!(s, "DOCTYPE {name}"),
            NodeData::Text(data) => {
                let bytes = data.content.as_bytes();
                write!(
                    s,
                    "TEXT {}",
                    std::str::from_utf8(bytes.split_at(10.min(bytes.len())).0)
                        .unwrap_or("INVALID UTF8")
                )
            }
            NodeData::Comment { .. } => write!(s, "COMMENT"),
            NodeData::AnonymousBlock(_) => write!(s, "AnonymousBlock"),
            NodeData::Element(data) => {
                let name = &data.name;
                let class = self.attr(local_name!("class")).unwrap_or("");
                let id = self.attr(local_name!("id")).unwrap_or("");
                let display = self.display_constructed_as().css();
                write!(s, "<{}", name.local).unwrap();
                if !id.is_empty() {
                    write!(s, " #{id}").unwrap();
                }
                if !class.is_empty() {
                    if class.contains(' ') {
                        write!(s, " class=\"{class}\"").unwrap()
                    } else {
                        write!(s, " .{class}").unwrap()
                    }
                }
                write!(s, "> ({display})")
            } // NodeData::ProcessingInstruction { .. } => write!(s, "ProcessingInstruction"),
        }
        .unwrap();
        s
    }

    pub fn attrs(&self) -> Option<&[Attribute]> {
        Some(&self.element_data()?.attrs)
    }

    pub fn attr(&self, name: LocalName) -> Option<&str> {
        self.element_data()?.attr(name)
    }

    /// acrender: this box's acss computed style: an element's own, a `::before` / `::after`
    /// box's, or an anonymous block's inherit-only style. `None` for text, comments, the document
    /// node and boxes acss has not styled (not restyled yet, or inside `display: none`).
    #[inline]
    pub fn style(&self) -> Option<&std::sync::Arc<acss::ComputedStyle>> {
        match &self.data {
            NodeData::Element(data) | NodeData::AnonymousBlock(data) => data.style.as_ref(),
            _ => None,
        }
    }

    /// acrender: whether this element's white space is preserved (`white-space-collapse:
    /// preserve` or `preserve-spaces`, as in `pre-wrap`), so that hanging at the end of a line
    /// (see [`hanging_white_space`](crate::node::hanging_white_space)) it stays there
    pub fn preserves_white_space(&self) -> bool {
        self.style().is_some_and(|style| {
            crate::acss_to_parley::white_space_collapse(style)
                == parley::WhiteSpaceCollapse::Preserve
        })
    }

    /// acrender: the language text in this box is in, for shaping, line breaking and case
    /// mapping: the nearest `xml:lang` / `lang` on the box's element or an ancestor; without one the
    /// document's default language ([`DocumentConfig::default_lang`](crate::DocumentConfig), the
    /// embedder's UI language, used for font fallback). `lang=""` is an unknown language.
    pub fn language(&self) -> Option<&str> {
        self.declared_language()
            .or_else(|| self.tree().default_lang.as_deref())
    }

    /// acrender: [`language`](Self::language), if the content says so itself
    pub fn declared_language(&self) -> Option<&str> {
        let mut current = Some(self);
        while let Some(node) = current {
            if let Some(own) = node.element_data().and_then(|e| e.own_lang()) {
                return Some(own);
            }
            current = node.parent.map(|p| self.with(p));
        }
        self.tree().page_language.as_deref()
    }

    /// acrender: a form control is drawn as a native widget unless its `appearance` is `none`
    /// (https://drafts.csswg.org/css-ui-4/#appearance-switching); then it is an ordinary box. So is
    /// a progress bar or meter the page gave a background or border
    /// (https://drafts.csswg.org/css-ui-4/#appearance-disabling-properties)
    pub fn has_native_appearance(&self) -> bool {
        self.style().is_none_or(|style| {
            *style.groups.appearance() != keywords::Appearance::None
                && !(self.is_gauge()
                    && (style.has_author_background() || style.has_author_border()))
        })
    }

    /// acrender: the file input whose button (its `::file-selector-button` box) this is
    pub fn file_button_of(&self) -> Option<&Node> {
        if !matches!(self.data, NodeData::AnonymousBlock(_)) {
            return None;
        }
        let input = self.tree().get(self.parent?)?;
        let data = input.element_data()?;
        (data.is_file_input() && data.before == Some(self.id)).then_some(input)
    }

    /// acrender: a checkbox or radio button drawn as a native widget, which has no padding or border:
    /// Chrome's theme resets them (`LayoutTheme::AdjustCheckboxStyle` / `AdjustRadioStyle`), so the
    /// widget fills the box whatever the page sets
    pub fn is_native_checkbox_or_radio(&self) -> bool {
        self.element_data().is_some_and(|el| {
            el.name.local == local_name!("input")
                && el.attr(local_name!("type")).is_some_and(|t| {
                    t.eq_ignore_ascii_case("checkbox") || t.eq_ignore_ascii_case("radio")
                })
        }) && self.has_native_appearance()
    }

    /// Whether the node has any `contain` value, which blocks `writing-mode` propagation from
    /// `<body>` to the root (css-writing-modes-3 §8).
    #[cfg(feature = "writing-mode")]
    pub(crate) fn has_containment(&self) -> bool {
        self.style()
            .is_some_and(|style| *style.groups.contain() != acss::values::effects::Contain::None)
    }

    /// Whether the node is a flex container with a column `flex-direction`, i.e. aligns its
    /// children's `align-self` in its inline axis.
    pub(crate) fn is_column_flex_container(&self) -> bool {
        self.style().is_some_and(|s| {
            Display::from_acss(*s.groups.display()).inside() == DisplayInside::Flex
                && !self.element_data().is_some_and(|el| el.is_button_input())
                && matches!(
                    acss_taffy::convert::used_flex_direction(s),
                    keywords::FlexDirection::Column | keywords::FlexDirection::ColumnReverse
                )
        })
    }

    /// The writing mode the node's own layout algorithm runs in: its computed `writing-mode` and
    /// `direction` (horizontal-tb, ltr for nodes without styles)
    pub fn writing_mode(&self) -> acss_taffy::Frame {
        self.style()
            .map(|s| acss_taffy::Frame(s.axes))
            .unwrap_or_default()
    }

    /// acrender: how the bar of a control goes, with the text around it: whether down or up the page, and
    /// whether from the bottom or the right
    pub fn bar_direction(&self) -> (bool, bool) {
        let frame = self.writing_mode();
        (
            frame.swaps_axes(),
            frame.direction() == taffy::Direction::Rtl,
        )
    }

    /// The node's `display` as a [`taffy::Display`]. Returns [`taffy::Display::Block`]
    /// for nodes without computed styles (e.g. text nodes).
    pub fn taffy_display(&self) -> taffy::Display {
        self.style()
            .map(|style| {
                let display = Display::from_acss(*style.groups.display());
                let is_button = self.element_data().is_some_and(|el| el.is_button_input())
                    && !matches!(
                        display.inside(),
                        DisplayInside::None | DisplayInside::Contents
                    );
                let is_flow_root = self.is_multicol() || self.is_clamp_container();
                if is_flow_root || is_button {
                    taffy::Display::FlowRoot
                } else if self.is_fieldset_or_legend()
                    && (self.display_style()).is_some_and(|d| d.inside() == DisplayInside::Flow)
                {
                    // acrender: a fieldset and its rendered legend behave as `flow-root` (HTML's
                    // rendering of fieldset)
                    taffy::Display::FlowRoot
                } else {
                    acss_taffy::convert::display(*style.groups.display())
                }
            })
            .unwrap_or(taffy::Display::Block)
    }

    /// The node's `position` as a [`taffy::Position`]. Returns [`taffy::Position::Static`]
    /// for nodes without computed styles (e.g. text nodes).
    pub fn taffy_position(&self) -> taffy::Position {
        self.style()
            .filter(|_| !self.is_line_break())
            .map(|s| acss_taffy::convert::position(*s.groups.position()))
            .unwrap_or(taffy::Position::Static)
    }

    /// Whether the node is an out-of-flow box that Taffy positions from its containing
    /// block's hoisted child list rather than from its parent (`display: none` boxes
    /// generate no box and are never hoisted).
    pub fn is_out_of_flow(&self) -> bool {
        self.style().is_some_and(|s| style_is_out_of_flow(s)) && !self.is_line_break()
    }

    /// acrender: whether this is a float. A line break is none, whatever its `float` is, nor can it
    /// be positioned (Chrome 159)
    pub(crate) fn is_float(&self) -> bool {
        (self.style()).is_some_and(|style| *style.groups.float() != keywords::Float::None)
            && !self.is_line_break()
    }

    /// acrender: whether this is a float or an absolutely or fixed positioned box
    pub fn leaves_the_flow(&self) -> bool {
        if (self.display_style()).is_some_and(|display| display.is_contents()) {
            return false;
        }
        self.is_float()
            || !self.is_line_break()
                && (self.style()).is_some_and(|style| {
                    matches!(
                        style.groups.position(),
                        Position::Absolute | Position::Fixed
                    )
                })
    }

    pub fn text_content(&self) -> String {
        let mut out = String::new();
        self.write_text_content(&mut out);
        out
    }

    /// acrender: the text right in this node, without that of the elements in it (DOM "child text
    /// content"): what a `<style>` or a `<title>` says
    pub fn child_text_content(&self) -> String {
        let children = self.dom_children().iter().map(|&id| self.with(id));
        let texts = children.filter_map(|child| match &child.data {
            NodeData::Text(data) => Some(&*data.content),
            _ => None,
        });
        texts.collect()
    }

    fn write_text_content(&self, out: &mut String) {
        // acrender: an explicit stack rather than a call per level, for subtrees tens of thousands deep
        let mut stack = vec![self];
        while let Some(node) = stack.pop() {
            match &node.data {
                NodeData::Text(data) => {
                    out.push_str(&data.content);
                }
                NodeData::Element(..) | NodeData::AnonymousBlock(..) => {
                    stack.extend(
                        node.dom_children()
                            .iter()
                            .rev()
                            .map(|&child_id| self.with(child_id)),
                    );
                }
                _ => {}
            }
        }
    }

    /// The `order` sort key of this node within a flex/grid container's
    /// `layout_children`. The list is stable-sorted by this key when the
    /// container's children are constructed (`collect_layout_children`) and
    /// re-collected when a child's `order` changes (`REORDER_CHILDREN` damage).
    ///
    /// ::before/::after pseudos are flex/grid items and honor `order`. They
    /// sit first/last in the constructed list, and the sort is stable, so
    /// ties keep ::before first and ::after last. Out-of-flow children are
    /// not flex/grid items, so they key as 0 and keep source order.
    ///
    /// In a legacy flex container (`display: -webkit-box`) it is by `-webkit-box-ordinal-group`.
    pub fn order(&self, in_legacy_box: bool) -> i32 {
        self.style()
            .filter(|s| !matches!(s.groups.position(), Position::Absolute | Position::Fixed))
            .map(|s| match in_legacy_box {
                true => s.groups._webkit_box_ordinal_group().0 - 1,
                false => s.groups.order().0,
            })
            .unwrap_or(0)
    }

    pub fn z_index(&self) -> i32 {
        match self.style().map(|s| s.groups.z_index()) {
            Some(ComputedZIndex::Integer(z)) => *z,
            _ => 0,
        }
    }

    // https://developer.mozilla.org/en-US/docs/Web/CSS/CSS_positioned_layout/Stacking_context#features_creating_stacking_contexts
    pub fn is_stacking_context_root(&self, is_flex_or_grid_item: bool) -> bool {
        let Some(style) = self.style() else {
            return false;
        };

        let position = *style.groups.position();
        let has_z_index = *style.groups.z_index() != ComputedZIndex::Auto;

        if self.is_svg_foreign_object() || self.is_in_top_layer() || self.is_shown_in_transition() {
            return true;
        }

        let position_based = match position {
            Position::Fixed | Position::Sticky => true,
            Position::Relative | Position::Absolute => has_z_index,
            Position::Static => has_z_index && is_flex_or_grid_item,
        };
        // (what is in a box in space is put there with it)
        position_based
            || style_forms_stacking_context(style, !self.is_non_atomic_inline())
            || self.shares_space()
    }

    /// acrender: whether the box paints as a layer of its nearest stacking context rather than in
    /// its parent's paint order: a stacking-context root (`is_stacking_context_root`, as resolved
    /// for its parent) or a positioned box (CSS 2.1 Appendix E steps 8 and 9).
    pub fn paints_as_layer(&self, is_stacking_context_root: bool) -> bool {
        is_stacking_context_root
            || self.style().is_some_and(|style| {
                *style.groups.position() != Position::Static
                    && !matches!(style.groups.display(), acss::values::display::Display::None)
            })
    }

    /// acrender: the z-index the box is stacked by: its `z-index` where that applies (positioned
    /// boxes, flex and grid items), else `0` (a stacking context made by opacity, a transform ...
    /// stacks like `z-index: 0`).
    pub fn used_z_index(&self, is_flex_or_grid_item: bool) -> i32 {
        // the top layer is above every z-index; the root element lays its boxes out last, in order
        if self.is_in_top_layer() {
            return i32::MAX;
        }
        let applies = is_flex_or_grid_item
            || self
                .style()
                .is_some_and(|style| *style.groups.position() != Position::Static);
        if applies { self.z_index() } else { 0 }
    }

    /// Takes an (x, y) position (relative to the *parent's* top-left corner) and returns:
    ///    - None if the position is outside of this node's bounds
    ///    - Some(HitResult) if the position is within the node but doesn't match any children
    ///    - The result of recursively calling child.hit() on the the child element that is
    ///      positioned at that position if there is one.
    ///
    /// TODO: z-index
    /// (If multiple children are positioned at the position then a random one will be recursed into)
    pub fn hit(&self, x: f32, y: f32, scale: f64) -> Option<HitResult> {
        self.hit_inner(x, y, scale, &mut HitWalk::new(None))
    }

    /// [`hit`](Self::hit), also resolving the innermost overlay scrollbar
    /// thumb under the point into `walk` during the same descent (so
    /// thumb hit-testing shares the exact coordinate handling — transforms
    /// included — of every other hit test).
    pub(crate) fn hit_inner(
        &self,
        x: f32,
        y: f32,
        scale: f64,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        // acrender: a positioned inline span, a layer of its stacking context, is hit where it draws
        // its part of its inline root's lines (`hit_layer` gives the root it has noted)
        if self.is_layered_inline() {
            return self.hit_span_layer(self.inline_root_ancestor()?, x, y, walk);
        }
        // acrender: what a view transition shows is not hit, but the pseudo-elements it is in are
        if self.flags.contains(NodeFlags::SHOWN_IN_TRANSITION) {
            let is_transition = |layer: &&HoistedPaintChild| {
                let node = self.tree().get(layer.node_id);
                node.is_some_and(|node| node.is_in_top_layer() && !node.is_asked_into_top_layer())
            };
            let transition = self.stacking_context.as_ref()?;
            let transition = transition
                .pos_z_hoisted_children()
                .rev()
                .find(is_transition)?;
            return self.hit_layer(transition, x, y, scale, walk);
        }

        // acrender: the point in this box's own (border-box, unscrolled) coordinates: the
        // transform applies to the box with its scrolled content, so it is undone first
        let mut local_x = x - self.final_layout().location.x;
        let mut local_y = y - self.final_layout().location.y;
        if self.is_cut_at(local_x, local_y) {
            return None;
        }
        if let Some(t) = self.transform().as_deref() {
            // acrender: a non-invertible transform (`scale(0)`) shows nothing, so nothing in it is hit
            // (its inverse is all NaN / infinite, which upstream compared its way to arbitrary hits)
            let det = t.determinant();
            if !det.is_finite() || det.abs() < 1e-12 {
                return None;
            }
            let p = t.inverse() * kurbo::Point::new(local_x as f64 * scale, local_y as f64 * scale);
            local_x = (p.x / scale) as f32;
            local_y = (p.y / scale) as f32;
        }
        if let Some(space) = self.space() {
            let at = kurbo::Point::new(local_x as f64 * scale, local_y as f64 * scale);
            return self.hit_in_space(space, at, scale, walk);
        }
        self.hit_local(local_x, local_y, scale, walk)
    }

    /// acrender: [`hit_inner`](Self::hit_inner) at a point of this box's own (border-box,
    /// unscrolled) coordinates
    pub(super) fn hit_local(
        &self,
        local_x: f32,
        local_y: f32,
        scale: f64,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        // pointer-events:none makes this element transparent to hits, but its
        // descendants are still tested (one may restore pointer-events:auto).
        // acrender: so does `visibility: hidden` / `collapse` (CSS 2.1 §11.2: a visible descendant
        // of a hidden box is shown, and hit)
        let pointer_events_none = self.lets_hits_through();

        if self.cuts_off(local_x, local_y, walk) {
            return None;
        }
        let matches_self = self.border_box_contains(local_x, local_y);

        // acrender: what overflow clips is painted only inside the padding box (blitz-paint
        // render/element/tree.rs), so a point outside it reaches none of the descendants: a
        // scrolled card above its scroller's top edge is not under the point any more
        let clipped_out = !self.shows_overflow_at(local_x, local_y);
        // (a row or row group of a table is no target: between its cells the table is, as in Chrome)
        let is_target = !pointer_events_none && !self.is_row_or_group();
        let own_hit = |x, y, walk: &mut HitWalk| match matches_self && is_target {
            true => walk.met(HitResult {
                node_id: self.id,
                x,
                y,
                is_text: false,
                inline_root: None,
            }),
            false => None,
        };

        // acrender: `(x, y)` is in this box's border-box space with its scroll applied, where its
        // children and the layers of its stacking context are placed (blitz-paint
        // render/element/tree.rs); hit testing goes through them in the reverse of paint order
        let x = local_x + self.scroll_offset().x as f32;
        let y = local_y + self.scroll_offset().y as f32;
        let sc = self.stacking_context.as_deref();
        // acrender: the layers in reverse paint order; with this box's overflow clip around the
        // point (`clipped_out`), only those adopted from a containing block outside it (a fixed
        // submenu nested in a scrolling fixed menu), which paint outside the clip
        let layers = |negative: bool, walk: &mut HitWalk| {
            sc?.layers(negative)
                .iter()
                .rev()
                .filter(|child| !clipped_out || child.is_outside_clip_of(self.tree(), self.id))
                .find_map(|child| self.hit_layer(child, x, y, scale, walk))
        };

        // acrender: the areas below take in their top-left edges, not their bottom-right ones, as
        // boxes are hit (`border_box_contains`)
        let overflow_rect = self.final_layout().scrollable_overflow_rect;
        let matches_content = !(x < overflow_rect.left()
            || x >= overflow_rect.right() + self.scroll_offset().x as f32
            || y < overflow_rect.top()
            || y >= overflow_rect.bottom() + self.scroll_offset().y as f32);

        let matches_hoisted_content = match sc {
            Some(sc) => {
                // Both the point (after the scroll adjustment above) and the
                // bbox are in this node's unscrolled content coordinates.
                let bbox = sc.hoisted_content_bbox(self.tree(), self.id, scale);
                let inside = x >= bbox.left && x < bbox.right && y >= bbox.top && y < bbox.bottom;
                // (those in space can be anywhere)
                let in_space = |child: &HoistedPaintChild| {
                    let node = self.tree().get(child.node_id);
                    node.is_some_and(|node| node.space_of_other().is_some())
                };
                inside || self.space().is_some() && sc.children.iter().any(in_space)
            }
            None => false,
        };

        let matches_overflow = self.overflow_contains(x, y, scale);

        // acrender: what the tree of an `<svg>` has there, in it or past it
        let in_svg = match clipped_out {
            true => None,
            false => self.hit_svg_tree(x, y, scale, walk),
        };
        if !matches_self
            && !matches_content
            && !matches_hoisted_content
            && !matches_overflow
            && in_svg.is_none()
        {
            return None;
        }

        // Descendants overwrite, so the innermost scroll container's thumb
        // wins. Thumb coords are border-box relative (unscrolled).
        if matches_self && let Some(over) = self.over_content_at(local_x, local_y) {
            walk.over_content = Some(over);
        }

        // acrender: layers with z-index >= 0, positioned boxes with z-index: auto among them in tree order
        // (CSS 2.1 Appendix E steps 8 and 9)
        if matches_hoisted_content && let Some(hit) = layers(false, walk) {
            return Some(hit);
        }

        if clipped_out {
            if let Some(hit) = self.hit_left_out(local_x, local_y, scale, walk) {
                return Some(hit);
            }
            if matches_hoisted_content && let Some(hit) = layers(true, walk) {
                return Some(hit);
            }
            return own_hit(x, y, walk);
        }

        if in_svg.is_some() {
            return in_svg;
        }

        // acrender: in reverse paint order (CSS 2.1 Appendix E steps 7 to 4): the inline content of
        // the in-flow boxes painted in phases, later over earlier, then this box's own; their
        // floats; their backgrounds and borders
        if let Some(hit) = self.hit_flow(x, y, scale, walk, FlowPhase::InlineContent) {
            return Some(hit);
        }
        if let Some(hit) = self.hit_marker_and_lines(x, y, scale, walk) {
            return Some(hit);
        }
        if let Some(hit) = self.hit_flow(x, y, scale, walk, FlowPhase::Floats) {
            return Some(hit);
        }
        if let Some(hit) = self.hit_flow(x, y, scale, walk, FlowPhase::Backgrounds) {
            return Some(hit);
        }

        // acrender: negative z-index layers paint above this box's background and borders, below
        // all else it paints (CSS 2.1 Appendix E step 3)
        if matches_hoisted_content && let Some(hit) = layers(true, walk) {
            return Some(hit);
        }

        // Self (this node)
        let (x, y) = self.own_hit_point(x, y);
        own_hit(x, y, walk)
    }

    /// acrender: the tree an inline `<svg>` is drawn from
    #[cfg(feature = "svg")]
    fn svg_tree(&self) -> Option<&crate::svg::SvgTree> {
        match self.element_data()?.image_data()? {
            crate::node::ImageData::Svg(svg) => Some(&svg.as_inline()?.tree),
            _ => None,
        }
    }

    /// acrender: hit-test what is in an inline `<svg>` built from the DOM at `(x, y)` (its border-box
    /// space): a box in a `<foreignObject>`, or the `<svg>` for one of its shapes
    /// ([`crate::node::SvgHits`] tells which)
    #[cfg(feature = "svg")]
    fn hit_svg_tree(&self, x: f32, y: f32, scale: f64, walk: &mut HitWalk) -> Option<HitResult> {
        let svg = self.svg_tree()?;
        let layout = self.final_layout();
        let at = kurbo::Point::new(
            f64::from(x - layout.border.left - layout.padding.left),
            f64::from(y - layout.border.top - layout.padding.top),
        );
        let mut met = None;
        svg.hit(at, &mut |target| {
            met = match target {
                SvgHit::Box(id) => {
                    (self.tree().get(id)).and_then(|node| node.hit_inner(x, y, scale, walk))
                }
                SvgHit::Shape(_) if self.is_blocked() => None,
                // all that is there names the shapes too
                SvgHit::Shape(shape) => walk.met(HitResult {
                    node_id: match walk.all {
                        Some(_) => shape,
                        None => self.id,
                    },
                    x,
                    y,
                    is_text: false,
                    inline_root: None,
                }),
            };
            met.is_some()
        });
        met
    }

    #[cfg(not(feature = "svg"))]
    #[allow(clippy::unused_self, reason = "the same method with SVG")]
    fn hit_svg_tree(&self, _: f32, _: f32, _: f64, _: &mut HitWalk) -> Option<HitResult> {
        None
    }
    /// acrender: whether `(x, y)`, in this box's border-box space with its scroll applied, is where
    /// it or what it holds can be: in its scrollable overflow, or in its ink, which the boxes of the
    /// inline elements in its lines are in with their vertical padding and border
    fn overflow_contains(&self, x: f32, y: f32, scale: f64) -> bool {
        // both are in device pixels
        let area = self.scrollable_overflow().union(*self.ink_overflow());
        let (x, y) = (f64::from(x) * scale, f64::from(y) * scale);
        (area.x0..area.x1).contains(&x) && (area.y0..area.y1).contains(&y)
    }

    /// acrender: where a hit on this box's own box reports the point: an inline root's in its
    /// content box (as its text's hits, which caret placement reads), any other's in its border box
    /// (`(x, y)`, with its scroll applied)
    fn own_hit_point(&self, x: f32, y: f32) -> (f32, f32) {
        match self.flags.is_inline_root() {
            true => {
                let layout = self.final_layout();
                (
                    x - layout.padding.left - layout.border.left,
                    y - layout.padding.top - layout.border.top,
                )
            }
            false => (x, y),
        }
    }

    /// acrender: hit-test in `phase` the in-flow children of this box (its paint children), in
    /// reverse paint order, at `(x, y)` (this box's border-box space with its scroll applied): each
    /// painted in phases in that phase, each painted whole ([`Node::painted_whole_in`]) in its
    /// own phase only
    fn hit_flow(
        &self,
        x: f32,
        y: f32,
        scale: f64,
        walk: &mut HitWalk,
        phase: FlowPhase,
    ) -> Option<HitResult> {
        // acrender: the boxes in the tree of an `<svg>` are hit with its shapes (`hit_svg_tree`)
        #[cfg(feature = "svg")]
        if self.svg_tree().is_some() {
            return None;
        }
        let tree = self.tree();
        for child_id in self.paint_children.borrow().iter().flatten().rev() {
            // acrender: a list the next resolve has not rebuilt yet may still name a removed node
            let Some(child) = tree.get(*child_id) else {
                continue;
            };
            let hit = match child.painted_whole_in(self) {
                Some(whole) if whole == phase => {
                    crate::with_stack(|| child.hit_inner(x, y, scale, walk))
                }
                Some(_) => None,
                None => crate::with_stack(|| child.hit_phase(x, y, scale, walk, phase)),
            };
            if hit.is_some() {
                return hit;
            }
        }
        None
    }

    /// acrender: hit-test what this in-flow box, painted in phases, paints in `phase`, at `(x, y)`
    /// (its parent's space, as [`hit_inner`](Self::hit_inner)): in the inline content's phase its
    /// in-flow descendants' and its own inline content and replaced content, in the floats' phase
    /// its descendants' floats, in the backgrounds' phase its descendants' boxes and its own. Its
    /// overflow clip keeps its descendants from being hit outside it.
    fn hit_phase(
        &self,
        x: f32,
        y: f32,
        scale: f64,
        walk: &mut HitWalk,
        phase: FlowPhase,
    ) -> Option<HitResult> {
        let layout = self.final_layout();
        let (local_x, local_y) = (x - layout.location.x, y - layout.location.y);
        if self.cuts_off(local_x, local_y, walk) {
            return None;
        }
        let matches_self = self.border_box_contains(local_x, local_y);
        let clipped_out = !self.shows_overflow_at(local_x, local_y);
        let x = local_x + self.scroll_offset().x as f32;
        let y = local_y + self.scroll_offset().y as f32;
        let matches_overflow = self.overflow_contains(x, y, scale);
        // acrender: what the tree of an `<svg>` has there, in it or past it
        let in_svg = match phase {
            FlowPhase::InlineContent if !clipped_out => self.hit_svg_tree(x, y, scale, walk),
            _ => None,
        };
        if in_svg.is_some() {
            return in_svg;
        }
        if !matches_self && !matches_overflow {
            return None;
        }
        let own_hit = |walk: &mut HitWalk| {
            let (x, y) = self.own_hit_point(x, y);
            match matches_self && !self.lets_hits_through() {
                true => walk.met(HitResult {
                    node_id: self.id,
                    x,
                    y,
                    is_text: false,
                    inline_root: None,
                }),
                false => None,
            }
        };
        match phase {
            FlowPhase::InlineContent => {
                // Descendants overwrite, so the innermost scroll container's thumb wins (see
                // `hit_inner`)
                if matches_self && let Some(over) = self.over_content_at(local_x, local_y) {
                    walk.over_content = Some(over);
                }
                if clipped_out {
                    return self.hit_left_out(local_x, local_y, scale, walk);
                }
                if let Some(hit) = self.hit_flow(x, y, scale, walk, phase) {
                    return Some(hit);
                }
                if let Some(hit) = self.hit_marker_and_lines(x, y, scale, walk) {
                    return Some(hit);
                }
                let replaced = self
                    .element_data()
                    .is_some_and(crate::layout::replaced::is_replaced_element);
                if replaced { own_hit(walk) } else { None }
            }
            FlowPhase::Floats if clipped_out => None,
            FlowPhase::Floats => self.hit_flow(x, y, scale, walk, phase),
            FlowPhase::Backgrounds => {
                if !clipped_out && let Some(hit) = self.hit_flow(x, y, scale, walk, phase) {
                    return Some(hit);
                }
                own_hit(walk)
            }
        }
    }

    /// acrender: hit-test the children that what it clips leaves out
    /// ([`is_unclipped_by`](Self::is_unclipped_by)) at `(x, y)` (its border-box space)
    fn hit_left_out(&self, x: f32, y: f32, scale: f64, walk: &mut HitWalk) -> Option<HitResult> {
        if !self.may_leave_out_of_clip() {
            return None;
        }
        let children = self.paint_children.borrow();
        let children = children.as_deref().unwrap_or_default().iter().rev();
        children
            .filter_map(|child| self.tree().get(*child))
            .filter(|child| child.is_unclipped_by(self))
            .find_map(|child| child.hit_inner(x, y, scale, walk))
    }

    /// acrender: where this in-flow child of `parent` (one of its paint children) is painted and
    /// hit whole in its stacking context's paint order (CSS 2.1 Appendix E), as Chrome does: a
    /// float with the floats (step 5), an inline-level box (an inline block, an inline replaced
    /// element) and a flex or grid item with the inline content (step 7, atomically). So is a video,
    /// whose controls are the layers of a stacking context of its own. `None` for
    /// a box painted in each phase: its background with the backgrounds (step 4), its inline
    /// content with the inline content, its outline with the outlines.
    pub fn painted_whole_in(&self, parent: &Node) -> Option<FlowPhase> {
        use acss::properties::keywords::Float;
        let style = self.style()?;
        // acrender: with the shapes of the <svg> it is in
        if self.is_svg_foreign_object() {
            return Some(FlowPhase::InlineContent);
        }
        if *style.groups.float() != Float::None {
            return Some(FlowPhase::Floats);
        }
        let inline =
            Display::from_acss(*style.groups.display()).outside() == DisplayOutside::Inline;
        let item = parent
            .display_style()
            .is_some_and(|display| display.inside().holds_items());
        let video = self.element_data().is_some_and(ElementData::is_video);
        (inline || item || video).then_some(FlowPhase::InlineContent)
    }

    /// acrender: hit-test the layer `child` of this stacking-context root at `(x, y)` (see
    /// `hit_inner`), inside the overflow clips between them ([`HoistedPaintChild::clips`]).
    fn hit_layer(
        &self,
        child: &HoistedPaintChild,
        x: f32,
        y: f32,
        scale: f64,
        walk: &mut HitWalk,
    ) -> Option<HitResult> {
        let tree = self.tree();
        let node = tree.get(child.node_id)?;
        if walk.alone && node.space_of_other().is_some() {
            return None;
        }
        if !child.clips_contain(tree, self.id, x, y) {
            return None;
        }
        let pos = child.position(tree, self.id);
        if child.scrollbars {
            // acrender: the scroll container's thumb, above the layers it contains: noted like
            // any thumb (`over_content`), the descent goes on to what is under it
            let location = node.final_layout().location;
            let (local_x, local_y) = (x - pos.x - location.x, y - pos.y - location.y);
            if let Some(over) = node.over_content_at(local_x, local_y) {
                walk.over_content = Some(over);
            }
            return None;
        }
        if let Some(root) = child.inline_root {
            return node.hit_span_layer(tree.get(root)?, x - pos.x, y - pos.y, walk);
        }
        crate::with_stack(|| node.hit_inner(x - pos.x, y - pos.y, scale, walk))
    }

    /// Find the inline root ancestor of this node (or self if this is an inline root).
    /// Returns None if no inline root ancestor exists.
    pub fn inline_root_ancestor(&self) -> Option<&Node> {
        let mut node = self;
        loop {
            if node.flags.is_inline_root() {
                return Some(node);
            }
            if node.is_in_parts() {
                return node.first_split_root();
            }
            // (no line holds it, whatever is around it)
            if node.is_split_inline() {
                return None;
            }
            // acrender: an anonymous block is gone once what is in it has no box
            node = self.tree().get(node.layout_parent.get()?)?;
        }
    }

    /// acrender: whether `cluster` of `text` is collapsible white space its line ends with, which
    /// Chrome takes out of the line (see [`is_taken_out`](crate::node::is_taken_out))
    fn is_taken_out(&self, text: &TextLayout, cluster: &Cluster<'_, TextBrush>) -> bool {
        crate::node::is_taken_out(cluster, text.layout.is_rtl(), |brush| {
            self.with(brush.id).preserves_white_space()
        })
    }

    /// acrender: the cluster at `(x, y)` that a relatively positioned span moves there, with the
    /// side of it the point is on and how far it is moved:
    /// of those there, the one drawn last. One pass over the clusters, each moved by its own shift
    /// (one lookup), so many spans moved by many different offsets cost no more than one
    fn moved_cluster_at<'a>(
        &self,
        text: &'a TextLayout,
        x: f32,
        y: f32,
    ) -> Option<(Cluster<'a, TextBrush>, ClusterSide, taffy::Point<f32>)> {
        if text.span_shifts.is_empty() {
            return None;
        }
        let scale = text.layout.scale();
        let rtl = text.layout.is_rtl();
        let mut found = None;
        for line in text.layout.lines() {
            let metrics = line.metrics();
            // acrender: collapsible white space the line ends with is out of the line (Chrome)
            let strip = crate::node::hanging_white_space(&line, rtl);
            let mut edge = metrics.offset + metrics.inline_min_coord;
            for run in line.runs() {
                for cluster in run.visual_clusters() {
                    #[cfg(test)]
                    crate::node::shift_work::step();
                    let start = edge;
                    let advance = cluster.advance();
                    edge += advance;
                    let shift = text.shift_of(cluster.style().brush.id);
                    if shift == taffy::Point::ZERO {
                        continue;
                    }
                    if crate::node::outside_hanging(start, edge, strip).is_none()
                        && !self.with(cluster.style().brush.id).preserves_white_space()
                    {
                        continue;
                    }
                    let (x, y) = ((x - shift.x) * scale, (y - shift.y) * scale);
                    let across = (start..=start + advance).contains(&x);
                    let down = (metrics.block_min_coord..metrics.block_max_coord).contains(&y);
                    if across && down {
                        let side = match x <= start + advance * 0.5 {
                            true => ClusterSide::Left,
                            false => ClusterSide::Right,
                        };
                        found = Some((cluster, side, shift));
                    }
                }
            }
        }
        found
    }

    /// Get the text byte offset at a given point, using coordinates already transformed
    /// to be relative to this inline root's content box.
    /// Returns Some(byte_offset) if the point hits text, None otherwise.
    pub fn text_offset_at_point(&self, x: f32, y: f32) -> Option<usize> {
        if !self.flags.is_inline_root() {
            return None;
        }

        let element_data = self.element_data()?;
        let inline_layout = element_data.inline_layout_data.as_ref()?;
        let layout = &inline_layout.layout;
        let scale = layout.scale();
        let taffy::Point { x, y } = (inline_layout.line_space()).from_box(taffy::Point { x, y });

        // Use Parley's cluster hit testing (from_point is more forgiving than from_point_exact)
        // acrender: text a relatively positioned span moves is found where it is drawn first
        let (cluster, side, under) = match self.moved_cluster_at(inline_layout, x, y) {
            Some((cluster, side, shift)) => (cluster, side, shift.y),
            None => {
                let (cluster, side) = inline_layout.cluster_near(x * scale, y * scale)?;
                (cluster, side, 0.0)
            }
        };
        if let Some(offset) = inline_layout.caret_across(&cluster, (y - under) * scale) {
            return Some(offset);
        }

        // acrender: collapsible white space a line ends with is out of the line (Chrome): a caret
        // over it, or past the line's end, goes before it
        let offset = if self.is_taken_out(inline_layout, &cluster) {
            cluster.text_range().start
        } else {
            super::caret_beside(&cluster, side)
        };

        Some(offset)
    }

    /// acrender: whether this is a positioned (relative or sticky) non-atomic inline element, or
    /// one with `opacity` below 1, a filter or backdrop filter, a clip path, a mask, a blend mode or `isolation` (a stacking context, painted
    /// as if it were positioned with `z-index: 0`, CSS Color 4 §3.2), which paints and is hit as a layer of its stacking context,
    /// with what is in it, rather than with its inline root's lines (CSS 2.1 Appendix E step 8;
    /// see [`TextLayout::span_layers`](crate::node::TextLayout::span_layers))
    pub fn is_layered_inline(&self) -> bool {
        (self.style()).is_some_and(|style| layers_inline(&style.groups))
            && self.is_non_atomic_inline()
            && !self.is_split_inline()
    }

    /// Whether this node is a non-atomic inline element: one that has no layout box of its
    /// own because it is flattened into the containing inline root's text layout as a style
    /// span.
    pub fn is_non_atomic_inline(&self) -> bool {
        let Some(element) = self.element_data() else {
            return false;
        };
        !self.flags.is_inline_root() && self.is_styled_inline(element)
    }

    /// acrender: whether this is the anonymous block around inline content, an inline element laid out
    /// as a block, or a block in an inline element
    pub(crate) fn is_block_in_line(&self) -> bool {
        if self.is_anonymous() {
            return !self.flags.is_anonymous_table_box();
        }
        if self.is_split_inline() {
            return true;
        }
        let mut around = self.parent.map(|parent| self.with(parent));
        while let Some(node) = around.filter(|node| {
            node.display_style()
                .is_some_and(|display| display.is_contents())
        }) {
            around = node.parent.map(|parent| self.with(parent));
        }
        around.is_some_and(Self::is_non_atomic_inline)
    }

    /// acrender: whether a `::view-transition-new()` shows this element
    pub fn is_shown_in_transition(&self) -> bool {
        self.flags.contains(NodeFlags::SHOWN_IN_TRANSITION)
    }

    /// acrender: whether the element is an inline one of its text by its style, also when it is
    /// laid out as a box because it holds blocks: such an element has no client size (cssom-view)
    pub fn is_inline_by_style(&self) -> bool {
        self.element_data()
            .is_some_and(|element| self.is_styled_inline(element))
    }

    /// acrender: whether this is an inline that blocks in it split, laid out as a block around
    /// them: `width`, `height`, `overflow`, transforms and margins above and below are not for it
    pub fn is_split_inline(&self) -> bool {
        self.flags.contains(NodeFlags::IS_SPLIT_INLINE)
    }

    /// acrender: whether this is an inline with nothing in it for a line to hold, but blocks: it
    /// has no box that a background, a border or padding could be seen in. Padding, a border or a
    /// margin beside it would make lines before and after them
    pub fn is_split_and_empty(&self) -> bool {
        self.flags.contains(NodeFlags::HOLDS_ONLY_BLOCKS)
            && self
                .style()
                .is_some_and(|s| !crate::node::InlineEdge::beside(s))
    }

    fn is_styled_inline(&self, element: &ElementData) -> bool {
        !crate::layout::replaced::is_inline_box_element(element)
            && self.display_style().is_some_and(Display::is_inline_flow)
            || self.is_line_break() && self.style().is_some()
    }

    /// The node whose box this node's `Layout.location` is relative to: the
    /// `oof_containing_block` for a hoisted out-of-flow box, otherwise the
    /// `layout_parent`.
    pub fn containing_block(&self) -> Option<NodeId> {
        self.oof_containing_block
            .get()
            .or_else(|| self.layout_parent.get())
    }

    /// Computes the Document-relative coordinates of the `Node`
    pub fn absolute_position(&self, x: f32, y: f32) -> crate::util::Point<f32> {
        let x = x + self.final_layout().location.x - self.scroll_offset().x as f32;
        let y = y + self.final_layout().location.y - self.scroll_offset().y as f32;

        // Recurse up the positioning hierarchy
        self.containing_block()
            .map(|i| self.with(i).absolute_position(x, y))
            .unwrap_or(crate::util::Point { x, y })
    }

    /// Whether this node can act as the [`offset_parent`](Self::offset_parent) of an element
    /// below it: a positioned element or `body`, and for a non-positioned element
    /// (`element_is_static`) also `td`, `th` or `table` (CSSOM View).
    ///
    /// acrender: `table` was missing, so the offsets of a table's cells, rows and row groups were
    /// measured from the page instead of their table (0x00-Community/libacde#65), and `td` / `th`
    /// also counted for a positioned element. A box that contains absolutely positioned
    /// descendants without being positioned (transformed, filtered, contained for layout or
    /// paint, `will-change` on such a property or `position`) is one too, as Blink's
    /// `LayoutObject::OffsetParent` stops at `CanContainAbsolutePositionObjects`: the same claim
    /// the layout gives the box (for a non-atomic inline, only a filter or `will-change` counts)
    pub(crate) fn is_offset_parent(&self, element_is_static: bool) -> bool {
        let Some(styles) = self.style() else {
            return false;
        };
        let claims = if self.is_non_atomic_inline() {
            acss_taffy::convert::inline_containing_block_claims(styles)
        } else {
            acss_taffy::convert::containing_block_claims(styles)
        };
        if claims.absolute {
            return true;
        }
        self.data.is_element_with_tag_name(&local_name!("body"))
            || (element_is_static
                && (self.data.is_element_with_tag_name(&local_name!("td"))
                    || self.data.is_element_with_tag_name(&local_name!("th"))
                    || self.data.is_element_with_tag_name(&local_name!("table"))))
    }

    /// acrender: whether what is in this element is skipped (`content-visibility: hidden`, or `auto`
    /// far off the screen): it is neither painted nor hit, and with `hidden` not focused, but laid out
    /// for the script that asks where it is. It is a box that size containment applies to (css-contain-2 §4.1)
    pub fn skips_contents(&self) -> bool {
        self.style()
            .is_some_and(|styles| match styles.groups.content_visibility() {
                ContentVisibility::Hidden => true,
                ContentVisibility::Auto => self.flags.contains(NodeFlags::IS_FAR_OFF),
                ContentVisibility::Visible => false,
            })
            && self.takes_size_containment()
    }

    /// acrender: whether this is a table cell that starts in a row or column taken out by
    /// `visibility: collapse`: it is not seen, nor is anything in it
    pub fn is_in_collapsed_track(&self) -> bool {
        self.flags.contains(NodeFlags::IS_IN_COLLAPSED_TRACK) && self.is_table_cell()
    }

    /// acrender: whether nothing in this element is painted or hit: it is skipped
    /// ([`Self::skips_contents`]) or in a collapsed row or column of a table
    pub fn hides_contents(&self) -> bool {
        self.skips_contents() || self.is_in_collapsed_track()
    }

    /// acrender: whether this node is inert: by `interactivity: inert`, or because a modal dialog
    /// is open that it is not in
    pub fn is_inert(&self) -> bool {
        let inert = |style: &acss::ComputedStyle| {
            *style.groups.interactivity() == keywords::Interactivity::Inert
        };
        self.style().is_some_and(|style| inert(style)) || self.is_blocked()
    }

    /// acrender: whether the modal dialog on top is open and this node not in it. It is asked node
    /// by node rather than kept as a style: opening a dialog would restyle the whole page
    pub(crate) fn is_blocked(&self) -> bool {
        let modal = self.tree().modal.and_then(|id| self.tree().get(id));
        let Some(modal) = modal.filter(|node| node.flags.is_in_document()) else {
            return false;
        };
        let parent = |node: &Node| node.parent.and_then(|id| self.tree().get(id));
        !std::iter::successors(Some(self), |node| parent(node)).any(|node| node.id == modal.id)
    }

    /// acrender: whether the user can select the text of this node: it is not inert, and it is
    /// editable or the closest `user-select` that is not `auto` is not `none`
    pub fn is_selectable(&self) -> bool {
        let parent = |node: &Node| node.parent.and_then(|id| self.tree().get(id));
        let around = || std::iter::successors(Some(self), |node| parent(node));
        let editable = around().find_map(|node| {
            let value = node.element_data()?.attr(local_name!("contenteditable"))?;
            Some(!value.eq_ignore_ascii_case("false"))
        });
        let chosen = around()
            .filter_map(|node| Some(*node.style()?.groups.user_select()))
            .find(|value| *value != keywords::UserSelect::Auto);
        !self.is_inert() && (editable == Some(true) || chosen != Some(keywords::UserSelect::None))
    }

    /// acrender: whether this node's own box and text take no hits
    pub(super) fn lets_hits_through(&self) -> bool {
        self.style().is_some_and(|style| {
            pointer_events(style) == keywords::PointerEvents::None
                || *style.groups.visibility() != keywords::Visibility::Visible
        }) || self.is_in_collapsed_track()
            || self.is_blocked()
    }

    /// acrender: whether what this node is in is skipped
    pub fn is_skipped(&self) -> bool {
        let parent = |node: &Node| node.parent.map(|id| self.with(id));
        std::iter::successors(parent(self), |node| parent(node)).any(Node::skips_contents)
    }

    /// acrender: whether what this node is in is skipped for good (`content-visibility: hidden`)
    pub fn is_in_hidden_contents(&self) -> bool {
        let parent = |node: &Node| node.parent.map(|id| self.with(id));
        std::iter::successors(parent(self), |node| parent(node))
            .any(|node| node.skips_contents() && !node.flags.contains(NodeFlags::IS_FAR_OFF))
    }

    /// acrender: the size containment of this element's box (css-contain-2 §3.1), from `contain`,
    /// `content-visibility` or a size `container-type`: `Some(true)` in its inline axis only (`inline-size`),
    /// `Some(false)` in both, none where it has no effect (no principal box, a table, an internal
    /// table box or a non-atomic inline)
    pub(crate) fn size_containment(&self) -> Option<bool> {
        let styles = self.style()?;
        let contain = match styles.containment() {
            flags if flags.size || self.skips_contents() => Some(false),
            flags if flags.inline_size => Some(true),
            _ => None,
        };
        let inline_only = match (contain, styles.groups.container_type().size) {
            (Some(false), _) | (_, Some(false)) => false,
            (contain, container) => contain.or(container)?,
        };
        self.takes_size_containment().then_some(inline_only)
    }

    /// acrender: whether size containment has an effect on this node
    pub(crate) fn takes_size_containment(&self) -> bool {
        let Some(display) = self.display_style() else {
            return false;
        };
        self.element_data().is_some()
            && !self.is_non_atomic_inline()
            && !matches!(
                display.inside(),
                crate::layout::display::DisplayInside::None
                    | crate::layout::display::DisplayInside::Contents
                    | crate::layout::display::DisplayInside::Table
            )
            && display.outside() != crate::layout::display::DisplayOutside::InternalTable
    }

    /// acrender: whether this element is not positioned (`position: static`), which decides the
    /// elements that may be its [`offset_parent`](Self::offset_parent)
    pub(crate) fn is_static_position(&self) -> bool {
        self.style()
            .is_none_or(|styles| *styles.groups.position() == Position::Static)
    }

    /// Whether this node is a non-positioned `body` element. When such an element is the
    /// `offsetParent`, `offsetLeft`/`offsetTop` are measured from the initial containing
    /// block origin rather than from the `body`'s padding edge.
    pub(crate) fn is_static_body(&self) -> bool {
        self.data.is_element_with_tag_name(&local_name!("body"))
            && self
                .style()
                .is_some_and(|styles| *styles.groups.position() == Position::Static)
    }

    /// The nearest layout ancestor that [is an offset parent](Self::is_offset_parent), as in
    /// CSSOM View's `offsetParent`.
    ///
    /// acrender: as Blink's `LayoutObject::OffsetParent`, a box whose effective zoom differs from
    /// this element's is one (WebKit's extension: Chrome 159 stops at a plain `div` around a
    /// `zoom: 2` box)
    pub fn offset_parent(&self) -> Option<&Node> {
        self.offset_parent_above(self.is_static_position(), self.effective_zoom())
    }

    /// acrender: the zoom this element's lengths are multiplied by, its own and its ancestors'
    pub(crate) fn effective_zoom(&self) -> f32 {
        self.style().map_or(1.0, |styles| styles.effective_zoom())
    }

    /// acrender: the box above this one on the way to its offset parent: its containing block,
    /// except that a cell's row and a row's row group come before the table that places them (a
    /// positioned row is the offset parent of its cells, as in Chrome), and so does the row or row
    /// group around an out-of-flow box whose geometry the table owns (it is laid out against a
    /// positioned part, `LayoutPassState::lay_out_boxes_in_positioned_parts`)
    pub(crate) fn offset_chain_parent(&self) -> Option<NodeId> {
        // acrender: an in-flow box inside a non-atomic inline goes up through it, which may be
        // the offset parent (positioned or filtered), as Blink walks the inline's layout object
        if self.oof_containing_block.get().is_none()
            && let Some(inline) = self
                .parent
                .filter(|&parent| self.with(parent).is_non_atomic_inline())
        {
            return Some(inline);
        }
        let block = self.containing_block()?;
        if let Some(span) = self.positioned_span_holding(block) {
            return Some(span);
        }
        if self.oof_containing_block.get() == Some(block) && self.with(block).flags.is_table_root()
        {
            let mut current = self.parent;
            while let Some(id) = current.filter(|&id| id != block) {
                let ancestor = self.with(id);
                if ancestor.layout_parent.get() == Some(block) && !ancestor.is_table_cell() {
                    return Some(id);
                }
                current = ancestor.parent;
            }
        }
        if self.oof_containing_block.get().is_none()
            && self.with(block).flags.is_table_root()
            && let Some(part) = self
                .parent
                .filter(|&part| part != block && self.with(part).layout_parent.get() == Some(block))
        {
            return Some(part);
        }
        Some(block)
    }

    /// acrender: the inline span below the inline root `block` that this out-of-flow box is laid
    /// out in (`LayoutPassState::lay_out_boxes_in_positioned_spans`): the nearest one that claims
    /// boxes of its position, as the layout picks it. Chrome 159 gives a box in a relatively
    /// positioned span that span as its offset parent, its offsets from the span's first fragment
    fn positioned_span_holding(&self, block: NodeId) -> Option<NodeId> {
        if self.oof_containing_block.get() != Some(block)
            || self
                .with(block)
                .element_data()?
                .inline_layout_data
                .is_none()
        {
            return None;
        }
        let position = match *self.style()?.groups.position() {
            Position::Fixed => taffy::Position::Fixed,
            _ => taffy::Position::Absolute,
        };
        let mut current = self.parent;
        while let Some(id) = current.filter(|&id| id != block) {
            let ancestor = self.with(id);
            if let Some(styles) = ancestor.style() {
                let claims = match ancestor.is_non_atomic_inline() {
                    true => acss_taffy::convert::inline_containing_block_claims(styles),
                    false => acss_taffy::convert::containing_block_claims(styles),
                };
                if claims.for_position(position) {
                    return ancestor.is_non_atomic_inline().then_some(id);
                }
            }
            current = ancestor.parent;
        }
        None
    }

    /// acrender: the nearest layout ancestor that is an offset parent of an element that is
    /// positioned or not (`element_is_static`) at `element_zoom`: of an inline element, above its
    /// inline root. A box at another zoom is one, as in Blink
    pub(crate) fn offset_parent_above(
        &self,
        element_is_static: bool,
        element_zoom: f32,
    ) -> Option<&Node> {
        let mut node = self;
        loop {
            let above = node.offset_chain_parent();
            if node.oof_containing_block.get().is_some() {
                let fixed = node
                    .style()
                    .is_some_and(|styles| *styles.groups.position() == Position::Fixed);
                if let Some(stop) = node.offset_parent_before(above, element_zoom, fixed) {
                    return Some(stop);
                }
                // acrender: a fixed box placed against the viewport has none, as in Chrome
                if fixed && above.is_none_or(|block| self.with(block).is_page_box()) {
                    return None;
                }
            }
            node = self.with(above?);
            if node.is_offset_parent(element_is_static)
                || (node.is_element() && node.effective_zoom() != element_zoom)
            {
                return Some(node);
            }
        }
    }

    /// acrender: an out-of-flow box goes up to `above`, its containing block, past the elements
    /// between, which Blink's walk up the layout tree visits: an element at another zoom than
    /// `element_zoom` among them is the offset parent, and so is `body` unless the box is `fixed`
    /// (Chrome 159 gives a fixed box inside a positioned `div` none). None of them contains the box,
    /// or it would be the containing block, and `table` and cells stop only static elements. Where
    /// the containing block is the page, the walk goes on to `body`
    fn offset_parent_before(
        &self,
        above: Option<NodeId>,
        element_zoom: f32,
        fixed: bool,
    ) -> Option<&Node> {
        let mut current = self.parent;
        while let Some(id) = current.filter(|&id| Some(id) != above) {
            let ancestor = self.with(id);
            if ancestor.is_element()
                && ancestor
                    .display_style()
                    .is_some_and(|display| !display.is_contents())
                && ((!fixed && ancestor.data.is_element_with_tag_name(&local_name!("body")))
                    || ancestor.effective_zoom() != element_zoom)
            {
                return Some(ancestor);
            }
            current = ancestor.parent;
        }
        None
    }

    /// acrender: whether this is the box of the page: the root element, whose containing block is
    /// the document, or the document
    fn is_page_box(&self) -> bool {
        !self.is_element()
            || self
                .containing_block()
                .is_none_or(|block| !self.with(block).is_element())
    }

    /// The per-line-box fragment boxes of a non-atomic inline element, in CSS pixels relative
    /// to the border box of its inline root.
    ///
    /// Returns `None` for nodes that have their own layout box.
    pub fn inline_fragment_boxes(&self) -> Option<impl Iterator<Item = taffy::Rect<f32>> + '_> {
        if !self.is_non_atomic_inline() {
            return None;
        }

        let (split, whole) = match self.is_in_parts() {
            true => (Some(self.split_fragment_boxes()), None),
            false => {
                let root = self.inline_root_ancestor()?;
                (None, Some(self.inline_fragment_boxes_of(root)?))
            }
        };
        let (split, whole) = (split.into_iter(), whole.into_iter());
        Some(split.flatten().chain(whole.flatten()))
    }

    /// acrender: those in the lines of `inline_root`, from its border box
    pub(crate) fn inline_fragment_boxes_of<'a>(
        &'a self,
        inline_root: &'a Node,
    ) -> Option<impl Iterator<Item = taffy::Rect<f32>> + 'a> {
        let inline_layout = inline_root.element_data()?.inline_layout_data.as_ref()?;
        let space = inline_layout.line_space();
        let (corner, basis) = match space.is_turned() {
            true => (
                inline_layout.content_corner(),
                inline_layout.content_size.width,
            ),
            false => {
                let layout = inline_root.unrounded_layout();
                let edges = layout.padding + layout.border;
                let corner = taffy::Point {
                    x: edges.left,
                    y: edges.top,
                };
                (corner, layout.size.width - edges.left - edges.right)
            }
        };
        let place = (&**inline_layout, basis);
        let boxes = match self.is_box_in(inline_root, inline_layout) {
            true => self.fragments_in(inline_root, place, &[]),
            false => self.fragments_of_contents_in(inline_root, place),
        };
        let place = move |rect| crate::layout::inline::moved_by(space.rect_to_box(rect), corner);
        Some(boxes.into_iter().map(move |(_, rect)| place(rect)))
    }

    /// acrender: the fragments of an inline element in the lines' space, each with its line, without what
    /// is in `others`, elements in it; one with no width when it adds nothing to the lines
    fn fragments_in(
        &self,
        inline_root: &Node,
        (text, basis): (&crate::node::TextLayout, f32),
        others: &[NodeId],
    ) -> Vec<(usize, taffy::Rect<f32>)> {
        let lines = 0..text.layout.len();
        let mut boxes: Vec<_> = self
            .fragments_on(inline_root, text, basis, (lines, others))
            .collect();
        if boxes.is_empty() {
            boxes.extend(self.empty_fragment_box(inline_root, text));
        }
        boxes
    }

    /// acrender: the fragments of an inline element that has no box ([`Self::is_box_in`]): what holds the
    /// text and the boxes in it, on each line
    fn fragments_of_contents_in(
        &self,
        inline_root: &Node,
        place: (&crate::node::TextLayout, f32),
    ) -> Vec<(usize, taffy::Rect<f32>)> {
        let (mut inside, mut line_breaks) = (Vec::new(), Vec::new());
        let mut pending = self.tree().inline_content(inline_root.id, self);
        while let Some(id) = pending.pop() {
            let node = self.with(id);
            if node.is_line_break() {
                line_breaks.push(id);
            } else if node.is_non_atomic_inline() {
                match node.is_box_in(inline_root, place.0) {
                    true => inside.push(id),
                    false => pending.extend(self.tree().inline_content(inline_root.id, node)),
                }
            }
        }
        let mut boxes = match inside.is_empty() && line_breaks.is_empty() {
            true => return self.fragments_in(inline_root, place, &[]),
            false => {
                let (text, basis) = place;
                let lines = 0..text.layout.len();
                self.fragments_on(inline_root, text, basis, (lines, &inside))
                    .collect::<Vec<_>>()
            }
        };
        for id in inside.into_iter().rev() {
            for (line, rect) in self.with(id).fragments_in(inline_root, place, &[]) {
                match boxes.iter_mut().find(|(of, _)| *of == line) {
                    Some((_, whole)) => *whole = whole.union(rect),
                    None => boxes.push((line, rect)),
                }
            }
        }
        for id in line_breaks.into_iter().rev() {
            let fragments = self.with(id).fragments_in(inline_root, place, &[]);
            let alone = |(line, _): &(usize, _)| boxes.iter().all(|(of, _)| of != line);
            let fragments: Vec<_> = fragments.into_iter().filter(alone).collect();
            boxes.extend(fragments);
        }
        boxes.sort_by_key(|(line, _)| *line);
        boxes
    }

    /// acrender: whether an inline element has a box in the lines of `inline_root`, as in Chrome: it has
    /// a background, edges or an outline, moves or is a layer, or an element in it has a margin, is not
    /// on its baseline or in a font that is higher or lower. One without is where its contents are,
    /// with their edges
    fn is_box_in(&self, inline_root: &Node, text: &crate::node::TextLayout) -> bool {
        let Some(style) = self.style() else {
            return true;
        };
        let g = &style.groups;
        let zero = |lp: &acss::values::calc::ComputedLp| match lp {
            acss::values::calc::ComputedLp::Px(v) | acss::values::calc::ComputedLp::Percent(v) => {
                *v == 0.0
            }
            _ => false,
        };
        let has_margin = |g: &acss::properties::Groups| {
            let margins = [
                g.margin_top(),
                g.margin_bottom(),
                g.margin_left(),
                g.margin_right(),
            ];
            margins.iter().any(|margin| {
                matches!(margin, acss::values::length::ComputedMargin::Lp(lp) if !zero(lp))
            })
        };
        if crate::node::InlineEdge::needed(style)
            || !zero(g.padding_top())
            || !zero(g.padding_bottom())
            || has_margin(g)
            || g.background_color().resolve(g.color()).alpha > 0.0
            || (g.background_image().0.iter())
                .any(|image| !matches!(image, acss::values::image::ImageOf::None))
            || !g.box_shadow().0.is_empty()
            || !matches!(
                g.outline_style(),
                acss::properties::keywords::OutlineStyle::None
            )
            || layers_inline(g)
            || acss_taffy::convert::inline_containing_block_claims(style)
                .for_position(taffy::Position::Absolute)
        {
            return true;
        }
        let own = std::cell::OnceCell::new();
        let differs = |id: NodeId| {
            let node = self.with(id);
            node.is_non_atomic_inline()
                && !node.is_line_break()
                && (node.style()).is_some_and(|inner| {
                    super::shifts_off_baseline(node)
                        || has_margin(&inner.groups)
                        || !same_first_font(style, inner)
                            && *own.get_or_init(|| self.inline_content_metrics(text, inline_root))
                                != node.inline_content_metrics(text, inline_root)
                })
        };
        (self.tree().inline_content(inline_root.id, self))
            .into_iter()
            .any(differs)
    }

    /// acrender: what holds all of [`Self::inline_fragment_boxes`], which effects on the element
    /// are of; none when it has a layout box
    pub fn inline_bounds(&self) -> Option<kurbo::Rect> {
        self.inline_fragment_boxes()?
            .map(|r| kurbo::Rect::new(r.left.into(), r.top.into(), r.right.into(), r.bottom.into()))
            .reduce(|a, b| a.union(b))
    }

    /// acrender: the box of an inline element that adds nothing to its lines (`<span></span>`), and
    /// its line, as
    /// Chrome gives it one: no width, where it is in the text, as tall as its content area; no
    /// height either where there is no line for it (a block with no text, after the last `<br>`)
    fn empty_fragment_box(
        &self,
        inline_root: &Node,
        text: &crate::node::TextLayout,
    ) -> Option<(usize, taffy::Rect<f32>)> {
        let start = text.empty_spans.get(&self.id)?;
        let layout = &text.layout;
        let shift = text.shift_of(self.id);
        let spaced = start.space && text.text[start.text..].starts_with(' ');
        let at = start.text + usize::from(spaced);
        let before = text.text[..at].chars().next_back();
        let on_no_line = at == text.text.len() && before.is_none_or(|c| c == '\n');
        let place = |x: f32, line: usize, (top, bottom): (f32, f32)| {
            let scale = layout.scale();
            let down = shift.y + text.line_part(line) / scale;
            taffy::Rect {
                left: shift.x + x / scale,
                right: shift.x + x / scale,
                top: down + top / scale,
                bottom: down + bottom / scale,
            }
        };
        let before_all = inline_root.start_of_empty_line(layout.is_rtl()) * layout.scale();
        // (the marker outside a list item makes a line of its own)
        let beside_marker = on_no_line && before.is_none() && inline_root.has_outside_marker();
        if on_no_line && !beside_marker {
            let above = layout
                .lines()
                .enumerate()
                .take_while(|(_, line)| before.is_some() && line.text_range().start < at)
                .last();
            let above_at = above.as_ref().map_or(0, |(index, _)| *index);
            let (x, y) = above.map_or((0.0, 0.0), |(_, line)| {
                let metrics = line.metrics();
                (metrics.inline_min_coord, metrics.block_max_coord)
            });
            return Some((layout.len(), place(x + before_all, above_at, (y, y))));
        }
        let (index, line) = layout
            .lines()
            .enumerate()
            .take_while(|(_, line)| line.text_range().start <= at)
            .last()?;
        let metrics = line.metrics();
        // (a line written from right to left ends at its left side, whatever its last text is)
        let x = match layout.is_rtl() && at == line.text_range().end {
            _ if beside_marker => before_all,
            true => metrics.inline_min_coord + metrics.offset,
            false => {
                let affinity = parley::Affinity::Downstream;
                let cursor = parley::Cursor::from_byte_index(layout, at, affinity);
                cursor.geometry(layout, 0.0).x0 as f32
            }
        };
        let content = self.inline_content_metrics(text, inline_root);
        let basis = text.content_size.width;
        let edges = self
            .inline_padding_border(basis)
            .map(|edge| edge * layout.scale());
        let (top, bottom) = match content.map(|content| self.trimmed_content_area(content)) {
            Some((ascent, descent)) => (
                metrics.baseline - ascent - edges.top,
                metrics.baseline + descent + edges.bottom,
            ),
            None => (metrics.block_min_coord, metrics.block_max_coord),
        };
        Some((index, place(x, index, (top, bottom))))
    }

    /// acrender: [`inline_fragment_boxes`](Self::inline_fragment_boxes) from the lines of `text`,
    /// the text layout of `inline_root` (moved by the relative offsets of the element and the spans
    /// it is in), in the lines' space
    pub(crate) fn inline_fragment_boxes_in<'a>(
        &'a self,
        inline_root: &'a Node,
        text: &'a crate::node::TextLayout,
    ) -> impl Iterator<Item = taffy::Rect<f32>> + 'a {
        let lines = 0..text.layout.len();
        self.inline_fragment_boxes_on(inline_root, text, text.content_size.width, lines)
    }

    /// acrender: [`inline_fragment_boxes_in`](Self::inline_fragment_boxes_in) on `lines` only; `basis`
    /// (the width of the root's content) resolves percentage padding
    pub(crate) fn inline_fragment_boxes_on<'a>(
        &'a self,
        inline_root: &'a Node,
        text: &'a crate::node::TextLayout,
        basis: f32,
        lines: std::ops::Range<usize>,
    ) -> impl Iterator<Item = taffy::Rect<f32>> + 'a {
        self.fragments_on(inline_root, text, basis, (lines, &[]))
            .map(|(_, rect)| rect)
    }

    /// acrender: [`inline_fragment_boxes_on`](Self::inline_fragment_boxes_on), each with its line, of
    /// what is not in `others`, elements in this one
    fn fragments_on<'a>(
        &'a self,
        inline_root: &'a Node,
        text: &'a crate::node::TextLayout,
        basis: f32,
        (lines, others): (std::ops::Range<usize>, &[NodeId]),
    ) -> impl Iterator<Item = (usize, taffy::Rect<f32>)> + use<'a> {
        use parley::PositionedLayoutItem;

        let layout = &text.layout;
        let scale = layout.scale();
        // acrender: where relative positioning moves this element and the spans it is in
        let shift = text.shift_of(self.id);

        // acrender: what is in this element (and the element), each with whether it sits on the
        // element's baseline, found once rather than by a walk up from each item of the lines,
        // which went quadratic in the depth of nested spans
        let mut inside = self.inline_content_on_baseline(inline_root.id);
        for &other in others {
            for id in (self.with(other).inline_content_on_baseline(inline_root.id)).into_keys() {
                inside.remove(&id);
            }
        }
        // acrender: with nothing on a line telling where its baseline is (only a `<sup>` there), an
        // element on its inline root's baseline has its baseline on the line's
        let on_root_baseline = super::BaselineChains::new(inline_root)
            .place(self.id)
            .on_root_baseline();

        let (origin_x, origin_y) = (shift.x, shift.y);

        // acrender: a line's fragment is as tall as the element's own content area (its first
        // available font's ascent and descent around its baseline) and its vertical padding and
        // border, as in Chrome: not the line box, and not what it holds (libacde#92)
        let content = self.inline_content_metrics(text, inline_root);
        let content = content.map(|content| self.trimmed_content_area(content));
        let edges = self.inline_padding_border(basis).map(|edge| edge * scale);
        let (above, below) = (edges.top, edges.bottom);
        let rtl = layout.is_rtl();

        let repeat = std::iter::repeat::<usize>;
        // A rect per line box (the target's fragments on that line), and one more for preserved
        // white space it has hanging at the line's end
        lines
            .filter_map(|index| Some((index, layout.get(index)?)))
            .flat_map(move |(index, line)| {
                // acrender: the white space hanging at the line's end: collapsible white space there
                // is in no fragment (an element with nothing else there gets an empty one where it
                // starts), preserved white space is a fragment of its own
                let preserves =
                    |brush: &crate::node::TextBrush| self.with(brush.id).preserves_white_space();
                let before_edges = crate::node::white_space_before_edges(&line, rtl, preserves);
                let strip = before_edges.or_else(|| crate::node::hanging_white_space(&line, rtl));
                let before_ends = |x: f32, (s0, s1): (f32, f32)| match rtl {
                    true => x >= s1,
                    false => x <= s0,
                };

                let mut span: Option<(f32, f32)> = None;
                let mut widen = |x0: f32, x1: f32| {
                    span = Some(span.map_or((x0, x1), |(l, r)| (l.min(x0), r.max(x1))));
                };
                let mut hung: Option<(f32, f32)> = None;
                let mut taken_out = false;
                // the element's baseline on this line, from the best witness of it (lowest rank): its
                // own run, its edge, a run of what it holds on its baseline, an atomic child on its
                // baseline, the line's baseline when it is on the inline root's
                let mut baseline: Option<(u8, f32)> = None;
                let mut witness = |rank: u8, at: f32| {
                    if baseline.is_none_or(|(best, _)| rank < best) {
                        baseline = Some((rank, at));
                    }
                };

                for item in line.items() {
                    match item {
                        PositionedLayoutItem::GlyphRun(glyph_run) => {
                            let id = glyph_run.style().brush.id;
                            if !inside.contains_key(&id) {
                                continue;
                            }
                            let x0 = glyph_run.offset();
                            let x1 = x0 + glyph_run.advance();
                            if let Some((a, b)) = crate::node::outside_hanging(x0, x1, strip) {
                                widen(a, b);
                            } else if x0 >= x1 && strip.is_none_or(|ends| before_ends(x0, ends)) {
                                // (a zero width space, what a caret is put beside; text of no size)
                                widen(x0, x1);
                            }
                            if let Some((s0, s1)) = strip.filter(|(s0, s1)| x1 > *s0 && x0 < *s1) {
                                let (h0, h1) = (x0.max(s0), x1.min(s1));
                                if self.with(id).preserves_white_space() {
                                    hung = Some(
                                        hung.map_or((h0, h1), |(l, r)| (l.min(h0), r.max(h1))),
                                    );
                                } else {
                                    taken_out = true;
                                }
                            }
                            if id == self.id {
                                witness(0, glyph_run.baseline());
                            } else if inside.get(&id) == Some(&true) {
                                witness(2, glyph_run.baseline());
                            }
                        }
                        PositionedLayoutItem::InlineBox(inline_box) => {
                            // acrender: a span's edges count for the span (its padding / border)
                            let edge = crate::node::InlineEdge::of(inline_box.id);
                            let hyphen = crate::node::InlineEdge::hyphen_of(inline_box.id);
                            if hyphen.is_some() && inline_box.width <= 0.0 {
                                continue;
                            }
                            let id = edge.map_or(NodeId::from_u64(inline_box.id), |e| e.node);
                            if !inside.contains_key(&id) {
                                continue;
                            }
                            let x0 = match before_edges {
                                Some((s0, s1)) if rtl && inline_box.x < s1 => {
                                    inline_box.x + (s1 - s0)
                                }
                                Some((s0, s1)) if !rtl && inline_box.x > s0 => {
                                    inline_box.x - (s1 - s0)
                                }
                                _ => inline_box.x,
                            };
                            let x1 = x0 + inline_box.width;
                            // acrender: the element's own edges hold its margins too, on the outside,
                            // and no fragment covers those
                            match edge.filter(|_| id == self.id && hyphen.is_none()) {
                                Some(edge) => match text.is_right_side(edge) {
                                    true => widen(x0, x0 + edges.right),
                                    false => widen(x1 - edges.left, x1),
                                },
                                None => widen(x0, x1),
                            }
                            // an edge has no height and sits on the element's baseline; an atomic
                            // child on its baseline puts its own baseline (or its bottom) there
                            if edge.is_some() && id == self.id {
                                witness(1, inline_box.y);
                            } else if edge.is_none()
                                && self.with(id).parent == Some(self.id)
                                && inside.get(&id) == Some(&true)
                            {
                                let rise = inline_box.baseline.unwrap_or(inline_box.height);
                                witness(3, inline_box.y + rise);
                            }
                        }
                    }
                }

                // acrender: and what is repeated on the line of the edges of this element and those in it
                let repeated = text.clones.on_line(index);
                for side in repeated.filter(|side| inside.contains_key(&side.node)) {
                    match (side.node == self.id, side.right) {
                        (true, true) => widen(side.x0, side.x0 + edges.right),
                        (true, false) => widen(side.x1 - edges.left, side.x1),
                        (false, _) => widen(side.x0, side.x1),
                    }
                }

                if on_root_baseline {
                    witness(4, line.metrics().baseline);
                }
                if span.is_none() && taken_out {
                    let (s0, s1) = strip.unwrap_or_default();
                    let at = if rtl { s1 } else { s0 };
                    span = Some((at, at));
                }
                if span.is_none() && hung.is_none() {
                    return [None, None].into_iter().flatten().zip(repeat(index));
                }
                let (y0, y1) = match (baseline, content) {
                    (Some((_, at)), Some((ascent, descent))) => {
                        (at - ascent - above, at + descent + below)
                    }
                    _ => (
                        line.metrics().block_min_coord,
                        line.metrics().block_max_coord,
                    ),
                };
                let part = text.line_part(index);
                let (y0, y1) = (y0 + part, y1 + part);
                let rect = |(x0, x1): (f32, f32)| taffy::Rect {
                    left: origin_x + x0 / scale,
                    top: origin_y + y0 / scale,
                    right: origin_x + x1 / scale,
                    bottom: origin_y + y1 / scale,
                };
                // in the order they are on the line, from the left
                let (mut first, mut second) = (span.map(rect), hung.map(rect));
                if first.is_none_or(|f| second.is_some_and(|s| s.left < f.left)) {
                    std::mem::swap(&mut first, &mut second);
                }
                [first, second].into_iter().flatten().zip(repeat(index))
            })
            .map(|(rect, index)| (index, rect))
    }

    /// acrender: the ascent and descent (layout units) of this inline element's content area: its
    /// first available font's, as Parley gives a span of its own; from a descendant's or the inline
    /// root's span when the element has no text of its own and that span has the same font
    pub fn inline_content_metrics(
        &self,
        text: &crate::node::TextLayout,
        inline_root: &Node,
    ) -> Option<(f32, f32)> {
        use parley::PositionedLayoutItem;
        if let Some(&font) = text.fonts_without_text.get(&self.id) {
            return Some(font);
        }
        let layout = &text.layout;
        let style = self.style()?;
        let of = |m: parley::SpanMetrics| (m.ascent, m.descent);
        let font_of = |run: &parley::GlyphRun<'_, _>| text.font_height(run);
        let mut alike = None;
        for line in layout.lines() {
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(glyph_run) = item else {
                    continue;
                };
                let id = glyph_run.style().brush.id;
                if id == self.id {
                    return Some(font_of(&glyph_run));
                }
                if alike.is_none()
                    && self.holds(id)
                    && self
                        .with(id)
                        .style()
                        .is_some_and(|s| same_first_font(style, s))
                {
                    alike = Some(font_of(&glyph_run));
                }
            }
        }
        alike.or_else(|| {
            let root = inline_root.style()?;
            same_first_font(style, root).then(|| layout.root_span_metrics().map(of))?
        })
    }

    /// acrender: [`Self::inline_content_metrics`] of the element that `edges`, a piece of `text`, are
    /// of, from what is next to them
    pub(crate) fn inline_content_metrics_near(
        &self,
        text: &crate::node::TextLayout,
        edges: &super::LinePiece,
    ) -> (f32, f32) {
        if let Some(&font) = text.fonts_without_text.get(&self.id) {
            return font;
        }
        let mut lines = (edges.lines.0..=edges.lines.1).filter_map(|line| text.layout.get(line));
        let own = lines.find_map(|line| {
            line.items().find_map(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) if run.style().brush.id == self.id => {
                    Some(text.font_height(&run))
                }
                _ => None,
            })
        });
        own.or_else(|| {
            let root = text.layout.root_span_metrics()?;
            Some((root.ascent, root.descent))
        })
        .unwrap_or_default()
    }

    /// acrender: the content area `(ascent, descent)` (layout units) of this inline element with what
    /// `text-box-trim` cuts off taken from it, or added where that is beyond it
    pub fn trimmed_content_area(&self, (ascent, descent): (f32, f32)) -> (f32, f32) {
        let (over, under) = self.tree().text_box_trims.of_inline(self.id);
        (over.unwrap_or(ascent), under.unwrap_or(descent))
    }

    /// acrender: the padding + border of each side of this inline element (CSS px); percentages of
    /// `basis`, its containing block's width. The sides are those of the lines it is in
    /// ([`line_sides`](crate::node::line_sides))
    pub(crate) fn inline_padding_border(&self, basis: f32) -> taffy::Rect<f32> {
        let [_, border, padding] = self.inline_edges(basis);
        border + padding
    }

    /// acrender: how far its border box is over its text (CSS px) where this inline element has a box of
    /// its own in the lines, as Blink makes one for: a margin, border, padding, background or
    /// `vertical-align`; percentages of `basis`
    pub fn over_text(&self, basis: f32) -> Option<f32> {
        let style = self.style()?;
        let edges = self.inline_edges(basis);
        let is_box = edges.iter().any(|sides| *sides != taffy::Rect::ZERO)
            || style.groups.background_color().resolve(style.color()).alpha != 0.0
            || (style.groups.background_image().0.iter())
                .any(|image| !matches!(image, acss::values::image::ImageOf::None))
            || crate::node::shifts_off_baseline(self);
        let [_, border, padding] = edges;
        is_box.then_some(border.top + padding.top)
    }

    /// acrender: the margin, border and padding of this inline element, as
    /// [`inline_padding_border`](Self::inline_padding_border)
    pub(crate) fn inline_edges(&self, basis: f32) -> [taffy::Rect<f32>; 3] {
        use acss::properties::keywords::BorderStyle;
        use acss::values::calc::ComputedLp;
        use acss::values::length::ComputedMargin;
        let Some(style) = self.style() else {
            return [taffy::Rect::ZERO; 3];
        };
        let g = &style.groups;
        let zoom = style.effective_zoom();
        let length = |lp: &ComputedLp| match lp {
            ComputedLp::Px(px) => px * zoom,
            ComputedLp::Percent(percent) => basis * percent / 100.0,
            _ if zoom == 1.0 => lp.resolve(basis),
            _ => lp.zoomed(zoom).resolve(basis),
        };
        let border = |width: f32, line: &BorderStyle| match line {
            BorderStyle::None | BorderStyle::Hidden => 0.0,
            _ => width * zoom,
        };
        let margin = |margin: &ComputedMargin| match margin {
            ComputedMargin::Lp(lp) => length(lp),
            ComputedMargin::Auto => 0.0,
        };
        let margin = taffy::Rect {
            left: margin(g.margin_left()),
            right: margin(g.margin_right()),
            top: margin(g.margin_top()),
            bottom: margin(g.margin_bottom()),
        };
        let border = taffy::Rect {
            left: border(g.border_left_width().0, g.border_left_style()),
            right: border(g.border_right_width().0, g.border_right_style()),
            top: border(g.border_top_width().0, g.border_top_style()),
            bottom: border(g.border_bottom_width().0, g.border_bottom_style()),
        };
        let padding = taffy::Rect {
            left: length(g.padding_left()),
            right: length(g.padding_right()),
            top: length(g.padding_top()),
            bottom: length(g.padding_bottom()),
        };
        let frame = acss_taffy::Frame(style.axes);
        [margin, border, padding].map(|sides| crate::node::line_sides(frame, sides))
    }

    /// acrender: whether `id` is inside this element
    fn holds(&self, mut id: NodeId) -> bool {
        while let Some(parent) = self.with(id).parent {
            if parent == self.id {
                return true;
            }
            id = parent;
        }
        false
    }

    /// acrender: this inline element and the nodes in its part of the lines of the inline root `root` (through
    /// inline elements and `display: contents`, not into atomic boxes, whose content has lines of
    /// its own), each with whether it and the elements between it and this one sit on the
    /// baseline (`vertical-align: baseline`). One walk down, with a stack of its own
    fn inline_content_on_baseline(&self, root: NodeId) -> crate::maps::HashMap<NodeId, bool> {
        let mut found = crate::maps::HashMap::from_iter([(self.id, true)]);
        let mut pending = vec![(self.id, true)];
        while let Some((id, on_baseline)) = pending.pop() {
            let node = self.with(id);
            let contents = node
                .display_style()
                .is_some_and(|display| display.inside() == DisplayInside::Contents);
            if id != self.id && !contents && !node.is_non_atomic_inline() {
                continue;
            }
            let split = self.tree().is_part_in(root, id);
            for child in self.tree().inline_content(root, node) {
                let baseline = on_baseline && !super::shifts_off_baseline(self.with(child));
                found.insert(child, baseline);
                // (text in one with `display: contents` is that one's)
                let parent = self.with(child).parent.filter(|_| split);
                if let Some(parent) = parent {
                    found.entry(parent).or_insert(on_baseline);
                }
                pending.push((child, baseline));
            }
        }
        found
    }

    /// CSSOM View's `offsetLeft`/`offsetTop`: the offset of this node's border box from the
    /// padding edge of its [`offset_parent`](Self::offset_parent).
    ///
    /// It reads the rounded `final_layout`, so its offsets are snapped to device pixels;
    /// [`BaseDocument::offset_rect`](crate::BaseDocument::offset_rect) reads the unrounded
    /// layout and is the path that matches Chrome.
    pub fn offset_top_left(&self) -> crate::util::Point<f32> {
        let mut x = 0.0;
        let mut y = 0.0;
        let mut current = self;
        let element_is_static = self.is_static_position();

        // Non-atomic inlines have no layout box of their own: start from the first
        // fragment box (relative to the inline root's border box) and continue the
        // walk from the inline root.
        if let Some(mut fragments) = self.inline_fragment_boxes() {
            if let Some(first) = fragments.next() {
                x += first.left;
                y += first.top;
            }
            let Some(inline_root) = self.inline_root_ancestor() else {
                return crate::util::Point { x, y };
            };
            if inline_root.is_offset_parent(element_is_static) && !inline_root.is_static_body() {
                let border = inline_root.final_layout().border;
                return crate::util::Point {
                    x: x - border.left,
                    y: y - border.top,
                };
            }
            current = inline_root;
        }

        loop {
            let layout = current.final_layout();
            x += layout.location.x;
            y += layout.location.y;

            let Some(parent_id) = current.containing_block() else {
                break;
            };
            let parent = self.with(parent_id);
            if parent.is_offset_parent(element_is_static) && !parent.is_static_body() {
                let border = parent.final_layout().border;
                x -= border.left;
                y -= border.top;
                break;
            }
            current = parent;
        }
        crate::util::Point { x, y }
    }

    /// CSSOM View's `clientWidth`: the width of the padding box (border box minus
    /// borders and scrollbar)
    pub fn client_width(&self) -> f32 {
        let layout = self.final_layout();
        layout.size.width - layout.border.left - layout.border.right - layout.scrollbar_size.width
    }

    /// CSSOM View's `clientHeight`: the height of the padding box (border box minus
    /// borders and scrollbar)
    pub fn client_height(&self) -> f32 {
        let layout = self.final_layout();
        layout.size.height - layout.border.top - layout.border.bottom - layout.scrollbar_size.height
    }

    /// CSSOM View's `scrollWidth`: the width of the node's content, including
    /// content not visible due to overflow
    pub fn scroll_width(&self) -> f32 {
        let area = self.scrolled_area();
        area.right - area.left
    }

    /// CSSOM View's `scrollHeight`: the height of the node's content, including
    /// content not visible due to overflow
    pub fn scroll_height(&self) -> f32 {
        let area = self.scrolled_area();
        area.bottom - area.top
    }

    /// acrender: CSSOM View's scrolling area, from the top left of the padding box: the padding box
    /// with what overflows it on the sides its content goes on to
    pub fn scrolled_area(&self) -> taffy::Rect<f32> {
        let overflow = self.final_layout().scrollable_overflow_rect;
        let reversed = overflow.is_reversed();
        let axis = |reversed: bool, start: f32, end: f32, client: f32| match reversed {
            true => (start, client),
            false => (0.0, client.max(end)),
        };
        let (left, right) = axis(
            reversed.x,
            overflow.left(),
            overflow.right(),
            self.client_width(),
        );
        let (top, bottom) = axis(
            reversed.y,
            overflow.top(),
            overflow.bottom(),
            self.client_height(),
        );
        taffy::Rect {
            left,
            right,
            top,
            bottom,
        }
    }

    /// Does the node generate any boxes? (e.g. `getClientRects()` returns an empty
    /// list for boxless nodes, such as `display: none`, `display: contents`, or
    /// detached elements)
    pub fn has_boxes(&self) -> bool {
        self.flags.is_in_document()
            && !self.display_style().is_some_and(|display| {
                matches!(
                    display.inside(),
                    DisplayInside::None | DisplayInside::Contents
                )
            })
    }

    /// Creates a synthetic click event
    pub fn synthetic_click_event(&self, mods: Modifiers) -> DomEventData {
        DomEventData::Click(self.synthetic_click_event_data(mods))
    }

    pub fn synthetic_click_event_data(&self, mods: Modifiers) -> BlitzPointerEvent {
        let absolute_position = self.absolute_position(0.0, 0.0);
        let x = absolute_position.x + (self.final_layout().size.width / 2.0);
        let y = absolute_position.y + (self.final_layout().size.height / 2.0);

        BlitzPointerEvent {
            id: BlitzPointerId::Mouse,
            is_primary: true,
            coords: PointerCoords {
                page_x: x,
                page_y: y,

                // TODO: should these be different?
                screen_x: x,
                screen_y: y,
                client_x: x,
                client_y: y,
            },
            mods,
            button: Default::default(),
            buttons: Default::default(),
            details: Default::default(),
            element: Default::default(),
            active_pointers: Default::default(),
        }
    }
}

/// It might be wrong to expose this since what does *equality* mean outside the dom?
impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for Node {}

impl std::fmt::Debug for Node {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // FIXME: update to reflect changes to fields
        f.debug_struct("NodeData")
            .field("parent", &self.parent)
            .field("id", &self.id)
            .field("is_inline_root", &self.flags.is_inline_root())
            .field("children", &self.children)
            .field("layout_children", &self.layout_children.borrow())
            // .field("style", &self.style)
            .field("node", &self.data)
            // .field("unrounded_layout", &self.unrounded_layout)
            // .field("final_layout", &self.final_layout)
            .finish()
    }
}

/// acrender: whether text in styles `a` and `b` finds the same first available font: the same
/// families, size, weight, slant and width
pub(crate) fn same_first_font(a: &acss::ComputedStyle, b: &acss::ComputedStyle) -> bool {
    use crate::acss_to_parley as to;
    let (x, y) = (&a.groups, &b.groups);
    x.font_family() == y.font_family()
        && to::font_size(a) == to::font_size(b)
        && x.font_weight() == y.font_weight()
        && x.font_style() == y.font_style()
        && x.font_width() == y.font_width()
}

/// Whether a box with `style` is out of flow: Taffy positions it from its containing
/// block's hoisted child list rather than from its parent (`display: none` boxes generate
/// no box and are never hoisted).
pub(crate) fn style_is_out_of_flow(style: &acss::ComputedStyle) -> bool {
    matches!(
        style.groups.position(),
        Position::Absolute | Position::Fixed
    ) && !style.is_display_none()
}

/// acrender: a step of a stacking context's paint order over its in-flow boxes (CSS 2.1 Appendix
/// E) in which a box painted whole is painted (see [`Node::painted_whole_in`]), and in which hit
/// testing goes through them
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FlowPhase {
    /// Backgrounds and borders of in-flow blocks (step 4)
    Backgrounds,
    /// Floats (step 5)
    Floats,
    /// Inline content, replaced content, inline blocks and flex and grid items (step 7)
    InlineContent,
}

/// acrender: whether a non-atomic inline element with this style is a layer (see
/// [`Node::is_layered_inline`])
pub(crate) fn layers_inline(groups: &acss::properties::Groups) -> bool {
    matches!(groups.position(), Position::Relative | Position::Sticky)
        || groups.opacity().0 < 1.0
        || !groups.filter().0.is_empty()
        || !groups.backdrop_filter().0.is_empty()
        || !matches!(groups.clip_path(), acss::values::shape::ClipPathOf::None)
        || has_mask_image(groups)
        || *groups.mix_blend_mode() != MixBlendMode::Normal
        || *groups.isolation() == Isolation::Isolate
}

/// acrender: whether a box's own style (other than `position` and `z-index`) makes it a stacking
/// context: opacity below 1, a transform, perspective or 3D context, a filter or backdrop filter,
/// clip-path, mask, `isolation: isolate`, a blend mode, layout or paint containment, or
/// `will-change` naming one of those, or an animation of one (css-transforms-2, filter-effects, css-masking,
/// compositing-1, css-contain-2 §3.2 / §3.4, css-will-change-1). A size container
/// (`container-type`) is not one: Chromium paints it in tree order with the in-flow blocks.
/// `transformable`: whether transforms and perspective apply to the box (not to an inline one)
pub(crate) fn style_forms_stacking_context(
    style: &acss::ComputedStyle,
    transformable: bool,
) -> bool {
    let groups = &style.groups;
    use acss::values::shape::ClipPathOf;
    use acss::values::ui::WillChange;

    let containment = style.containment();
    let contains = (containment.layout || containment.paint) && {
        let display = Display::from_acss(*groups.display());
        let inline_flow =
            display.outside() == DisplayOutside::Inline && display.inside() == DisplayInside::Flow;
        let internal_table = display.outside() == DisplayOutside::InternalTable
            && display.inside() != DisplayInside::TableCell;
        !inline_flow && !internal_table
    };
    let will_change = match groups.will_change() {
        WillChange::Auto => false,
        WillChange::Features(features) => features.iter().any(|f| {
            matches!(
                &*f.to_ascii_lowercase(),
                "opacity"
                    | "view-transition-name"
                    | "transform"
                    | "translate"
                    | "rotate"
                    | "scale"
                    | "perspective"
                    | "transform-style"
                    | "filter"
                    | "backdrop-filter"
                    | "clip-path"
                    | "mask"
                    | "mask-image"
                    | "isolation"
                    | "mix-blend-mode"
                    | "contain"
                    | "offset-path"
            )
        }),
    };
    let in_space = !groups.transform().0.is_empty()
        || !matches!(groups.rotate(), ComputedRotate::None)
        || !matches!(groups.scale(), ComputedScale::None)
        || !matches!(groups.translate(), ComputedTranslate::None)
        || crate::layout::offset::has_offset(groups)
        || !matches!(
            groups.perspective(),
            acss::values::transform::ComputedPerspective::None
        )
        || *groups.transform_style() == keywords::TransformStyle::Preserve3d;
    groups.opacity().0 != 1.0
        || (transformable && in_space)
        || style.animates.stacking_context
        || !groups.filter().0.is_empty()
        || !groups.backdrop_filter().0.is_empty()
        || !matches!(groups.clip_path(), ClipPathOf::None)
        || has_mask_image(groups)
        || *groups.isolation() == keywords::Isolation::Isolate
        || *groups.mix_blend_mode() != keywords::MixBlendMode::Normal
        || !matches!(
            groups.view_transition_name(),
            acss::values::ui::ViewTransitionName::None
        )
        || contains
        || will_change
}

/// acrender: whether a mask layer in `groups` names a picture or a `<mask>`
pub(crate) fn has_mask_image(groups: &acss::properties::Groups) -> bool {
    (groups.mask_image().0.iter()).any(|image| !matches!(image, acss::values::image::ImageOf::None))
}

#[cfg(test)]
mod test {
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::ElementState;

    use crate::{
        Attribute, BaseDocument, DocumentConfig, ElementData, NodeData, NodeId, qual_name,
    };

    /// Floats are painted, and hit, in the order of the tree, whichever block they are in
    #[test]
    fn a_float_in_a_later_block_is_over_an_earlier_float() {
        let doc = laid_out(
            "<style>body { margin: 0 } .none { float: left; width: 0; height: 0 }\
             .box { width: 50px; height: 50px }</style>\
             <div class=none><div class=box id=first></div></div>\
             <div><div class=box id=second style='float: left'></div></div>",
        );
        let hit = doc.hit(10.0, 10.0).map(|hit| hit.node_id);
        assert_eq!(hit, doc.get_element_by_id("second"));
    }

    fn laid_out(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
            .map(|(k, _)| k)
            .unwrap()
    }

    /// Chrome 159 (`elementFromPoint`, headless, scale 1) hits the text of a long word past its
    /// 50px box, 200px in: in a block, in a relatively positioned block, in a block wider than the
    /// positioned block it is in, and in a 20px block in an absolutely positioned one. acdom
    /// passed by the box (its overflow had its children's boxes but not its lines) and hit the
    /// 20px row block around it in all four
    #[test]
    fn text_past_its_box_is_hit() {
        let word = "x".repeat(35);
        let doc = laid_out(&format!(
            "<style>body {{ margin: 0; font: 16px/20px monospace }} .r {{ height: 20px }}</style>\
             <div class=r><div id=plain style='width: 50px'>{word}</div></div>\
             <div class=r><div id=relative style='position: relative; width: 50px'>{word}</div></div>\
             <div class=r><div style='position: relative; width: 30px'>\
               <div id=nested style='width: 50px'>{word}</div></div></div>\
             <div class=r><div style='position: absolute; width: 30px; height: 20px'>\
               <div id=abs style='width: 20px'>{word}</div></div></div>"
        ));
        let names = ["plain", "relative", "nested", "abs"];
        let hits: Vec<_> = (0..names.len())
            .map(|i| {
                let hit = doc.hit(200.0, 10.0 + 20.0 * i as f32)?;
                let node = &doc.nodes[hit.node_id];
                let element = match node.is_text_node() {
                    true => &doc.nodes[node.parent?],
                    false => node,
                };
                let name = match element.attr(markup5ever::local_name!("id")) {
                    Some(id) => id.to_owned(),
                    None => element.element_data()?.name.local.to_string(),
                };
                Some((name, hit.is_text))
            })
            .collect();
        let chrome: Vec<_> = names.map(|name| Some((name.to_owned(), true))).into();
        assert_eq!(hits, chrome);
    }

    #[test]
    fn a_sibling_above_a_scrolled_container_is_still_hit() {
        let mut doc = laid_out(
            "<style>body { margin: 0 } #above { height: 40px } \
             #scroller { height: 100px; overflow: auto } .card { height: 60px }</style>\
             <div id=above></div><div id=scroller><div class=card id=first></div>\
             <div class=card></div><div class=card></div><div class=card></div></div>",
        );
        let (above, scroller, first) = (
            by_id(&doc, "above"),
            by_id(&doc, "scroller"),
            by_id(&doc, "first"),
        );
        assert_eq!(doc.hit(10.0, 20.0).map(|h| h.node_id), Some(above));
        doc.scroll_node_by(scroller, 0.0, -30.0, |_| {});
        assert_eq!(
            doc.nodes[scroller].scroll_offset().y,
            30.0,
            "the container scrolled"
        );
        assert_eq!(
            doc.hit(10.0, 20.0).map(|h| h.node_id),
            Some(above),
            "the point is above the scroller, not on its first card"
        );
        assert_eq!(
            doc.hit(10.0, 50.0).map(|h| h.node_id),
            Some(first),
            "inside the scroller the scrolled card is hit"
        );
    }

    #[test]
    fn a_fixed_submenu_nested_in_a_scrolling_fixed_menu_is_hit_outside_the_menu() {
        let doc = laid_out(
            "<style>body { margin: 0 } \
             .menu { position: fixed; left: 10px; top: 10px; width: 100px; height: 100px; \
             overflow-y: auto; z-index: 50 } .item { position: relative; height: 20px } \
             .sub { position: fixed; left: 150px; top: 200px; width: 80px; height: 60px; z-index: 50 } \
             .tip { position: absolute; left: 0; top: 200px; width: 80px; height: 60px; z-index: 1 }</style>\
             <div class=menu id=menu><div class=item id=item>a<div class=sub id=sub></div>\
             <div class=tip id=tip></div></div></div>",
        );
        let (menu, sub) = (by_id(&doc, "menu"), by_id(&doc, "sub"));
        assert_eq!(doc.hit(50.0, 80.0).map(|h| h.node_id), Some(menu));
        assert_eq!(
            doc.hit(180.0, 230.0).map(|h| h.node_id),
            Some(sub),
            "the submenu (containing block: the viewport) is not clipped by the menu"
        );
        assert_ne!(
            doc.hit(40.0, 240.0).map(|h| h.node_id),
            Some(by_id(&doc, "tip")),
            "an absolute box contained by the menu is still clipped by it"
        );
    }

    #[test]
    fn a_fixed_box_is_hit_however_many_empty_contexts_it_is_in() {
        for depth in 0..5 {
            let open = "<div style='position: relative; z-index: 1'>".repeat(depth);
            let doc = laid_out(&format!(
                "<style>body {{ margin: 0 }} #bar {{ position: fixed; top: 0; left: 0; \
                 width: 100px; height: 20px }}</style>{open}<div id=bar></div>{}\
                 <div style='height: 200px'></div>",
                "</div>".repeat(depth)
            ));
            let hit = doc.hit(10.0, 10.0).map(|h| h.node_id);
            assert_eq!(hit, Some(by_id(&doc, "bar")), "in {depth}");
        }
    }

    #[test]
    fn hit_testing_after_a_layers_clipping_box_is_dropped_does_not_panic() {
        let mut doc = laid_out(
            "<style>body { margin: 0 } #root { position: relative; z-index: 0 } \
             #clip { overflow: hidden; width: 100px; height: 50px } \
             #layer { position: relative; width: 80px; height: 40px }</style>\
             <div id=root><div id=clip><div id=layer></div></div><div id=dest></div></div>",
        );
        let (clip, layer, dest) = (
            by_id(&doc, "clip"),
            by_id(&doc, "layer"),
            by_id(&doc, "dest"),
        );
        assert_eq!(
            doc.hit(10.0, 10.0).map(|h| h.node_id),
            Some(layer),
            "the layer is hit inside its clip (memoising the clip)"
        );
        {
            let mut mutator = doc.mutate();
            mutator.remove_node(layer);
            mutator.append_children(dest, &[layer]);
            mutator.remove_and_drop_node(clip);
        }
        let hit = doc.hit(10.0, 10.0).map(|h| h.node_id);
        assert!(
            hit.is_none_or(|id| doc.get_node(id).is_some()),
            "before the next resolve a hit names no removed node: {hit:?}"
        );
        doc.resolve(0.0);
        assert_eq!(
            doc.hit(10.0, 10.0).map(|h| h.node_id),
            Some(layer),
            "after the resolve the moved layer is hit in its new place"
        );
    }

    #[cfg(feature = "scrollbars")]
    #[test]
    fn a_scrollers_thumb_is_found_over_its_positioned_rows() {
        use taffy::AbsoluteAxis;
        for position in ["static", "relative"] {
            let mut doc = laid_out(&format!(
                "<style>body {{ margin: 0 }} #s {{ width: 100px; height: 100px; overflow: auto }} \
                 .row {{ position: {position}; height: 40px }}</style>\
                 <div id=s><div class=row></div><div class=row></div><div class=row></div>\
                 <div class=row></div><div class=row></div><div class=row></div></div>"
            ));
            let s = by_id(&doc, "s");
            doc.scroll_node_by(s, 0.0, -40.0, |_| {});
            let thumb = doc.nodes[s]
                .scrollbar_thumb(AbsoluteAxis::Vertical)
                .expect("the scroller overflows");
            let center = thumb.center();
            let (hit, bar) = doc.hit_with_over_content(center.x as f32, center.y as f32);
            assert!(hit.is_some(), "{position}: something is under the thumb");
            assert_eq!(
                bar,
                Some(crate::node::OverContent::Scrollbar(
                    crate::node::ScrollbarRef {
                        node_id: s,
                        axis: AbsoluteAxis::Vertical,
                        part: None
                    }
                )),
                "{position}: the thumb above the rows is found (positioned rows are layers above the scroller)"
            );
        }
    }

    #[test]
    fn a_textarea_wraps_long_words_and_long_lines() {
        let doc = laid_out(
            "<style>textarea { width: 100px; padding: 0; border: 0; \
             font: 10px/10px monospace }</style>\
             <textarea id=words>aaaa bbbb cccc dddd eeee ffff gggg hhhh</textarea>\
             <textarea id=word>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</textarea>\
             <textarea id=off wrap=off>aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa</textarea>",
        );
        let lines = |name: &str| {
            let node = &doc.nodes[by_id(&doc, name)];
            let layout = node
                .element_data()
                .and_then(|e| e.text_input_data())
                .and_then(|t| t.editor.try_layout())
                .unwrap();
            (layout.len(), layout.width())
        };
        let content = doc.nodes[by_id(&doc, "word")]
            .final_layout()
            .content_box_width();
        for name in ["words", "word"] {
            let (count, width) = lines(name);
            assert!(count > 1, "{name}: wrapped into {count} line(s)");
            assert!(
                width <= content + 0.5,
                "{name}: {width} wide in a {content}px box"
            );
        }
        assert_eq!(lines("off").0, 1, "wrap=off keeps the line whole");
    }

    #[test]
    fn create_node_with_disabled_attr() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "".into(),
            }],
        ))));
        let node = document.get_node(node).unwrap();

        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is not enabled"
        );
    }

    #[test]
    fn ignore_disabled_attr_content() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "false".into(),
            }],
        ))));
        let node = document.get_node(node).unwrap();

        assert!(
            node.element_state().contains(ElementState::DISABLED),
            "form node is disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "form node is not enabled"
        );
    }

    #[test]
    fn create_node_with_ignored_disable() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("a"),
            vec![Attribute {
                name: qual_name!("disabled"),
                value: "".into(),
            }],
        ))));
        let node = document.get_node(node).unwrap();

        assert!(
            !node.element_state().contains(ElementState::DISABLED),
            "Non form node cannot be disabled"
        );
        assert!(
            !node.element_state().contains(ElementState::ENABLED),
            "Non form node cannot be enabled"
        );
    }

    #[test]
    fn create_empty_enabled_node() {
        let mut document = BaseDocument::new(DocumentConfig::default());
        let node = document.create_node(NodeData::Element(Box::new(ElementData::new(
            qual_name!("button"),
            vec![],
        ))));
        let node = document.get_node(node).unwrap();

        assert!(
            node.element_state().contains(ElementState::ENABLED),
            "Button should be enabled by default"
        );
    }

    /// acrender: the `offsetParent`, `offsetLeft` and `offsetTop` Chrome 159 gives an element
    /// inside a box that contains absolutely positioned descendants without being positioned
    /// (the same page headless): contained for paint or layout, transformed, filtered, with
    /// `will-change` on such a property or on `position`; not for size or style containment,
    /// `will-change: opacity` or a zoom (Blink no longer stops there). Offsets from `body` are
    /// left out: they add up the boxes above, and `contain: size` does not zero a box's height
    /// here yet, nor does a zoom divide offsets. A `container-type` box is left out too: acss
    /// has it contain positioned descendants, Chrome does not
    #[test]
    fn boxes_that_contain_positioned_descendants_are_offset_parents_as_in_chrome() {
        let doc = laid_out(
            "<style>body { margin: 0; font: 10px sans-serif } .c { margin: 6px 10px; padding: 5px; border: 3px solid #888 } .k { margin-left: 7px; height: 4px; background: #48c } .ib { display: inline-block; width: 10px; height: 6px }</style><div class=c id=cp style=\"contain: paint\"><div class=k id=cpk></div></div><div class=c id=cl style=\"contain: layout\"><div class=k id=clk></div></div><div class=c id=cs style=\"contain: strict\"><div class=k id=csk></div></div><div class=c id=cc style=\"contain: content\"><div class=k id=cck></div></div><div class=c id=cz style=\"contain: size\"><div class=k id=czk></div></div><div class=c id=cy style=\"contain: style\"><div class=k id=cyk></div></div><div class=c id=tr style=\"transform: translateX(0)\"><div class=k id=trk></div></div><div class=c id=tl style=\"translate: 0px\"><div class=k id=tlk></div></div><div class=c id=fi style=\"filter: blur(0)\"><div class=k id=fik></div></div><div class=c id=bf style=\"backdrop-filter: blur(0)\"><div class=k id=bfk></div></div><div class=c id=wt style=\"will-change: transform\"><div class=k id=wtk></div></div><div class=c id=wf style=\"will-change: filter\"><div class=k id=wfk></div></div><div class=c id=wp style=\"will-change: position\"><div class=k id=wpk></div></div><div class=c id=wo style=\"will-change: opacity\"><div class=k id=wok></div></div><div class=c id=pe style=\"perspective: 100px\"><div class=k id=pek></div></div><div class=c id=ct style=\"container-type: size; height: 30px\"><div class=k id=ctk></div></div><div class=c id=ci style=\"container-type: inline-size\"><div class=k id=cik></div></div><div class=c id=zm style=\"zoom: 2\"><div class=k id=zmk></div></div><div class=c>x <span id=is style=\"filter: blur(0)\">a <span class=ib id=isk></span></span></div><div class=c>x <span id=it style=\"transform: scale(1)\">a <span class=ib id=itk></span></span></div><div class=c id=fx style=\"transform: scale(1); height: 20px\"><div id=fxk style=\"position: fixed; left: 3px; top: 4px; width: 5px; height: 5px\"></div></div><div class=c id=ab style=\"contain: paint; height: 20px\"><div id=abk style=\"position: absolute; left: 3px; top: 4px; width: 5px; height: 5px\"></div></div><div class=c id=pr style=\"position: relative\"><div class=c id=pc style=\"contain: paint\"><div class=k id=prk></div></div></div>",
        );
        for (id, parent, left, top) in [
            ("cpk", "cp", 12.0, 5.0),
            ("clk", "cl", 12.0, 5.0),
            ("csk", "cs", 12.0, 5.0),
            ("cck", "cc", 12.0, 5.0),
            ("czk", "BODY", 25.0, 114.0),
            ("cyk", "BODY", 25.0, 136.0),
            ("trk", "tr", 12.0, 5.0),
            ("tlk", "tl", 12.0, 5.0),
            ("fik", "fi", 12.0, 5.0),
            ("bfk", "bf", 12.0, 5.0),
            ("wtk", "wt", 12.0, 5.0),
            ("wfk", "wf", 12.0, 5.0),
            ("wpk", "wp", 12.0, 5.0),
            ("wok", "BODY", 25.0, 344.0),
            ("pek", "pe", 12.0, 5.0),
            ("zmk", "BODY", 25.0, 244.0),
            ("fxk", "fx", 3.0, 4.0),
            ("abk", "ab", 3.0, 4.0),
            ("prk", "pc", 12.0, 5.0),
        ] {
            let node = &doc.nodes[by_id(&doc, id)];
            let ours = node.offset_parent().map(|parent| {
                parent
                    .attr(markup5ever::local_name!("id"))
                    .unwrap_or("BODY")
                    .to_owned()
            });
            assert_eq!(ours.as_deref(), Some(parent), "{id}: offsetParent");
            if parent != "BODY" {
                let rect = doc.offset_rect(node.id).unwrap();
                assert_eq!(
                    (rect.x.round(), rect.y.round()),
                    (left, top),
                    "{id}: offsetLeft and offsetTop"
                );
            }
        }
    }

    /// acrender: a positioned or filtered non-atomic inline is the `offsetParent` of what is
    /// inside it, and offsets are measured from the top left of its first fragment, as Chrome 159
    /// gives them (the same page headless). A transform does not apply to such an inline, so it
    /// is not one. The page is set in Go Mono, the test font, so that the lefts after its text are
    /// alike on every machine (Chrome 159 gives them with Go Mono as a web font); its tops follow
    /// the font's metrics, so only the left offsets are compared, and the top of a box sharing the
    /// inline's line box
    #[test]
    fn positioned_and_filtered_inlines_are_offset_parents_as_in_chrome() {
        let laid_out = |html: &str| {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..DocumentConfig::default()
            };
            let mut doc: BaseDocument = crate::test_html::load(html, config);
            doc.resolve(0.0);
            doc
        };
        let doc = laid_out(
            "<style>body { margin: 0; font: 10px sans-serif } .c { margin: 6px 10px; padding: 5px; border: 3px solid #888 } .s { border-left: 2px solid; padding-left: 3px } .ib { display: inline-block; width: 10px; height: 6px; background: #48c }</style><div class=c>x <span class=s id=is style=\"filter: blur(0)\"><span class=ib id=isk></span></span></div><div class=c>x <span class=s id=it style=\"transform: scale(1)\"><span class=ib id=itk></span></span></div><div class=c>x <span class=s id=sr style=\"position: relative\"><span class=ib id=srk></span></span></div><div class=c>x <span class=s id=so style=\"position: relative\"><span class=s id=sp><span class=ib id=sok></span></span></span></div><div class=c>x <span class=s id=wf style=\"will-change: filter\"><span class=ib id=wfk></span></span></div><div class=c>x <span class=s id=sx style=\"position: relative\"><b id=sxk>t</b></span></div>",
        );
        let parent_and_left = |id: &str| {
            let node = &doc.nodes[by_id(&doc, id)];
            let parent = node.offset_parent().map(|parent| {
                parent
                    .attr(markup5ever::local_name!("id"))
                    .unwrap_or("BODY")
                    .to_owned()
            });
            (parent, doc.offset_rect(node.id).unwrap().x.round())
        };
        for (id, parent, left) in [
            ("isk", "is", 5.0),
            ("itk", "BODY", 35.0),
            ("srk", "sr", 5.0),
            ("sok", "so", 10.0),
            ("wfk", "wf", 5.0),
            ("sxk", "sx", 5.0),
            ("is", "BODY", 30.0),
            ("sr", "BODY", 30.0),
        ] {
            assert_eq!(
                parent_and_left(id),
                (Some(parent.to_owned()), left),
                "{id}: offsetParent and offsetLeft"
            );
        }
        let text = doc.offset_rect(by_id(&doc, "sxk")).unwrap();
        assert_eq!(text.y, 0.0, "text in the inline's line box is at its top");
    }

    /// acrender: an element at another zoom is the `offsetParent` of the boxes below it, even past
    /// a positioned box's containing block, and offsets are divided by the element's zoom, as Chrome
    /// 159 gives them on the same pages headless. A fixed box gets none unless such an element or a
    /// box that contains it is above it; an out-of-flow box whose offset parent is off its way up
    /// is placed in its containing block. The tops that follow the fonts are not compared
    #[test]
    fn elements_at_another_zoom_are_offset_parents_as_in_chrome() {
        let offsets = |doc: &crate::BaseDocument, id: &str| {
            let node = &doc.nodes[by_id(doc, id)];
            let parent = node.offset_parent().map(|parent| {
                parent
                    .attr(markup5ever::local_name!("id"))
                    .unwrap_or("BODY")
                    .to_owned()
            });
            let rect = doc.offset_rect(node.id).unwrap();
            let zoom = f64::from(node.style().map_or(1.0, |styles| styles.effective_zoom()));
            (parent, (rect.x / zoom).round(), (rect.y / zoom).round())
        };
        let doc = laid_out(
            "<style>body { margin: 0; font: 10px sans-serif } div { padding-left: 3px }</style><div id=a1><div id=a2 style=\"zoom: 2\"><div id=a3><div id=k1 style=\"width: 5px; height: 5px\"></div></div></div></div><div id=b1 style=\"zoom: 2\"><div id=b2><div id=k2 style=\"zoom: 0.5; width: 5px; height: 5px\"></div></div></div><div id=c1 style=\"zoom: 2\"><div id=k3 style=\"position: absolute; zoom: 0.5; width: 5px; height: 5px\"></div></div><div id=d1 style=\"zoom: 2\"><span id=k4 style=\"zoom: 0.5\">x</span></div><div id=e1><div id=e2 style=\"zoom: 1\"><div id=k5 style=\"width: 5px; height: 5px\"></div></div></div><div id=f1 style=\"zoom: 2\"><div id=k6 style=\"position: fixed; zoom: 0.5; left: 4px; top: 5px; width: 5px; height: 5px\"></div></div><div id=g1 style=\"padding-left: 4px\"><div id=k7 style=\"position: absolute; left: 9px; top: 300px; width: 5px; height: 5px\"></div></div><div id=h1 style=\"padding-left: 7px\"><div id=z4 style=\"zoom: 2; margin-left: 3px; width: 11px; height: 5px\"></div></div>",
        );
        for (id, parent, left, top) in [
            ("k1", "a1", 8.0, Some(0.0)),
            ("k2", "b2", 6.0, Some(0.0)),
            ("k3", "c1", 6.0, Some(15.0)),
            ("k4", "d1", 6.0, None),
            ("k5", "BODY", 6.0, None),
            ("k6", "f1", 4.0, Some(5.0)),
            ("k7", "BODY", 9.0, Some(300.0)),
            ("z4", "h1", 7.0, Some(0.0)),
        ] {
            let (got_parent, got_left, got_top) = offsets(&doc, id);
            assert_eq!(got_parent.as_deref(), Some(parent), "{id}: offsetParent");
            assert_eq!(got_left, left, "{id}: offsetLeft");
            if let Some(top) = top {
                assert_eq!(got_top, top, "{id}: offsetTop");
            }
        }
        let doc = laid_out(
            "<style>body { margin: 0 } .f { position: fixed; left: 4px; top: 5px; width: 5px; height: 5px }</style><div id=r1 style=\"position: relative; padding: 3px\"><div id=q1 class=f></div></div><div id=r2 style=\"position: absolute; padding: 3px\"><div id=q2 class=f></div></div><div id=r3 style=\"filter: blur(0); padding: 3px\"><div id=q3 class=f></div></div><div id=r4 style=\"contain: paint; padding: 3px\"><div id=q4 class=f></div></div><table id=r5><tr><td id=r5c><div id=q5 class=f></div></td></tr></table><div id=q6 class=f></div><div id=r7 style=\"zoom: 2\"><div id=r7b style=\"position: relative\"><div id=q7 class=f style=\"zoom: 0.5\"></div></div></div>",
        );
        for (id, parent) in [
            ("q1", None),
            ("q2", None),
            ("q3", Some("r3")),
            ("q4", Some("r4")),
            ("q5", None),
            ("q6", None),
            ("q7", Some("r7b")),
        ] {
            let (got_parent, left, top) = offsets(&doc, id);
            assert_eq!(
                got_parent.as_deref(),
                parent,
                "{id}: offsetParent of a fixed box"
            );
            assert_eq!((left, top), (4.0, 5.0), "{id}: offsetLeft and offsetTop");
        }
    }

    /// acrender: hit testing goes through a stacking context's in-flow boxes in the reverse of
    /// their paint order (CSS 2.1 Appendix E): the text of a block over the background of a later
    /// block that overlaps it, then floats, then the blocks' boxes. Chrome 159's
    /// `elementFromPoint` on each row (a box, then `.o` pulled up over it by 40px), on the first
    /// glyph (x 8) and past the text (x 150): the block's text, an overflow-clipped block's text,
    /// a table cell's text, a float, an inline block, a flex item and a block image are hit over
    /// `.o`; a border and a block input are not
    #[test]
    fn a_blocks_text_is_hit_above_a_later_blocks_background() {
        let rows = [
            ("<p id=t>MMMM</p>", "t", "o"),
            (
                "<div id=t style='overflow: hidden; height: 40px'>MMMM</div>",
                "t",
                "o",
            ),
            (
                "<div style='display: flex'><div id=t>MMMM</div></div>",
                "t",
                "o",
            ),
            (
                "<div id=t style='border-left: 30px solid; height: 40px'></div>",
                "o",
                "o",
            ),
            (
                "<img id=t style='display: block; width: 200px; height: 40px'>",
                "t",
                "t",
            ),
            (
                "<input id=t style='display: block; width: 200px; height: 40px; border: 0'>",
                "o",
                "o",
            ),
            (
                "<table style='border-spacing: 0'><tr><td id=t style='padding: 0'>MMMM</td></tr></table>",
                "t",
                "o",
            ),
            (
                "<span id=t style='display: inline-block'>MMMM</span>",
                "t",
                "o",
            ),
        ];
        // (a float is as wide as its line without float layout)
        #[cfg(feature = "floats")]
        let rows = [
            &rows[..],
            &[(
                "<div style='height: 40px'><div id=t style='float: left'>MM</div></div>",
                "t",
                "o",
            )],
        ]
        .concat();
        for (first, at_text, past_text) in rows {
            let html = format!(
                "<style>body {{ margin: 0; font: 32px/40px monospace }} p {{ margin: 0 }} \
                 section {{ height: 50px }} \
                 #o {{ margin-top: -40px; height: 40px; width: 200px; background: blue }}</style>\
                 <section>{first}<div id=o></div></section>"
            );
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..DocumentConfig::default()
            };
            let mut doc: BaseDocument = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            let id = |name: &str| -> NodeId {
                doc.nodes
                    .iter()
                    .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                    .map(|(k, _)| k)
                    .unwrap()
            };
            for (x, want) in [(8.0, at_text), (150.0, past_text)] {
                assert_eq!(
                    doc.element_from_point(x, 20.0),
                    Some(id(want)),
                    "{first} at {x},20"
                );
            }
        }
    }

    /// The id of the element `elementFromPoint` finds at `(x, y)` (its tag name when it has none)
    fn id_at(doc: &BaseDocument, x: f32, y: f32) -> String {
        let Some(hit) = doc.element_from_point(x, y) else {
            return "null".to_owned();
        };
        let el = doc.nodes[hit].element_data().unwrap();
        match el.attr(markup5ever::local_name!("id")) {
            Some(id) => id.to_owned(),
            None => el.name.local.to_string(),
        }
    }

    /// Chrome 159 hits a box and a scroller's clipped content from their left and top edges up to
    /// but not including their right and bottom ones: on a scroller's bottom or right clip edge it
    /// finds the box under the scroller, whatever the position of the clipped child (static,
    /// relative, absolute, sticky, a float, a flex item, an inline block) and whether the scroller
    /// scrolls or clips. acdom took the edges in, and found the clipped child there.
    #[test]
    fn a_clip_edge_and_a_box_edge_on_the_right_and_bottom_are_outside_as_in_chrome() {
        let doc = laid_out(
            "<!doctype html><html><head><style>html,body{margin:0} .u{position:absolute}\
             .sc{position:absolute;overflow:auto;width:100px;height:100px;z-index:1}\
             .k{width:300px;height:300px}</style></head><body>\
             <div class=u id=u1 style='left:0;top:0;width:800px;height:600px'></div>\
             <div class=sc id=s1 style='left:10px;top:10px'><div class=k id=k1></div></div>\
             <div class=sc id=s2 style='left:150px;top:10px'>\
               <div class=k id=k2 style='position:relative;left:5px;top:5px'></div></div>\
             <div class=sc id=s3 style='left:290px;top:10px'>\
               <div class=k id=k3 style='position:absolute;left:0;top:0'></div></div>\
             <div class=sc id=s5 style='left:570px;top:10px'>\
               <div class=k id=k5 style='position:sticky;top:0'></div></div>\
             <div class=sc id=s6 style='left:10px;top:200px;overflow:hidden'>\
               <div class=k id=k6 style='float:left'></div></div>\
             <div class=sc id=s7 style='left:150px;top:200px;overflow:clip'><div class=k id=k7></div></div>\
             <div class=sc id=s8 style='left:290px;top:200px;display:flex'>\
               <div class=k id=k8 style='flex:none'></div></div>\
             <div class=u id=a1 style='left:430px;top:200px;width:100px;height:100px;z-index:2'></div>\
             <div class=sc id=s9 style='position:relative;top:200px;margin:200px 0 0 570px'>\
               <span id=k9 style='display:inline-block;width:300px;height:300px'></span></div>\
             </body></html>",
        );
        // Chrome: each box's rect, then what is found 20px in from its left (top) edge at its
        // bottom (right) edge less 1px, at the edge, and at the edge less half a pixel, and at its
        // top (left) edge and 1px above (left of) it
        let chrome = [
            ("s1", [10.0, 10.0], "k1", "k1"),
            ("s2", [150.0, 10.0], "k2", "s2"),
            ("s3", [290.0, 10.0], "k3", "k3"),
            ("s5", [570.0, 10.0], "k5", "k5"),
            ("s6", [10.0, 200.0], "k6", "k6"),
            ("s7", [150.0, 200.0], "k7", "k7"),
            ("s8", [290.0, 200.0], "k8", "k8"),
            ("a1", [430.0, 200.0], "a1", "a1"),
            ("s9", [570.0, 400.0], "k9", "k9"),
        ];
        for (name, [x, y], inside, at_start) in chrome {
            let rect = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
            assert_eq!(
                [rect.x, rect.y, rect.width, rect.height],
                [x, y, 100.0, 100.0]
            );
            let (x, y) = (x as f32, y as f32);
            let (right, bottom) = (x + 100.0, y + 100.0);
            let (cx, cy) = (x + 20.0, y + 20.0);
            let found = [
                id_at(&doc, cx, bottom - 1.0),
                id_at(&doc, cx, bottom),
                id_at(&doc, cx, bottom - 0.5),
                id_at(&doc, right - 1.0, cy),
                id_at(&doc, right, cy),
                id_at(&doc, right - 0.5, cy),
                id_at(&doc, cx, y),
                id_at(&doc, cx, y - 1.0),
                id_at(&doc, x, cy),
                id_at(&doc, x - 1.0, cy),
            ];
            let expected = [
                inside, "u1", inside, inside, "u1", inside, at_start, "u1", at_start, "u1",
            ];
            assert_eq!(
                found, expected,
                "#{name}: bottom edge, right edge, top edge, left edge"
            );
        }
    }

    /// Chrome 159: in-flow scrollers with a 5px border and 4px of padding clip their content at the
    /// padding box, from its left and top edges up to but not including its right and bottom ones;
    /// the border is the scroller's own, and its outer bottom and right edges are outside it
    #[test]
    fn a_bordered_scroller_clips_its_content_at_its_padding_box_as_in_chrome() {
        let doc = laid_out(
            "<!doctype html><html><head><style>html,body{margin:0}\
             .sc{width:100px;height:100px;border:5px solid;padding:4px;margin:10px}\
             .k{width:300px;height:300px} .row{display:flex}</style></head><body>\
             <div class=row id=r1>\
             <div class=sc id=t1 style='overflow:auto'><div class=k id=k1></div></div>\
             <div class=sc id=t2 style='overflow:hidden'><div class=k id=k2></div></div>\
             <div class=sc id=t3 style='overflow:clip'><div class=k id=k3></div></div></div>\
             <div class=row id=r2>\
             <div class=sc id=t6 style='overflow:auto'><div class=k id=k6 style='position:relative'></div></div>\
             </div></body></html>",
        );
        let chrome = [
            ("t1", [10.0, 10.0], "k1", "r1"),
            ("t2", [148.0, 10.0], "k2", "r1"),
            ("t3", [286.0, 10.0], "k3", "r1"),
            ("t6", [10.0, 148.0], "k6", "r2"),
        ];
        for (name, [x, y], content, below) in chrome {
            let rect = doc.get_client_bounding_rect(by_id(&doc, name)).unwrap();
            assert_eq!(
                [rect.x, rect.y, rect.width, rect.height],
                [x, y, 118.0, 118.0]
            );
            let (x, y) = (x as f32, y as f32);
            let (right, bottom) = (x + 118.0, y + 118.0);
            let (cx, cy) = (x + 30.0, y + 30.0);
            // 6px, 5px, 4px and 1px in from the bottom edge, and on it; likewise the right edge
            let down: Vec<String> = [6.0, 5.0, 4.0, 1.0, 0.0]
                .iter()
                .map(|d| id_at(&doc, cx, bottom - d))
                .collect();
            let across: Vec<String> = [6.0, 5.0, 4.0, 1.0, 0.0]
                .iter()
                .map(|d| id_at(&doc, right - d, cy))
                .collect();
            let expected = [content, name, name, name, below];
            assert_eq!(down, expected, "#{name}: across its bottom border");
            assert_eq!(across, expected, "#{name}: across its right border");
        }
    }

    /// Chrome 159 at 800x600: `elementFromPoint` rounds the point to whole pixels to check it
    /// against the viewport (Blink's `PointInFrameContentIfVisible`), which it is in from its left
    /// and top edges up to but not including its right and bottom ones
    #[test]
    fn element_from_point_takes_the_viewport_as_chrome_does() {
        let doc = laid_out(
            "<!doctype html><html><head><style>html,body{margin:0}</style></head><body>\
             <div id=u style='position:absolute;left:0;top:0;width:800px;height:600px'></div>\
             </body></html>",
        );
        let found = [
            (799.0, 50.0),
            (799.4, 50.0),
            (799.5, 50.0),
            (800.0, 50.0),
            (50.0, 599.4),
            (50.0, 599.5),
            (50.0, 600.0),
            (0.0, 0.0),
            (-0.5, 50.0),
            (50.0, -0.5),
        ]
        .map(|(x, y)| id_at(&doc, x, y));
        assert_eq!(
            found,
            [
                "u", "u", "null", "null", "u", "null", "null", "u", "null", "null"
            ]
        );
    }
}
