//! Enable the dom to lay itself out using taffy
//!
//! In servo, style and layout happen together during traversal
//! However, in Blitz, we do a style pass then a layout pass.
//! This is slower, yes, but happens fast enough that it's not a huge issue.

use crate::node::{ImageData, MissingImage, NodeData, SpecialElementData};
use crate::{document::BaseDocument, dom_node_id, node::Node, taffy_node_id};
use markup5ever::{LocalName, local_name};
use std::cell::Ref;
use std::ops::{Deref, DerefMut};
use std::sync::Arc;
use taffy::{
    AxisStaticEdge, AxisStaticPosition, BlockContext, CoreStyle as _, DetailedLayoutInfo,
    LayoutContainingBlock, LayoutPartialTree, MaybeMath as _, MaybeResolve as _, NodeId,
    OofCandidate, ResolveOrZero, RoundTree, RunMode, TraversePartialTree, TraverseTree,
    compute_block_layout, compute_cached_layout, compute_grid_layout, compute_leaf_layout,
    compute_oof_layout, prelude::*,
};

pub(crate) mod collapsed_borders; // acrender
pub(crate) mod construct;
pub(crate) mod damage;
pub mod display; // acrender
pub(crate) mod fieldset;
pub(crate) mod flex; // acrender
pub(crate) mod ink; // acrender
pub(crate) mod inline;
pub(crate) mod limits; // acrender
pub(crate) mod list;
pub(crate) mod overflow; // acrender
pub(crate) mod paint_tree;
mod ratio; // acrender
pub(crate) mod replaced;
mod round; // acrender
pub mod select; // acrender
pub(crate) mod sticky; // acrender
pub(crate) mod svg; // acrender
pub(crate) mod table;
pub(crate) mod taffy_style; // acrender
pub(crate) mod text_transform;
pub(crate) mod top_layer; // acrender
#[cfg(feature = "writing-mode")]
pub(crate) mod writing_mode;

use self::replaced::{
    IntrinsicSizes, ReplacedContext, compute_replaced_layout, is_replaced_element,
};
use self::table::TableTreeWrapper;

/// The default object size for replaced elements
/// (https://drafts.csswg.org/css-images/#default-object-size).
const DEFAULT_OBJECT_SIZE: taffy::Size<f32> = taffy::Size {
    width: 300.0,
    height: 150.0,
};

/// The intrinsic dimensions and default object size for a replaced element
/// whose intrinsic dimensions are determined by its tag: an image with no
/// loaded resource has no intrinsic dimensions and a zero default object size;
/// a canvas has an intrinsic size and aspect ratio given by its width/height
/// attributes (defaulting to 300x150); other replaced elements (video, iframe,
/// embed) have no intrinsic dimensions and the 300x150 default object size.
fn tag_intrinsic_sizes(
    tag_name: &LocalName,
    attr_size: taffy::Size<Option<f32>>,
) -> (IntrinsicSizes, taffy::Size<f32>) {
    if *tag_name == local_name!("img") || *tag_name == local_name!("svg") {
        return (IntrinsicSizes::default(), taffy::Size::ZERO);
    }
    if *tag_name == local_name!("canvas") {
        let width = attr_size.width.unwrap_or(300.0);
        let height = attr_size.height.unwrap_or(150.0);
        return (
            IntrinsicSizes {
                width: Some(width),
                height: Some(height),
                ratio: Some(width / height),
            },
            DEFAULT_OBJECT_SIZE,
        );
    }
    (IntrinsicSizes::default(), DEFAULT_OBJECT_SIZE)
}

/// acrender: every `calc()` Taffy holds is an acss handle (acss_taffy::CalcHandles)
pub(crate) fn resolve_calc_value(calc_ptr: taffy::style::CalcHandle, parent_size: f32) -> f32 {
    acss_taffy::resolve_calc_value(calc_ptr, parent_size)
}

/// Per-pass layout state: wraps the document for the duration of a layout pass and carries
/// the Taffy tree trait implementations. Derefs to [`BaseDocument`].
pub(crate) struct LayoutPassState<'doc> {
    doc: &'doc mut BaseDocument,
    /// The writing mode of the box whose layout algorithm is currently running (see
    /// `layout::writing_mode`). Child styles read during that algorithm are expressed in its axes.
    #[cfg(feature = "writing-mode")]
    pub(crate) layout_wm: acss_taffy::Frame,
    /// The root element and the writing mode its algorithm runs in (see `BaseDocument::root_layout_wm`).
    #[cfg(feature = "writing-mode")]
    root_id: Option<crate::NodeId>,
    #[cfg(feature = "writing-mode")]
    root_wm: acss_taffy::Frame,
    /// Whether the node whose layout algorithm is running aligns its children's `align-self` in its
    /// inline axis (a column flex container).
    #[cfg(feature = "writing-mode")]
    pub(crate) current_align_axis_is_inline: bool,
    /// The box currently being laid out in an orthogonal flow and its containing block's inline
    /// size, against which its percentage padding resolves (see `layout::writing_mode`).
    #[cfg(feature = "writing-mode")]
    pub(crate) orthogonal_percent_basis: Option<(crate::NodeId, f32)>,
    /// acrender: fieldsets whose content is being laid out around their rendered legend
    /// (see `layout::fieldset`)
    pub(crate) fieldsets: Vec<fieldset::FieldsetFrame>,
    /// acrender: whether a box holds a line box, for the outside markers of the list items around
    /// it (see `layout::list`), found once per box in this pass rather than once per list item it
    /// is in
    pub(crate) holds_a_line_box: std::collections::HashMap<crate::NodeId, bool>,
    /// acrender: the struts of the list items with an outside marker and no line box (see
    /// `layout::list`), by the font they are of, shaped once per font in this pass rather than
    /// once per list item
    pub(crate) struts: list::Struts,
    /// acrender: how many times in this pass a box was laid out or its lines were broken: a box
    /// whose measuring moved it is `LayoutData::disturbed`
    pub(crate) disturbances: u64,
    /// acrender: the box whose contents are being measured for its limits or its ratio, which its
    /// ratio does not size meanwhile (see `layout::ratio`)
    measuring_contents: Option<crate::NodeId>,
    /// acrender: a box whose contents are being measured for its ratio, and the height of its
    /// content box by the ratio
    basis_of_height: Option<(crate::NodeId, f32)>,
    /// acrender: the box whose least width is being found, last
    in_least_width: Option<crate::NodeId>,
}

impl<'doc> LayoutPassState<'doc> {
    /// The containing block's inline size when `dom_id` is the box currently laid out in an orthogonal
    /// flow: its percentage padding resolves against it (see `layout::writing_mode`).
    #[inline]
    fn orthogonal_percent_basis_of(&self, dom_id: crate::NodeId) -> Option<f32> {
        #[cfg(feature = "writing-mode")]
        {
            self.orthogonal_percent_basis
                .filter(|(node, _)| *node == dom_id)
                .map(|(_, basis)| basis)
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = dom_id;
            None
        }
    }

    pub(crate) fn new(doc: &'doc mut BaseDocument) -> Self {
        #[cfg(feature = "writing-mode")]
        let root_id = doc.try_root_element().map(|root| root.id);
        Self {
            #[cfg(feature = "writing-mode")]
            root_wm: root_id.map_or(acss_taffy::Frame::default(), |id| doc.root_layout_wm(id)),
            doc,
            #[cfg(feature = "writing-mode")]
            root_id,
            #[cfg(feature = "writing-mode")]
            layout_wm: acss_taffy::Frame::default(),
            #[cfg(feature = "writing-mode")]
            current_align_axis_is_inline: false,
            #[cfg(feature = "writing-mode")]
            orthogonal_percent_basis: None,
            fieldsets: Vec::new(),
            holds_a_line_box: std::collections::HashMap::new(),
            struts: list::Struts::default(),
            disturbances: 0,
            measuring_contents: None,
            basis_of_height: None,
            in_least_width: None,
        }
    }
}

impl Deref for LayoutPassState<'_> {
    type Target = BaseDocument;
    fn deref(&self) -> &BaseDocument {
        self.doc
    }
}

impl DerefMut for LayoutPassState<'_> {
    fn deref_mut(&mut self) -> &mut BaseDocument {
        self.doc
    }
}

impl LayoutPassState<'_> {
    fn node_from_id(&self, node_id: taffy::prelude::NodeId) -> &Node {
        &self.nodes[dom_node_id(node_id)]
    }
    fn node_from_id_mut(&mut self, node_id: taffy::prelude::NodeId) -> &mut Node {
        &mut self.nodes[dom_node_id(node_id)]
    }
}

impl LayoutPassState<'_> {
    /// Run the node's layout algorithm, then lay out the out-of-flow (absolute/fixed)
    /// boxes for which it is the containing block. Must be called inside the layout
    /// cache wrapper so that cache hits do not re-run the out-of-flow pass.
    fn compute_child_layout_internal(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        // acrender: its overflow is worked out again (`resolve_transforms`)
        if inputs.run_mode == RunMode::PerformLayout {
            self.nodes[dom_node_id(node_id)].layout_data_mut().laid_out = true;
            self.disturbances += 1;
        }
        let disturbances = self.disturbances;
        #[cfg(feature = "writing-mode")]
        let output =
            crate::with_stack(|| self.compute_child_layout_in_own_wm(node_id, inputs, block_ctx));
        #[cfg(not(feature = "writing-mode"))]
        let output = crate::with_stack(|| {
            self.compute_child_layout_in_current_wm(node_id, inputs, block_ctx)
        });
        // acrender: see `LayoutData::disturbed`
        if inputs.run_mode == RunMode::ComputeSize && self.disturbances != disturbances {
            self.nodes[dom_node_id(node_id)].layout_data_mut().disturbed = true;
        }
        output
    }

    /// Lay out `node_id` in the writing mode of the currently running algorithm (its parent's)
    pub(crate) fn compute_child_layout_in_current_wm(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        let basis_of_height = self.basis_of_height; // acrender
        let by_ratio = self.inputs_by_ratio(node_id, inputs); // acrender
        let of_ratio = self.height_of_ratio(node_id, inputs, by_ratio); // acrender
        let inputs = self.size_contained_inputs(node_id, by_ratio);
        self.measure_content_limits(node_id, inputs); // acrender
        let least = inputs.known_dimensions.width.is_none()
            && inputs.available_space.width == AvailableSpace::MinContent;
        let in_least_width = self.in_least_width;
        let replaced = self.nodes[dom_node_id(node_id)].data.downcast_element();
        if !replaced.is_some_and(is_replaced_element) {
            self.in_least_width = least.then_some(dom_node_id(node_id)); // acrender
        }
        let mut output = self.dispatch_child_layout(node_id, inputs, block_ctx);
        self.in_least_width = in_least_width; // acrender
        self.forget_height_of_ratio(node_id, of_ratio); // acrender
        self.basis_of_height = basis_of_height; // acrender
        self.place_marker_without_line_box(node_id, inputs, &mut output); // acrender
        if inputs.run_mode == RunMode::PerformLayout {
            // acrender: a table's positioned rows and row groups, and an inline root's positioned
            // spans, lay out the boxes they contain
            let node = &self.nodes[dom_node_id(node_id)];
            let has_lines = node
                .element_data()
                .is_some_and(|element| element.inline_layout_data.is_some());
            let in_parts = match (node.flags.is_table_root(), has_lines) {
                (true, _) => self.lay_out_boxes_in_positioned_parts(node_id, &mut output),
                (false, true) => self.lay_out_boxes_in_positioned_spans(node_id, &mut output),
                (false, false) => Vec::new(),
            };
            self.size_positioned_by_ratio(node_id, &output); // acrender
            compute_oof_layout(self, node_id, &mut output);
            if !in_parts.is_empty() {
                self.add_hoisted_children(node_id, &in_parts);
            }
        }
        output
    }

    /// acrender: css-contain-2 size containment (`contain: size`, `strict` or `inline-size`, or a
    /// `container-type` of either size): in each contained axis whose size would come from the
    /// contents, the box is as large as if it were empty, its contents `contain-intrinsic-width` /
    /// `-height` large (0 for `none`), clamped by its min and max sizes. Its contents are laid out in
    /// that size and overflow it. Chrome 159 sizes a 2px padded, 1px bordered `contain: size` box
    /// around a 40x30 child 800x6 as a block, 6x6 as an inline-block or absolutely positioned, and
    /// 6x36 as an `inline-size` inline-block
    fn size_contained_inputs(
        &self,
        node_id: NodeId,
        mut inputs: taffy::tree::LayoutInput,
    ) -> taffy::tree::LayoutInput {
        let node = &self.nodes[dom_node_id(node_id)];
        let (Some(inline_only), Some(styles)) = (node.size_containment(), node.style()) else {
            return inputs;
        };
        let zoom = styles.effective_zoom();
        let intrinsic = |value: &acss::values::ui::ComputedContainIntrinsic| {
            value.length.as_ref().map_or(0.0, |px| px.0 * zoom)
        };
        let contents = Size {
            width: intrinsic(styles.groups.contain_intrinsic_width()),
            height: intrinsic(styles.groups.contain_intrinsic_height()),
        };
        // The layout runs in the box's own writing mode, where its inline size is the width
        #[cfg(feature = "writing-mode")]
        let contents = match self.layout_wm.is_vertical() {
            true => contents.transpose(),
            false => contents,
        };
        let style = self.child_layout_style(node);
        let parent = inputs.parent_size;
        let padding = style
            .padding()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent.width, resolve_calc_value);
        let padding_border = (padding + border).sum_axes();
        let box_sizing = match style.box_sizing() {
            taffy::BoxSizing::ContentBox => padding_border,
            taffy::BoxSizing::BorderBox => Size::ZERO,
        };
        let min = style
            .min_size()
            .maybe_resolve(parent, resolve_calc_value)
            .maybe_add(box_sizing);
        let max = style
            .max_size()
            .maybe_resolve(parent, resolve_calc_value)
            .maybe_add(box_sizing);
        let styled = style.size().maybe_resolve(parent, resolve_calc_value);
        let has_aspect_ratio = style.aspect_ratio().is_some();
        drop(style);
        // Taffy sizes the box by its style where it has one, unless it measures the contents alone
        let inherent = inputs.sizing_mode == taffy::SizingMode::InherentSize;
        let size = |contents: f32, padding_border: f32, min: Option<f32>, max: Option<f32>| {
            let size = contents + padding_border;
            if inherent {
                size.maybe_clamp(min, max)
            } else {
                size
            }
        };
        let known = inputs.known_dimensions;
        if known.width.is_none()
            && !(inherent && styled.width.is_some())
            && !(has_aspect_ratio && known.height.is_some())
        {
            inputs.known_dimensions.width = Some(size(
                contents.width,
                padding_border.width,
                min.width,
                max.width,
            ));
        }
        if !inline_only
            && known.height.is_none()
            && !(inherent && styled.height.is_some())
            && !(has_aspect_ratio && known.width.is_some())
        {
            inputs.known_dimensions.height = Some(size(
                contents.height,
                padding_border.height,
                min.height,
                max.height,
            ));
        }
        inputs
    }

    /// The style of a node being laid out *by* the node whose algorithm is currently running,
    /// expressed in that node's writing mode (see `layout::writing_mode`).
    #[inline]
    pub(crate) fn child_layout_style<'a>(&'a self, node: &'a Node) -> taffy_style::LayoutStyle<'a> {
        #[cfg(feature = "writing-mode")]
        {
            let mut style = self.doc.layout_style_in(node, self.layout_wm);
            style.align_axis_is_inline = self.current_align_axis_is_inline;
            style.too_large_across = self.too_large_across_of(node);
            style
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let mut style = self.doc.layout_style_of(node);
            style.too_large_across = self.too_large_across_of(node);
            style
        }
    }

    fn too_large_across_of(&self, node: &Node) -> Option<taffy::AbsoluteAxis> {
        match self.too_large_across.is_empty() {
            true => None,
            false => self.too_large_across.get(&node.id).copied(),
        }
    }

    fn dispatch_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        let orthogonal_percent_basis = self.orthogonal_percent_basis_of(dom_node_id(node_id));
        let video_size = self.video_sizes.get(&dom_node_id(node_id)).copied(); // acrender
        let node = &mut self.nodes[dom_node_id(node_id)];
        let native_appearance = node.has_native_appearance(); // acrender

        let font_styles = node.style().map(|style| {
            use acss::values::font::ComputedLineHeight;

            let font_size = crate::acss_to_parley::font_size(style);
            let line_height = match *style.groups.line_height() {
                ComputedLineHeight::Normal => font_size * 1.2,
                ComputedLineHeight::Number(num) => font_size * num,
                ComputedLineHeight::Length(px) => px * style.effective_zoom(),
            };
            let normal = matches!(*style.groups.line_height(), ComputedLineHeight::Normal);

            (font_size, line_height, normal)
        });
        let font_size = font_styles.map(|s| s.0);
        let resolved_line_height = font_styles.map(|s| s.1);
        // acrender: a text control's `normal` line is its font's, as in Chrome (not 1.2em)
        let control_line_height = |input: Option<&crate::node::TextInputData>| {
            input
                .map(|i| i.line_height)
                .filter(|h| *h > 0.0 && font_styles.is_some_and(|s| s.2))
                .or(resolved_line_height)
                .unwrap_or(16.0)
        };

        match &mut node.data {
            NodeData::Text(data) => {
                // With the new "inline context" architecture all text nodes should be wrapped in an "inline layout context"
                // and should therefore never be measured individually.
                #[cfg(feature = "tracing")]
                tracing::error!(
                    node_id = ?dom_node_id(node_id),
                    data = ?data,
                    "Tried to lay out text node individually",
                );

                #[cfg(not(feature = "tracing"))]
                let _ = data;

                taffy::LayoutOutput::HIDDEN
                // unreachable!();

                // compute_leaf_layout(inputs, &node.style, |known_dimensions, available_space| {
                //     let context = TextContext {
                //         text_content: &data.content.trim(),
                //         writing_mode: WritingMode::Horizontal,
                //     };
                //     let font_metrics = FontMetrics {
                //         char_width: 8.0,
                //         char_height: 16.0,
                //     };
                //     text_measure_function(
                //         known_dimensions,
                //         available_space,
                //         &context,
                //         &font_metrics,
                //     )
                // })
            }
            NodeData::Element(element_data) | NodeData::AnonymousBlock(element_data) => {
                // TODO: deduplicate with single-line text input
                if *element_data.name.local == *"textarea" {
                    let rows = element_data
                        .attr(local_name!("rows"))
                        .and_then(select::parse_non_negative_integer)
                        .filter(|&n| n > 0)
                        .unwrap_or(2) as f32;

                    let cols = element_data
                        .attr(local_name!("cols"))
                        .and_then(select::parse_non_negative_integer)
                        .filter(|&n| n > 0)
                        .unwrap_or(20);

                    let node = &self.doc.nodes[dom_node_id(node_id)];
                    let input = node.element_data().and_then(|e| e.text_input_data());
                    let line_height = control_line_height(input);
                    // acrender: `cols` average characters wide, as in Chrome (`TextAreaIntrinsicInlineSize`)
                    let char_width = input
                        .map(|i| i.char_width)
                        .filter(|w| *w > 0.0)
                        .unwrap_or(font_size.unwrap_or(16.0) * 0.6);
                    let gutter = textarea_scrollbar_gutter(node);
                    let style = self.layout_style_of(node);
                    let mut output = compute_leaf_layout(
                        inputs,
                        &style,
                        resolve_calc_value,
                        |_known_size, _available_space| taffy::Size {
                            width: (cols as f32 * char_width).ceil() + gutter,
                            height: line_height * rows,
                        },
                    );
                    if inputs.run_mode == RunMode::PerformLayout {
                        let padding = style
                            .padding()
                            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let pb = padding
                            + style
                                .border()
                                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let content_width = (output.size.width - pb.horizontal_axis_sum()).max(0.0);
                        drop(style);
                        let doc = &mut *self.doc;
                        let scale = doc.viewport.scale();
                        let node = &mut doc.nodes[dom_node_id(node_id)];
                        if let Some(input) = node
                            .data
                            .downcast_element_mut()
                            .and_then(|el| el.text_input_data_mut())
                        {
                            input.editor.set_width(Some(content_width * scale));
                            let font_ctx = &mut doc.font_ctx.lock().unwrap();
                            input.editor.refresh_layout(font_ctx, &mut doc.layout_ctx);
                            if let Some(placeholder) = input.placeholder.as_mut() {
                                placeholder.set_width(Some(content_width * scale));
                                placeholder.refresh_layout(font_ctx, &mut doc.layout_ctx);
                            }
                            // acrender: the text scrolls inside the box, so scrollHeight covers all of it
                            // (chat composers grow the box to its scrollHeight)
                            if let Some(text) = input.editor.try_layout() {
                                let overflow = output.scrollable_overflow_rect;
                                let mut rect = overflow.rect();
                                rect.bottom = rect
                                    .bottom
                                    .max(padding.top + text.height() / scale + padding.bottom);
                                output.scrollable_overflow_rect =
                                    taffy::ScrollableOverflow::new(rect, overflow.is_reversed());
                            }
                        }
                    }
                    return output;
                }

                // acrender: a select is a leaf sized by its rows (layout::select); a list box scrolls
                // through all of them
                if let Some(select) = element_data.select_data() {
                    let (width, height) = select.content_size();
                    let rows = select
                        .list_box
                        .then_some(select.row_height * select.items.len() as f32);
                    let node = &self.doc.nodes[dom_node_id(node_id)];
                    let style = self.layout_style_of(node);
                    let mut output = compute_leaf_layout(
                        inputs,
                        &style,
                        resolve_calc_value,
                        |_known_size, _available_space| taffy::Size { width, height },
                    );
                    if let Some(select) = node
                        .element_data()
                        .and_then(|e| e.select_data())
                        .filter(|s| !s.list_box)
                    {
                        let edges = style
                            .padding()
                            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                            + style
                                .border()
                                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let label = select
                            .shown
                            .or_else(|| select.options().next().map(|(i, _)| i));
                        let scale = self.doc.viewport.scale();
                        output.baselines.first =
                            label.and_then(|i| select.items.get(i)).and_then(|item| {
                                centred_baseline(
                                    &item.layout,
                                    scale,
                                    output.size.height,
                                    edges,
                                    false,
                                )
                            });
                    }
                    if let Some(rows) = rows {
                        let padding = style
                            .padding()
                            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let overflow = output.scrollable_overflow_rect;
                        let mut rect = overflow.rect();
                        rect.bottom = rect.bottom.max(padding.top + rows + padding.bottom);
                        output.scrollable_overflow_rect =
                            taffy::ScrollableOverflow::new(rect, overflow.is_reversed());
                    }
                    return output;
                }

                if *element_data.name.local == *"input" {
                    match element_data.attr(local_name!("type")) {
                        // if the input type is hidden, hide it
                        Some("hidden") => {
                            return taffy::LayoutOutput::HIDDEN;
                        }
                        Some(t)
                            if native_appearance
                                && ["checkbox", "radio", "range", "color"]
                                    .iter()
                                    .any(|kind| t.eq_ignore_ascii_case(kind)) =>
                        {
                            let checkbox = t.eq_ignore_ascii_case("checkbox");
                            let color = t.eq_ignore_ascii_case("color");
                            let node = &self.doc.nodes[dom_node_id(node_id)];
                            let style = self.layout_style_of(node);
                            let mut output = compute_leaf_layout(
                                inputs,
                                &style,
                                resolve_calc_value,
                                |_known_size, _available_space| {
                                    if !checkbox {
                                        return taffy::Size::ZERO;
                                    }
                                    let size = self.layout_style_of(node).size();
                                    let width = size.width.resolve_or_zero(
                                        inputs.parent_size.width,
                                        resolve_calc_value,
                                    );
                                    let height = size.height.resolve_or_zero(
                                        inputs.parent_size.height,
                                        resolve_calc_value,
                                    );
                                    let min_size = width.min(height);
                                    taffy::Size {
                                        width: min_size,
                                        height: min_size,
                                    }
                                },
                            );
                            // acrender: a native check box, radio button or slider sits on the
                            // baseline by its border box's bottom, its bottom margin below
                            // (Chrome's `LayoutTheme::BaselinePosition`); a colour well by the
                            // bottom of its swatch, which Chrome's swatch wrapper pads 4px above
                            // the content box's bottom
                            let mut baseline = output.size.height;
                            if color {
                                let zoom = node.style().map_or(1.0, |s| s.effective_zoom());
                                let edges = style
                                    .padding()
                                    .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                                    + style.border().resolve_or_zero(
                                        inputs.parent_size.width,
                                        resolve_calc_value,
                                    );
                                baseline -= edges.bottom + 4.0 * zoom;
                            }
                            output.baselines.first = Some(baseline);
                            return output;
                        }
                        t if construct::is_text_field_type(t) => {
                            let count = element_data
                                .attr(local_name!("size"))
                                .and_then(select::parse_non_negative_integer)
                                .filter(|&n| n > 0)
                                .unwrap_or(20);
                            let node = &self.doc.nodes[dom_node_id(node_id)];
                            let input = node.element_data().and_then(|e| e.text_input_data());
                            let (char_width, extra_width) = input
                                .map(|i| (i.char_width, i.extra_width))
                                .filter(|(w, _)| *w > 0.0)
                                .unwrap_or((font_size.unwrap_or(16.0) * 0.5, 0.0));
                            let style = self.layout_style_of(node);
                            let mut output = compute_leaf_layout(
                                inputs,
                                &style,
                                resolve_calc_value,
                                |_known_size, _available_space| taffy::Size {
                                    width: (count as f32 * char_width + extra_width).ceil(),
                                    height: control_line_height(input),
                                },
                            );
                            let edges = style
                                .padding()
                                .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                                + style
                                    .border()
                                    .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                            drop(style);
                            let text = input.and_then(|i| match i.editor.raw_text().is_empty() {
                                true => i
                                    .placeholder
                                    .as_ref()
                                    .and_then(|p| p.try_layout())
                                    .or(i.editor.try_layout()),
                                false => i.editor.try_layout(),
                            });
                            let scale = self.doc.viewport.scale();
                            output.baselines.first = text.and_then(|t| {
                                centred_baseline(t, scale, output.size.height, edges, true)
                            });
                            return output;
                        }
                        _ => {}
                    }
                }

                if is_replaced_element(element_data) {
                    // Width/height attributes are presentational hints mapped to the CSS
                    // width/height properties by
                    // `synthesize_presentational_hints_for_legacy_attributes`, so they
                    // are already part of the style. They are only read here for the
                    // elements whose attributes determine their *intrinsic* size
                    // (canvas, and custom widgets on canvas tags).
                    let attr_size = taffy::Size {
                        width: element_data
                            .attr(local_name!("width"))
                            .and_then(|val| val.parse::<f32>().ok()),
                        height: element_data
                            .attr(local_name!("height"))
                            .and_then(|val| val.parse::<f32>().ok()),
                    };

                    // Get the element's intrinsic dimensions and default object size
                    let (intrinsic_sizes, default_object_size) = match &element_data.special_data {
                        SpecialElementData::Image(image_data) => match &**image_data {
                            ImageData::Raster(image) => {
                                let (width, height) = (image.width as f32, image.height as f32);
                                // acrender: `srcset`
                                let density = element_data.image_density() as f32;
                                (
                                    IntrinsicSizes {
                                        width: Some(width / density),
                                        height: Some(height / density),
                                        ratio: Some(width / height),
                                    },
                                    DEFAULT_OBJECT_SIZE,
                                )
                            }
                            // acrender: only what CSS gives an <svg>: a ratio when it has a viewBox or both sizes
                            #[cfg(feature = "svg")]
                            ImageData::Svg(svg) => {
                                let density = element_data.image_density() as f32;
                                let (width, height) = (
                                    svg.intrinsic_width().map(|width| width / density),
                                    svg.intrinsic_height().map(|height| height / density),
                                );
                                let of_sides =
                                    width.zip(height).filter(|(w, h)| *w > 0.0 && *h > 0.0);
                                let ratio = of_sides.map(|(w, h)| w / h);
                                (
                                    IntrinsicSizes {
                                        width,
                                        height,
                                        ratio: ratio.or_else(|| svg.viewbox_aspect_ratio()),
                                    },
                                    DEFAULT_OBJECT_SIZE,
                                )
                            }
                            ImageData::None => (IntrinsicSizes::default(), taffy::Size::ZERO),
                        },
                        _ if element_data.missing_image() == Some(MissingImage::Icon) => {
                            let side = MissingImage::ICON as f32;
                            (
                                IntrinsicSizes::default(),
                                taffy::Size {
                                    width: side,
                                    height: side,
                                },
                            )
                        }
                        // acrender: an <img> or a <video> may also hold what it was laid out with before it was replaced
                        // (a table context)
                        _ => {
                            // acrender: a <video> with a frame is as big as its frames
                            match video_size {
                                Some((width, height))
                                    if element_data.name.local == local_name!("video")
                                        && width > 0.0
                                        && height > 0.0 =>
                                {
                                    (
                                        IntrinsicSizes {
                                            width: Some(width),
                                            height: Some(height),
                                            ratio: Some(width / height),
                                        },
                                        DEFAULT_OBJECT_SIZE,
                                    )
                                }
                                _ => tag_intrinsic_sizes(&element_data.name.local, attr_size),
                            }
                        }
                    };

                    #[cfg(feature = "writing-mode")]
                    let (intrinsic_sizes, default_object_size) =
                        if node.writing_mode().is_vertical() {
                            // Intrinsic sizes are physical; the element's algorithm runs in its own writing mode
                            (
                                crate::layout::replaced::IntrinsicSizes {
                                    width: intrinsic_sizes.height,
                                    height: intrinsic_sizes.width,
                                    ratio: intrinsic_sizes.ratio.map(|ratio| 1.0 / ratio),
                                },
                                default_object_size.transpose(),
                            )
                        } else {
                            (intrinsic_sizes, default_object_size)
                        };

                    let node = &self.doc.nodes[dom_node_id(node_id)];
                    let around = node.layout_parent.get();
                    let replaced_context = ReplacedContext {
                        intrinsic_sizes,
                        default_object_size,
                        in_least_width: around.is_some() && self.in_least_width == around,
                    };

                    let mut style = self.layout_style_of(node);
                    style.set_percent_basis(orthogonal_percent_basis);
                    let output = compute_replaced_layout(
                        inputs,
                        &style,
                        resolve_calc_value,
                        &replaced_context,
                    );
                    drop(style);
                    #[cfg(feature = "svg")]
                    if inputs.run_mode == RunMode::PerformLayout {
                        self.fit_inline_svg(node_id, output.size, inputs.parent_size.width);
                        self.layout_foreign_objects(node_id, inputs.parent_size.width);
                    }
                    return output;
                }

                if node.flags.is_table_root() {
                    // The space available to an absolutely positioned table never exceeds
                    // the size of its containing block (less the table's margins), even
                    // when negative insets would otherwise add to it
                    // (https://drafts.csswg.org/css-tables-3/#abspos).
                    let mut inputs = inputs;
                    if self.nodes[dom_node_id(node_id)].is_out_of_flow() {
                        let margin = self
                            .layout_style_of(&self.nodes[dom_node_id(node_id)])
                            .margin()
                            .resolve_or_zero(inputs.parent_size.width, resolve_calc_value);
                        let max_available_space = inputs
                            .parent_size
                            .maybe_sub(margin.sum_axes())
                            .maybe_max(taffy::Size::ZERO);
                        inputs.available_space =
                            inputs.available_space.maybe_min(max_available_space);
                    }

                    let SpecialElementData::TableRoot(context) = &self.nodes[dom_node_id(node_id)]
                        .data
                        .downcast_element()
                        .unwrap()
                        .special_data
                    else {
                        panic!("Node marked as table root but doesn't have TableContext");
                    };
                    let context = Arc::clone(context);

                    let mut table_wrapper = TableTreeWrapper {
                        doc: self,
                        ctx: context,
                        style: None,
                    };
                    table_wrapper.size_columns(dom_node_id(node_id), inputs);
                    let mut output = compute_grid_layout(&mut table_wrapper, node_id, inputs);

                    // Absolutely positioned children take no part in the table grid. Their
                    // static position is the top-left of the table's content box.
                    let context = table_wrapper.ctx;

                    // acrender: the rows and row groups, which the grid does not place (see
                    // `TableContext::part_layouts`); `layout::round` rounds them in page
                    // coordinates with the cells
                    if inputs.run_mode == RunMode::PerformLayout {
                        let mut parts = context.part_layouts();
                        self.offset_relative_table_parts(
                            dom_node_id(node_id),
                            &context,
                            &mut parts,
                            output.size,
                            &inputs,
                            &mut output.oof_candidates,
                        );
                        for (part, layout) in parts {
                            let part = &mut self.nodes[part];
                            *part.unrounded_layout_mut() = layout;
                        }
                    }
                    if inputs.run_mode == RunMode::PerformLayout && !context.oof_children.is_empty()
                    {
                        let style = &context.style;
                        let parent_width = inputs.parent_size.width;
                        let padding = style
                            .padding
                            .resolve_or_zero(parent_width, resolve_calc_value);
                        let border = style
                            .border
                            .resolve_or_zero(parent_width, resolve_calc_value);
                        let static_position = taffy::Point {
                            x: padding.left + border.left,
                            y: padding.top + border.top,
                        }
                        .map(|pos| AxisStaticPosition::from_edge(pos, AxisStaticEdge::Start));
                        let in_flow_count = context.cells.len();
                        for (idx, (child_id, position)) in context.oof_children.iter().enumerate() {
                            output.oof_candidates.push(OofCandidate {
                                node: taffy_node_id(*child_id),
                                order: (in_flow_count + idx) as u32,
                                position: *position,
                                static_position,
                            });
                        }
                    }

                    // HACK: Cap scrollable overflow at node size to prevent scrolling
                    let overflow = output.scrollable_overflow_rect;
                    output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                        taffy::Rect {
                            left: 0.0,
                            right: overflow.right().min(output.size.width),
                            top: 0.0,
                            bottom: overflow.bottom().min(output.size.height),
                        },
                        overflow.is_reversed(),
                    );

                    return output;
                }

                if node.flags.is_inline_root() {
                    return self.compute_inline_layout(dom_node_id(node_id), inputs, block_ctx);
                }

                // acrender: a fieldset lays out its content around its rendered legend
                let display = node.taffy_display();
                #[cfg(feature = "writing-mode")]
                let column_flex = node.is_column_flex_container();
                if let Some(legend) = self.rendered_legend(dom_node_id(node_id)) {
                    let algorithm: fn(
                        &mut Self,
                        NodeId,
                        taffy::LayoutInput,
                    ) -> taffy::LayoutOutput = match display {
                        Display::Flex => {
                            #[cfg(feature = "writing-mode")]
                            {
                                self.current_align_axis_is_inline = column_flex;
                            }
                            |tree, id, inputs| tree.compute_flex_layout(id, inputs)
                        }
                        Display::Grid => |tree, id, inputs| compute_grid_layout(tree, id, inputs),
                        _ => |tree, id, inputs| compute_block_layout(tree, id, inputs, None),
                    };
                    return self.compute_fieldset_layout(node_id, legend, inputs, algorithm);
                }

                // The default CSS file will set
                match display {
                    Display::Block => compute_block_layout(self, node_id, inputs, block_ctx),
                    Display::FlowRoot => compute_block_layout(self, node_id, inputs, None),
                    Display::Flex => {
                        #[cfg(feature = "writing-mode")]
                        {
                            self.current_align_axis_is_inline = column_flex;
                        }
                        self.compute_flex_layout(node_id, inputs)
                    }
                    Display::Grid => compute_grid_layout(self, node_id, inputs),
                    Display::None => taffy::LayoutOutput::HIDDEN,
                }
            }
            NodeData::Document(_) => compute_block_layout(self, node_id, inputs, None),

            _ => taffy::LayoutOutput::HIDDEN,
        }
    }
}

impl TraversePartialTree for LayoutPassState<'_> {
    type ChildIter<'a>
        = RefCellChildIter<'a>
    where
        Self: 'a;

    fn child_ids(&self, node_id: NodeId) -> Self::ChildIter<'_> {
        let layout_children = self.node_from_id(node_id).layout_children.borrow(); //.unwrap().as_ref();
        let mut iter = RefCellChildIter::new(Ref::map(layout_children, |children| {
            children.as_ref().map(|c| c.as_slice()).unwrap_or(&[])
        }));
        // acrender: the rendered legend is not one of the fieldset's content's children
        iter.skip = self
            .fieldset_frame(dom_node_id(node_id))
            .map(|frame| frame.legend);
        iter
    }

    fn child_count(&self, node_id: NodeId) -> usize {
        let count = self
            .node_from_id(node_id)
            .layout_children
            .borrow()
            .as_ref()
            .map(|c| c.len())
            .unwrap_or(0);
        count - usize::from(self.fieldset_frame(dom_node_id(node_id)).is_some())
    }

    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        let children = self.node_from_id(node_id).layout_children.borrow();
        let children = children.as_ref().unwrap();
        match self.fieldset_frame(dom_node_id(node_id)) {
            Some(frame) => taffy_node_id(
                children
                    .iter()
                    .copied()
                    .filter(|&id| id != frame.legend)
                    .nth(index)
                    .unwrap(),
            ),
            None => taffy_node_id(children[index]),
        }
    }
}
impl TraverseTree for LayoutPassState<'_> {}

impl LayoutPartialTree for LayoutPassState<'_> {
    type CoreContainerStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    type CustomIdent = String;

    fn get_core_container_style(&self, node_id: NodeId) -> Self::CoreContainerStyle<'_> {
        #[cfg(feature = "writing-mode")]
        {
            // Container styles are read by the node's own algorithm (or, for the containing block
            // of an out-of-flow box, by that box's algorithm) and are expressed in the node's writing mode.
            let dom_id = dom_node_id(node_id);
            let mut style = self
                .doc
                .layout_style_in(&self.nodes[dom_id], self.layout_wm_of(dom_id));
            style.set_percent_basis(self.orthogonal_percent_basis_of(dom_id));
            style.legend_band = self.fieldset_frame(dom_id).map(|frame| frame.band);
            style
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let mut style = self.doc.layout_style_of(self.node_from_id(node_id));
            style.legend_band = self
                .fieldset_frame(dom_node_id(node_id))
                .map(|frame| frame.band);
            style
        }
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        *self.node_from_id_mut(node_id).unrounded_layout_mut() = *layout;
    }

    fn resolve_calc_value(&self, calc_ptr: taffy::style::CalcHandle, parent_size: f32) -> f32 {
        resolve_calc_value(calc_ptr, parent_size)
    }

    #[inline(always)]
    fn compute_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
    ) -> taffy::LayoutOutput {
        let inputs = self.with_basis_of_height(node_id, inputs); // acrender
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            tree.compute_child_layout_internal(node_id, inputs, None)
        })
    }
}

impl LayoutContainingBlock for LayoutPassState<'_> {
    type OofItemStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    fn get_oof_item_style(&self, node_id: NodeId) -> Self::OofItemStyle<'_> {
        self.child_layout_style(self.node_from_id(node_id))
    }

    fn clear_hoisted_children(&mut self, node_id: NodeId) {
        let containing_block = dom_node_id(node_id);
        let mut hoisted = self.node_from_id(node_id).hoisted_children.borrow_mut();
        for &hoisted_id in hoisted.iter() {
            // A box which has since been claimed by another containing block
            // must keep pointing at that one.
            if let Some(node) = self.nodes.get(hoisted_id) {
                if node.oof_containing_block.get() == Some(containing_block) {
                    node.oof_containing_block.set(None);
                }
            }
        }
        hoisted.clear();
    }

    fn add_hoisted_children(&mut self, node_id: NodeId, hoisted: &[NodeId]) {
        let containing_block = dom_node_id(node_id);
        let node = self.node_from_id(node_id);
        node.hoisted_children
            .borrow_mut()
            .extend(hoisted.iter().copied().map(dom_node_id));
        for &hoisted_id in hoisted {
            self.node_from_id(hoisted_id)
                .oof_containing_block
                .set(Some(containing_block));
        }
    }

    fn get_detailed_layout_info(&self, node_id: NodeId) -> &DetailedLayoutInfo<String> {
        self.node_from_id(node_id)
            .element_data()
            .map(|element| &element.detailed_layout_info)
            .unwrap_or(&DetailedLayoutInfo::None)
    }
}

impl taffy::CacheTree for LayoutPassState<'_> {
    #[inline]
    fn cache_get(
        &self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
    ) -> Option<taffy::LayoutOutput> {
        let data = self.node_from_id(node_id).try_layout_data()?;
        // acrender: see `LayoutData::disturbed`
        if data.disturbed && inputs.run_mode == RunMode::PerformLayout {
            return None;
        }
        data.cache.get(inputs)
    }

    #[inline]
    fn cache_store(
        &mut self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
        layout_output: taffy::LayoutOutput,
    ) {
        let data = self.node_from_id_mut(node_id).layout_data_mut();
        if inputs.run_mode == RunMode::PerformLayout {
            data.disturbed = false; // acrender
        }
        data.cache.store(inputs, layout_output);
    }

    #[inline]
    fn cache_clear(&mut self, node_id: NodeId) {
        self.node_from_id_mut(node_id).clear_layout_cache();
    }
}

impl taffy::LayoutBlockContainer for LayoutPassState<'_> {
    type BlockContainerStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    type BlockItemStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    fn get_block_container_style(&self, node_id: NodeId) -> Self::BlockContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_block_child_style(&self, child_node_id: NodeId) -> Self::BlockItemStyle<'_> {
        self.child_layout_style(self.node_from_id(child_node_id))
    }

    #[inline(always)]
    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        let inputs = self.with_basis_of_height(node_id, inputs); // acrender
        compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            tree.compute_child_layout_internal(node_id, inputs, block_ctx)
        })
    }
}

impl taffy::LayoutFlexboxContainer for LayoutPassState<'_> {
    type FlexboxContainerStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    type FlexboxItemStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    fn get_flexbox_container_style(&self, node_id: NodeId) -> Self::FlexboxContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_flexbox_child_style(&self, child_node_id: NodeId) -> Self::FlexboxItemStyle<'_> {
        self.child_layout_style(self.node_from_id(child_node_id))
    }
}

impl taffy::LayoutGridContainer for LayoutPassState<'_> {
    type GridContainerStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    type GridItemStyle<'a>
        = taffy_style::LayoutStyle<'a>
    where
        Self: 'a;

    fn get_grid_container_style(&self, node_id: NodeId) -> Self::GridContainerStyle<'_> {
        self.get_core_container_style(node_id)
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        self.child_layout_style(self.node_from_id(child_node_id))
    }

    fn set_detailed_grid_info(
        &mut self,
        node_id: NodeId,
        detailed_grid_info: taffy::DetailedGridInfo<String>,
    ) {
        let node = self.node_from_id_mut(node_id);
        if let Some(element) = node.element_data_mut() {
            element.detailed_layout_info = DetailedLayoutInfo::Grid(Box::new(detailed_grid_info));
        }
    }
}

impl RoundTree for LayoutPassState<'_> {
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        *self.node_from_id(node_id).unrounded_layout()
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        *self.node_from_id_mut(node_id).final_layout_mut() = *layout;
        // acrender: rounding visits every box, so this lists the sticky ones; a table's rows and
        // row groups are not among the boxes it visits in every build, so the table lists them
        let id = dom_node_id(node_id);
        let is_sticky = |node: &Node| node.taffy_position() == taffy::Position::Sticky;
        let node = &self.nodes[id];
        let mut sticky: Vec<crate::NodeId> = Vec::new();
        if is_sticky(node) {
            sticky.push(id);
        }
        if let Some(SpecialElementData::TableRoot(table)) =
            node.element_data().map(|element| &element.special_data)
        {
            sticky.extend(
                table
                    .parts()
                    .filter(|part| self.nodes.get(*part).is_some_and(is_sticky)),
            );
        }
        self.doc.sticky_nodes.extend(sticky);
    }

    fn is_out_of_flow(&self, node_id: NodeId) -> bool {
        self.node_from_id(node_id)
            .out_of_flow
            .load(core::sync::atomic::Ordering::Relaxed)
    }

    fn hoisted_child_count(&self, node_id: NodeId) -> usize {
        // acrender: a box claimed by another containing block, then removed, is scrubbed from that one
        // only; a containing block that was not laid out again still lists it (closing CodeMirror)
        let mut hoisted = self.node_from_id(node_id).hoisted_children.borrow_mut();
        hoisted.retain(|id| self.nodes.contains_key(*id));
        hoisted.len()
    }

    fn get_hoisted_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        taffy_node_id(self.node_from_id(node_id).hoisted_children.borrow()[index])
    }
}

// pub struct ChildIter<'a>(std::slice::Iter<'a, usize>);
// impl<'a> Iterator for ChildIter<'a> {
//     type Item = NodeId;
//     fn next(&mut self) -> Option<Self::Item> {
//         self.0.next().copied().map(NodeId::from)
//     }
// }

pub struct RefCellChildIter<'a> {
    items: Ref<'a, [crate::NodeId]>,
    idx: usize,
    /// acrender: a child left out (a fieldset's rendered legend)
    skip: Option<crate::NodeId>,
}
impl<'a> RefCellChildIter<'a> {
    fn new(items: Ref<'a, [crate::NodeId]>) -> RefCellChildIter<'a> {
        RefCellChildIter {
            items,
            idx: 0,
            skip: None,
        }
    }
}

impl Iterator for RefCellChildIter<'_> {
    type Item = NodeId;
    fn next(&mut self) -> Option<Self::Item> {
        loop {
            let id = *self.items.get(self.idx)?;
            self.idx += 1;
            if Some(id) != self.skip {
                return Some(taffy_node_id(id));
            }
        }
    }
}

/// acrender: the room a `<textarea>` keeps beside its text for a scrollbar when it may scroll in
/// its block direction (Chrome's `TextAreaIntrinsicInlineSize`, which counts its theme's
/// scrollbar thickness even where scrollbars overlay the content) (CSS px)
fn textarea_scrollbar_gutter(node: &Node) -> f32 {
    use acss::properties::keywords::{Overflow, ScrollbarWidth};
    // acrender: Chrome's macOS scrollbar theme is 16px thick (thin 14px); Aura's is 15px (thin
    // 2/3 of it)
    const THICKNESS: [f32; 2] = if cfg!(target_os = "macos") {
        [16.0, 14.0]
    } else {
        [15.0, 10.0]
    };
    let Some(style) = node.style() else {
        return 0.0;
    };
    let g = &style.groups;
    let overflow = node.used_overflow();
    let block_overflow = match node.writing_mode().is_vertical() {
        true => overflow.x,
        false => overflow.y,
    };
    // acrender: Chrome computes a textarea's `visible` overflow as `auto`
    if !matches!(
        block_overflow,
        Overflow::Visible | Overflow::Auto | Overflow::Scroll
    ) {
        return 0.0;
    }
    let thickness = match *g.scrollbar_width() {
        ScrollbarWidth::None => return 0.0,
        ScrollbarWidth::Thin => THICKNESS[1],
        _ => THICKNESS[0],
    };
    thickness * style.effective_zoom()
}

/// acrender: the first baseline of a text field or a drop-down box: that of the first line of `text`,
/// drawn vertically centred in the content box as paint draws it (a field never above the content
/// box's top, `clamp`), in the box's coordinates (CSS px)
fn centred_baseline(
    text: &parley::Layout<crate::node::TextBrush>,
    scale: f32,
    height: f32,
    edges: taffy::Rect<f32>,
    clamp: bool,
) -> Option<f32> {
    let line = text.lines().next()?;
    let content = height - edges.top - edges.bottom;
    let offset = (content - text.height() / scale) / 2.0;
    let offset = if clamp { offset.max(0.0) } else { offset };
    Some(edges.top + offset + line.metrics().baseline / scale)
}

#[cfg(test)]
mod form_control_tests {
    use markup5ever::local_name;

    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

    fn load(html: &str) -> BaseDocument {
        load_at(html, 1.0)
    }

    fn load_at(html: &str, scale: f32) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, scale, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.get_element_by_id(name).unwrap()
    }

    fn rect(doc: &BaseDocument, name: &str) -> (f32, f32, f32, f32) {
        let node = &doc.nodes[by_id(doc, name)];
        let point = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        (point.x, point.y, size.width, size.height)
    }

    fn content_width(doc: &BaseDocument, name: &str) -> f32 {
        doc.nodes[by_id(doc, name)]
            .final_layout()
            .content_box_width()
    }

    fn text_baseline(doc: &BaseDocument, name: &str) -> f32 {
        let node = &doc.nodes[by_id(doc, name)];
        let element = node.element_data().unwrap();
        let layout = match element.select_data() {
            Some(select) => {
                &select.items[select
                    .shown
                    .or_else(|| select.options().next().map(|(i, _)| i))
                    .unwrap()]
                .layout
            }
            None => element
                .text_input_data()
                .unwrap()
                .editor
                .try_layout()
                .unwrap(),
        };
        let l = node.final_layout();
        let content =
            l.size.height - l.padding.top - l.padding.bottom - l.border.top - l.border.bottom;
        let top = node.absolute_position(0.0, 0.0).y + l.border.top + l.padding.top;
        top + (content - layout.height()) / 2.0 + layout.lines().next().unwrap().metrics().baseline
    }

    #[test]
    fn text_fields_and_drop_downs_sit_on_the_line_s_baseline() {
        let doc = load(
            "<style>body { margin: 0; font: 16px sans-serif; line-height: 20px } #m { display: inline-block; width: 0; height: 0 }</style>\
             <div><span id=m></span>Tags <input id=i value=tag> <select id=s><option>text/plain</option></select> <button id=b>add</button></div>\
             <div style='font-size: 30px; line-height: 60px'><span id=m2 class=m style='display: inline-block'></span>Big <input id=i2 value=v></div>",
        );
        let baseline = rect(&doc, "m").1;
        for field in ["i", "s"] {
            let (_, y, _, h) = rect(&doc, field);
            assert!(
                y + h > baseline + 1.0,
                "{field} hangs below the baseline, not on it: {:?} vs {baseline}",
                rect(&doc, field)
            );
            let text = text_baseline(&doc, field);
            assert!(
                (text - baseline).abs() < 0.5,
                "{field}'s text sits on the line's baseline: {text} vs {baseline}"
            );
        }
        let (input, select) = (rect(&doc, "i"), rect(&doc, "s"));
        assert!(
            (input.1 + input.3 / 2.0 - (select.1 + select.3 / 2.0)).abs() < 2.0,
            "{input:?} {select:?}"
        );
        let big = rect(&doc, "m2").1;
        assert!(
            (text_baseline(&doc, "i2") - big).abs() < 0.5,
            "{} vs {big}",
            text_baseline(&doc, "i2")
        );
    }

    /// acrender: a text field is `size` average characters wide plus what its font's widest
    /// character adds, as in Chrome (`TextFieldIntrinsicInlineSize`), whatever room its parent
    /// leaves. Go Mono at 16px: every advance is 9.60px, which Blink rounds up to a 10px average;
    /// on macOS (the width of "x") the field widens by the rounded ascent (15px) less that,
    /// elsewhere (the OS/2 average) by the rounded bounding box (10px) less it, nothing
    #[test]
    fn a_text_field_is_as_wide_as_its_size_in_average_characters_whatever_the_room() {
        let average = 10.0;
        let (twenty, five) = if cfg!(target_os = "macos") {
            (205.0, 55.0)
        } else {
            (200.0, 50.0)
        };
        let doc = load(
            "<style>body { margin: 0; font: 16px sans-serif } input { font: 16px monospace; padding: 0; border: 0 }</style>\
             <div style='width: 1000px'><input id=wide></div>\
             <div style='width: 50px'><input id=narrow></div>\
             <input id=five size=5> <input id=zero size=0> <input id=bad size=x>\
             <input id=number type=number> <input id=upper type=TEXT> <input id=unknown type=bogus>\
             <input id=courier style='font-family: Courier, monospace'>",
        );
        let input = doc.nodes[by_id(&doc, "wide")]
            .element_data()
            .unwrap()
            .text_input_data()
            .unwrap();
        assert!(
            (input.char_width - average).abs() < 1e-3,
            "{}",
            input.char_width
        );
        assert_eq!(
            content_width(&doc, "wide"),
            twenty,
            "not the 300px it used to take"
        );
        assert_eq!(
            content_width(&doc, "narrow"),
            twenty,
            "a narrow parent does not squeeze it"
        );
        assert_eq!(content_width(&doc, "five"), five);
        for default in ["zero", "bad", "number", "upper", "unknown"] {
            assert_eq!(content_width(&doc, default), twenty, "{default}");
        }
        assert_eq!(
            content_width(&doc, "courier"),
            (20.0_f32 * 16.0 * 1229.0 / 2048.0).ceil(),
            "Blink distrusts Courier's average: twenty zeros, 1229/2048em each"
        );
        let number = &doc.nodes[by_id(&doc, "number")];
        assert!(
            number.final_layout().size.height > 10.0,
            "a number field is laid out as a text field"
        );
        assert_eq!(number.attr(local_name!("type")), Some("number"));
    }

    fn content_height(doc: &BaseDocument, name: &str) -> f32 {
        doc.nodes[by_id(doc, name)]
            .final_layout()
            .content_box_height()
    }

    /// acrender: Chrome's native check box, radio button, slider and colour well: their theme
    /// boxes (13x13, 13x13, 129x16, 50x27), the first three on the baseline by their border box's
    /// bottom with their bottom margin below it, the colour well by its swatch's bottom (4px
    /// above its content box's), as Chrome 159 lays them out
    #[test]
    fn native_widgets_take_chrome_s_boxes_and_baselines() {
        let doc = load(
            "<style>body { margin: 0; font: 16px sans-serif } .m { display: inline-block; width: 0; height: 0 }</style>\
             <div><span class=m id=mc></span><input type=checkbox id=c></div>\
             <div><span class=m id=mr></span><input type=RADIO id=r></div>\
             <div><span class=m id=mg></span><input type=range id=g></div>\
             <div><span class=m id=mk></span><input type=color id=k></div>",
        );
        for (marker, widget, size, baseline) in [
            ("mc", "c", (13.0, 13.0), 13.0),
            ("mr", "r", (13.0, 13.0), 13.0),
            ("mg", "g", (129.0, 16.0), 16.0),
            ("mk", "k", (50.0, 27.0), 21.0),
        ] {
            let (_, y, w, h) = rect(&doc, widget);
            assert_eq!((w, h), size, "{widget}'s box");
            assert_eq!(rect(&doc, marker).1 - y, baseline, "{widget}'s baseline");
        }
    }

    /// acrender: an input's `type` is matched without case: an upper-case check box or radio
    /// button is checked by `checked` and draws its state
    #[test]
    fn check_box_types_match_without_case() {
        let doc = load("<input type=CHECKBOX checked id=c><input type=Radio checked id=r>");
        for name in ["c", "r"] {
            let element = doc.nodes[by_id(&doc, name)].element_data().unwrap();
            assert_eq!(element.checkbox_input_checked(), Some(true), "{name}");
            let (_, _, width, height) = rect(&doc, name);
            assert_eq!((width, height), (13.0, 13.0), "{name}");
        }
    }

    /// acrender: a submit or reset button without a `value` shows Chrome's default label, which
    /// follows the `value` and `type` attributes; an empty label still keeps the button a line
    /// tall (Chrome's `-internal-empty-line-height: fabricated`), its baseline on that line. An
    /// empty `<button>` has no line and sits on its content box's bottom
    #[test]
    fn button_inputs_show_default_labels_and_keep_a_line() {
        use markup5ever::{QualName, ns};
        let mut doc = load(
            "<style>body { margin: 0; font: 16px sans-serif } input { font: 16px monospace }\
             .m { display: inline-block; width: 0; height: 0 }</style>\
             <div><input type=submit id=s> <input type=RESET id=r> <input type=button id=b></div>\
             <div><span class=m id=m></span><input type=submit value='' id=e> <input type=submit value=Go id=g></div>\
             <div><span class=m id=m2></span><button id=eb></button></div>",
        );
        let label = |doc: &BaseDocument, name: &str| {
            let node = &doc.nodes[by_id(doc, name)];
            assert!(node.children.is_empty(), "the label is no node of the tree");
            node.before().map(|label| doc.nodes[label].text_content())
        };
        assert_eq!(label(&doc, "s"), Some("Submit".to_string()));
        assert_eq!(label(&doc, "r"), Some("Reset".to_string()));
        assert_eq!(label(&doc, "b"), Some(String::new()));
        assert_eq!(label(&doc, "e"), Some(String::new()));
        let line = content_height(&doc, "g");
        assert!(line > 10.0, "{line}");
        for empty in ["b", "e"] {
            assert_eq!(content_height(&doc, empty), line, "{empty} keeps a line");
        }
        let (_, ey, _, _) = rect(&doc, "e");
        let (_, gy, _, _) = rect(&doc, "g");
        assert_eq!(
            ey, gy,
            "the empty button sits on the baseline as a labelled one does"
        );
        assert!(
            rect(&doc, "m").1 < ey + rect(&doc, "e").3,
            "its baseline is inside it"
        );
        assert_eq!(
            rect(&doc, "m2").1 - rect(&doc, "eb").1,
            3.0,
            "an empty <button> sits on its content box's bottom (2px border, 1px padding)"
        );

        let s = by_id(&doc, "s");
        let attr = |name| QualName::new(None, ns!(), name);
        let mut mutator = doc.mutate();
        mutator.set_attribute(s, attr(local_name!("value")), "Save");
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(label(&doc, "s"), Some("Save".to_string()));
        let mut mutator = doc.mutate();
        mutator.clear_attribute(s, attr(local_name!("value")));
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(label(&doc, "s"), Some("Submit".to_string()));
        let mut mutator = doc.mutate();
        mutator.set_attribute(s, attr(local_name!("type")), "text");
        drop(mutator);
        doc.resolve(0.0);
        assert_eq!(label(&doc, "s"), None, "a text field has no label");
    }

    /// acrender: a file input's button and label are boxes, not nodes: nothing of them in the
    /// tree or to selectors, the button styled by `::file-selector-button` only
    #[test]
    fn a_file_inputs_button_and_label_are_boxes_of_its_own() {
        use markup5ever::{QualName, ns};
        let mut doc = load(
            "<style>body { margin: 0 } button { width: 300px } input::before { content: 'no' }\
             #b::file-selector-button { width: 90px; color: red } #b.on::file-selector-button { width: 120px }\
             </style><div><input type=FILE id=a></div><div><input type=file id=b></div>\
             <div><input type=file id=c style='display: flex; font: bold 14px serif'></div>",
        );
        let part = |doc: &BaseDocument, name: &str, before: bool| {
            let node = &doc.nodes[by_id(doc, name)];
            assert!(node.children.is_empty(), "{name}: no node of the tree");
            let part = match before {
                true => node.before(),
                false => node.after(),
            };
            part.unwrap_or_else(|| panic!("{name}: no part"))
        };
        for name in ["a", "b", "c"] {
            let button = part(&doc, name, true);
            assert_eq!(doc.nodes[button].text_content(), "Browse");
            assert_eq!(
                doc.nodes[part(&doc, name, false)].text_content(),
                "No File Selected"
            );
            let input = &doc.nodes[by_id(&doc, name)];
            assert_eq!(
                doc.nodes[button].file_button_of().map(|n| n.id),
                Some(input.id)
            );
            // the button and the text beside it are on one line
            let line = input.final_layout().size.height;
            assert!(line < 30.0, "{name}: {line}");
        }
        assert_eq!(doc.query_selector_all("button, label").unwrap().len(), 0);
        let width = |doc: &BaseDocument, name| {
            let button = part(doc, name, true);
            doc.nodes[button].final_layout().size.width
        };
        assert!(width(&doc, "a") < 90.0, "a `button` rule is not for it");
        assert_eq!(width(&doc, "b"), 90.0);
        let b = by_id(&doc, "b");
        let color = doc.resolved_style_value(part(&doc, "b", true), "color");
        assert_eq!(color, "rgb(255, 0, 0)");
        let font = |property| doc.resolved_style_value(part(&doc, "c", true), property);
        assert_eq!(
            (font("font-size"), font("font-weight")),
            ("14px".into(), "400".into()),
            "of its input's font only the size, as in Chrome"
        );

        let attr = |name| QualName::new(None, ns!(), name);
        doc.mutate()
            .set_attribute(b, attr(local_name!("class")), "on");
        doc.resolve(0.0);
        assert_eq!(width(&doc, "b"), 120.0, "restyled with its input");

        doc.mutate()
            .set_attribute(b, attr(local_name!("type")), "checkbox");
        doc.resolve(0.0);
        let input = &doc.nodes[b];
        assert!(input.after().is_none(), "no parts in another control");
        doc.mutate()
            .set_attribute(b, attr(local_name!("type")), "submit");
        doc.resolve(0.0);
        doc.mutate()
            .set_attribute(b, attr(local_name!("type")), "file");
        doc.resolve(0.0);
        assert_eq!(width(&doc, "b"), 120.0);
    }

    /// acrender: a textarea is `cols` average characters wide plus the scrollbar Chrome keeps
    /// room for while it may scroll (`overflow: visible` counts as `auto`), and `rows` lines of
    /// its font tall (Go Mono at 16px: a 10px average, an 18px line)
    #[test]
    fn a_textarea_is_cols_wide_plus_a_scrollbar_and_rows_tall() {
        let doc = load(
            "<style>body { margin: 0 } textarea { font: 16px monospace; padding: 0; border: 0 }</style>\
             <textarea id=a cols=10 rows=3></textarea><textarea id=h cols=10 style='overflow: hidden'></textarea>\
             <textarea id=n cols=10 style='scrollbar-width: none'></textarea>",
        );
        let gutter = if cfg!(target_os = "macos") {
            16.0
        } else {
            15.0
        };
        assert_eq!(content_width(&doc, "a"), 100.0 + gutter);
        assert_eq!(content_width(&doc, "h"), 100.0);
        assert_eq!(content_width(&doc, "n"), 100.0);
        assert_eq!(content_height(&doc, "a"), 54.0);
        assert_eq!(content_height(&doc, "h"), 36.0, "two rows by default");
    }

    /// acrender: a drop-down box is its widest label rounded up plus Chrome's internal padding
    /// (4px before, its arrow after: 12px on macOS, 16px elsewhere; 1px above and below its
    /// font's height), none without a native appearance; a list box's options pad their labels
    /// 2px a side and are each at least 1.2em plus 1px tall; an empty list box has no padding and
    /// rows of its font's height plus 1px
    #[test]
    fn selects_keep_chrome_s_internal_padding() {
        let doc = load(
            "<style>body { margin: 0 } select { font: 16px monospace; padding: 0; border: 0 }</style>\
             <select id=d><option>abc</option></select>\
             <select id=n style='appearance: none'><option>abc</option></select>\
             <select id=l size=3><option>abc</option></select>\
             <select id=e size=3></select>",
        );
        let label = 3.0_f32 * 16.0 * 1229.0 / 2048.0;
        let arrow = if cfg!(target_os = "macos") {
            12.0
        } else {
            16.0
        };
        assert_eq!(content_width(&doc, "d"), label.ceil() + 4.0 + arrow);
        assert_eq!(content_height(&doc, "d"), 18.0 + 2.0);
        assert_eq!(content_width(&doc, "n"), label.ceil());
        assert_eq!(content_height(&doc, "n"), 18.0);
        let size = doc.nodes[by_id(&doc, "l")].unrounded_layout().size;
        let (width, height) = (size.width, size.height);
        assert!(
            (width - (label + 4.0)).abs() < 1e-3,
            "a fractional {width} (unrounded, borderless) vs {label} + 4"
        );
        assert!(
            (height - 3.0 * (1228.0 / 64.0 + 1.0)).abs() < 1e-3,
            "{height}: three rows"
        );
        let size = doc.nodes[by_id(&doc, "e")].unrounded_layout().size;
        assert_eq!(
            (size.width, size.height),
            (0.0, 3.0 * (18.0 + 1.0)),
            "an empty list box: no padding, three default rows"
        );
    }

    /// acrender: as in Chrome and Firefox, a search field's width is its border box's, a text
    /// field's its content box's
    #[test]
    fn a_search_field_is_sized_by_its_border_box() {
        let doc = load(
            "<style>body { margin: 0 } input { width: 40px }</style>\
             <input id=s type=search><input id=t>",
        );
        let border_box = |name: &str| doc.nodes[by_id(&doc, name)].final_layout().size.width;
        assert_eq!(border_box("s"), 40.0);
        assert_eq!(border_box("t"), 40.0 + 2.0 * (2.0 + 2.0));
    }

    /// acrender: a list box's row is its options' `min-block-size: 1.2em` cut down to Blink's
    /// `LayoutUnit` of device pixels, plus 1px: Chrome 159 at a real device scale of 1 and 2 lays
    /// out 16px options 20.1875px and 20.1953125px tall, not 20.2px
    #[test]
    fn list_box_rows_are_whole_layout_units_of_device_pixels() {
        let html = "<style>body { margin: 0 } select { font: 16px/20px monospace; margin: 0 }</style>\
             <select id=l size=2><option>a</option><option>b</option><option>c</option></select>";
        for (scale, row) in [(1.0, 1228.0 / 64.0 + 1.0), (2.0, 2457.0 / 128.0 + 1.0)] {
            let doc = load_at(html, scale);
            let height = doc.nodes[by_id(&doc, "l")].unrounded_layout().size.height;
            let content = height - 2.0;
            assert!(
                (content - 2.0 * row).abs() < 1e-4,
                "at {scale}x: {content} vs two rows of {row}"
            );
        }
    }

    /// acrender: a shrink-to-fit box is as wide as its text rounded up to Blink's `LayoutUnit`
    /// (1/64px), not to a whole device pixel: a 65.41px button is not 65.5px wide at 2x
    #[test]
    fn a_shrink_to_fit_width_rounds_up_to_a_layout_unit_not_a_device_pixel() {
        let html = "<style>body { margin: 0; font: 15.1px monospace } span { display: inline-block }</style>\
             <span id=s>000</span>";
        for scale in [1.0, 2.0] {
            let doc = load_at(html, scale);
            let zero: f32 = 15.1 * 1229.0 / 2048.0;
            let text = 3.0 * zero;
            let expected = (text * 64.0).ceil() / 64.0;
            assert!(
                expected.fract() * scale % 1.0 != 0.0,
                "{text} must not sit on a device pixel"
            );
            let width = doc.nodes[by_id(&doc, "s")].unrounded_layout().size.width;
            assert!(
                (width - expected).abs() < 1e-3,
                "at {scale}x: {width} vs {expected} (text {text})"
            );
        }
    }

    fn line_starts(doc: &BaseDocument, name: &str) -> Vec<usize> {
        let node = &doc.nodes[by_id(doc, name)];
        let text = node
            .element_data()
            .unwrap()
            .inline_layout_data
            .as_deref()
            .unwrap();
        text.layout
            .lines()
            .map(|line| line.text_range().start)
            .collect()
    }

    /// acrender: a paragraph can be made to start a line at an offset into its text (where print
    /// resumes it on a page of another width), the lines after it wrapping from there; a start
    /// that already begins a line changes nothing, and lifting the starts gives the lines back
    #[test]
    fn a_line_can_be_made_to_start_at_an_offset() {
        let html = "<style>body { margin: 0; font: 16px monospace } p { width: 100px; margin: 0 }</style>\
             <p id=p>aaaa bbbb cccc dddd eeee ffff gggg</p>\
             <p id=f><span style='float: left; width: 10px; height: 10px'></span>aaaa bbbb cccc dddd eeee ffff gggg</p>\
             <p id=g>aaaa bbbb cccc dddd eeee<span style='float: left; width: 10px; height: 10px'></span> ffff gggg</p>\
             <div id=a style='width: 100px'>aaaa bbbb cccc dddd eeee ffff gggg<div>block</div></div>";
        let mut doc = load(html);
        let natural = line_starts(&doc, "p");
        assert_eq!(
            natural,
            [0, 10, 20, 30],
            "ten 0.6em characters to a 100px line"
        );
        let height = |doc: &BaseDocument| doc.nodes[by_id(doc, "p")].final_layout().size.height;
        let lines = height(&doc) / 4.0;

        let p = by_id(&doc, "p");
        doc.set_line_starts(p, vec![15]);
        doc.resolve(0.0);
        assert_eq!(
            line_starts(&doc, "p"),
            [0, 10, 15, 25],
            "the line holding 15 ends there"
        );
        assert_eq!(height(&doc), lines * 4.0);

        doc.set_line_starts(p, vec![30, 15]);
        doc.resolve(0.0);
        assert_eq!(
            line_starts(&doc, "p"),
            [0, 10, 15, 25, 30],
            "one start after another"
        );
        assert_eq!(
            height(&doc),
            lines * 5.0,
            "the paragraph grows by its lines"
        );

        doc.set_line_starts(p, vec![12]);
        doc.resolve(0.0);
        assert_eq!(line_starts(&doc, "p"), [0, 10, 12, 20, 30], "inside a word");

        doc.set_line_starts(p, vec![10, 0, 34, 999]);
        doc.resolve(0.0);
        assert_eq!(
            line_starts(&doc, "p"),
            natural,
            "starts of lines, ends and offsets past the text"
        );

        doc.set_line_starts(p, Vec::new());
        doc.resolve(0.0);
        assert_eq!(line_starts(&doc, "p"), natural);

        let f = by_id(&doc, "f");
        let natural = line_starts(&doc, "f");
        let start = natural[1] + 5;
        doc.set_line_starts(f, vec![start]);
        doc.resolve(0.0);
        assert!(
            line_starts(&doc, "f").contains(&start),
            "a float before the start: {:?}",
            line_starts(&doc, "f")
        );

        let g = by_id(&doc, "g");
        let natural = line_starts(&doc, "g");
        doc.set_line_starts(g, vec![natural[1] + 5]);
        doc.resolve(0.0);
        assert_eq!(line_starts(&doc, "g"), natural, "a float after the start");

        let anonymous = doc.nodes[by_id(&doc, "a")]
            .layout_children
            .borrow()
            .as_ref()
            .unwrap()[0];
        assert!(doc.nodes[anonymous].is_anonymous());
        doc.set_line_starts(anonymous, vec![15]);
        doc.resolve(0.0);
        let text = doc.nodes[anonymous]
            .element_data()
            .unwrap()
            .inline_layout_data
            .as_deref();
        let starts: Vec<usize> = text
            .unwrap()
            .layout
            .lines()
            .map(|l| l.text_range().start)
            .collect();
        assert_eq!(starts, [0, 10, 15, 25], "an anonymous block's lines");
    }
}

/// acrender: size containment against Chrome 159 (`size_contained_inputs`)
#[cfg(test)]
mod size_containment_tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig};

    fn sizes(html: &str, boxes: &[(&str, f64, f64, bool)]) {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        for &(id, width, height, applies) in boxes {
            if !applies {
                continue;
            }
            let node = doc
                .nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(id))
                .map(|(k, _)| k)
                .unwrap();
            let rect = doc.get_client_bounding_rect(node).unwrap();
            assert_eq!((rect.width, rect.height), (width, height), "{id}");
        }
    }

    /// A 2px padded, 1px bordered box around a 40x30 child, as Chrome 159 sizes it on the same
    /// pages headless: `contain: size` and `strict` (and a size `container-type`) size it as if
    /// empty in both axes, `inline-size` in its inline axis only, `content` not at all; a style
    /// size, min and max sizes, `contain-intrinsic-size`, zoom and stretching still apply. The
    /// float needs the `floats` feature and the vertical boxes `writing-mode`
    #[test]
    fn size_contained_boxes_are_sized_as_if_empty_as_in_chrome() {
        let floats = cfg!(feature = "floats");
        let vertical = cfg!(feature = "writing-mode");
        sizes(
            "<style>body { margin: 0; font: 10px sans-serif } .k { width: 40px; height: 30px; background: #888 } .p { padding: 2px; border: 1px solid }</style><div id=s1 class=p style=\"contain: size\"><div class=k></div></div><div id=s2 class=p style=\"contain: strict\"><div class=k></div></div><div id=s3 class=p style=\"contain: content\"><div class=k></div></div><div id=s4 class=p style=\"contain: size; display: inline-block\"><div class=k></div></div><div id=s5 class=p style=\"contain: inline-size; display: inline-block\"><div class=k></div></div><div id=s6 class=p style=\"contain: size; position: absolute; top: 300px\"><div class=k></div></div><div id=s7 class=p style=\"contain: size; height: 20px\"><div class=k></div></div><div id=s8 class=p style=\"contain: size; contain-intrinsic-size: 33px 22px; display: inline-block\"><div class=k></div></div><div id=s9 class=p style=\"contain: size; display: flex\"><div class=k></div></div><div id=s10 class=p style=\"contain: size; float: left\"><div class=k></div></div><div style=\"clear: both\"></div><div id=s11 class=p style=\"container-type: size\"><div class=k></div></div><div id=s12 class=p style=\"contain: size; display: grid\"><div class=k></div></div><div id=s13 class=p style=\"contain: size; min-height: 10px\"><div class=k></div></div>",
            &[
                ("s1", 800.0, 6.0, true),
                ("s2", 800.0, 6.0, true),
                ("s3", 800.0, 36.0, true),
                ("s4", 6.0, 6.0, true),
                ("s5", 6.0, 36.0, true),
                ("s6", 6.0, 6.0, true),
                ("s7", 800.0, 26.0, true),
                ("s8", 39.0, 28.0, true),
                ("s9", 800.0, 6.0, true),
                ("s10", 6.0, 6.0, floats),
                ("s11", 800.0, 6.0, true),
                ("s12", 800.0, 6.0, true),
                ("s13", 800.0, 16.0, true),
            ],
        );
        sizes(
            "<style>body { margin: 0; font: 10px sans-serif } .k { width: 40px; height: 30px; background: #888 } .p { padding: 2px; border: 1px solid }</style><div id=v1 class=p style=\"writing-mode: vertical-rl; contain: inline-size; display: inline-block\"><div class=k></div></div><div id=v2 class=p style=\"writing-mode: vertical-rl; contain: size; contain-intrinsic-size: 33px 22px; display: inline-block\"><div class=k></div></div><div id=z1 class=p style=\"zoom: 2; contain: size; contain-intrinsic-size: 10px 5px; display: inline-block\"><div class=k></div></div><div style=\"display: flex; align-items: stretch\"><div id=f1 class=p style=\"contain: size\"><div class=k></div></div><div id=f2 style=\"height: 20px; width: 5px\"></div></div><div style=\"position: relative; height: 50px\"><div id=a1 class=p style=\"contain: size; position: absolute; left: 0; right: 100px\"><div class=k></div></div></div><div id=m1 class=p style=\"contain: size; max-height: 3px; min-width: 9px; display: inline-block; box-sizing: border-box\"><div class=k></div></div><div id=g1 style=\"display: grid; grid-template-columns: auto 1fr\"><div id=g1a class=p style=\"contain: inline-size\"><div class=k></div></div><div>x</div></div>",
            &[
                ("v1", 46.0, 6.0, vertical),
                ("v2", 39.0, 28.0, vertical),
                ("z1", 32.0, 22.0, true),
                ("f1", 6.0, 20.0, true),
                ("a1", 700.0, 6.0, true),
                ("m1", 9.0, 6.0, true),
                ("g1a", 6.0, 36.0, true),
            ],
        );
    }
}
