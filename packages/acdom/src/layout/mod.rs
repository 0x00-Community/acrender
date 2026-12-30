//! Enable the dom to lay itself out using taffy
//!
//! In servo, style and layout happen together during traversal
//! However, in Blitz, we do a style pass then a layout pass.
//! This is slower, yes, but happens fast enough that it's not a huge issue.

use crate::node::{NodeData, SpecialElementData};
use crate::{document::BaseDocument, dom_node_id, node::Node, taffy_node_id};
use markup5ever::local_name;
use std::cell::Ref;
use std::ops::{Deref, DerefMut};
use taffy::{
    BlockContext, CoreStyle as _, DetailedLayoutInfo, LayoutContainingBlock, LayoutPartialTree,
    MaybeMath as _, MaybeResolve as _, NodeId, ResolveOrZero, RoundTree, RunMode,
    TraversePartialTree, TraverseTree, compute_block_layout, compute_cached_layout,
    compute_leaf_layout, compute_oof_layout, prelude::*,
};

pub(crate) mod anchored; // acrender
mod box_children; // acrender
mod calc_size; // acrender
pub(crate) mod caption; // acrender
pub(crate) mod clamp; // acrender
pub(crate) mod collapsed_borders; // acrender
mod collapsed_tracks; // acrender
pub(crate) mod columns; // acrender
pub(crate) mod construct;
pub(crate) mod content_image; // acrender
pub(crate) mod damage;
pub(crate) mod decoration; // acrender
pub mod display; // acrender
pub(crate) mod editable; // acrender
pub(crate) mod fieldset;
pub(crate) mod first_letter; // acrender
pub(crate) mod first_line; // acrender
pub(crate) mod flex; // acrender
pub(crate) mod gaps; // acrender
pub(crate) mod ink; // acrender
pub(crate) mod inline;
pub(crate) mod lanes;
mod last_baseline; // acrender
mod level; // acrender
pub(crate) mod limits; // acrender
pub(crate) mod list;
pub mod multicol; // acrender
pub(crate) mod offset; // acrender
pub(crate) mod overflow;
pub(crate) mod paint_tree;
pub(crate) mod part_layers; // acrender
mod ratio; // acrender
pub(crate) mod reach;
mod reading; // acrender
pub(crate) mod replaced;
mod root; // acrender
mod round; // acrender
mod rows; // acrender
pub(crate) mod scroll_parts; // acrender
pub mod select; // acrender
pub mod space; // acrender
pub(crate) mod split; // acrender
pub(crate) mod sticky;
mod subgrid; // acrender
pub(crate) mod svg; // acrender
pub(crate) mod table;
pub(crate) mod taffy_style; // acrender
pub(crate) mod text_box; // acrender
pub(crate) mod text_transform;
pub(crate) mod top_layer; // acrender
#[cfg(feature = "writing-mode")]
pub(crate) mod writing_mode;

use self::replaced::{ReplacedContext, compute_replaced_layout, is_replaced_element};

/// acrender: the image that gives a box its shape for the lines beside it
pub(crate) fn shape_image(
    groups: &acss::properties::Groups,
) -> Option<&acss::values::image::ComputedImage> {
    match groups.shape_outside() {
        acss::values::shape::ShapeOutsideOf::Image(image) => Some(image),
        _ => None,
    }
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
    /// acrender: a box being laid out that is as high as its `calc-size()` makes of its contents
    height_of_contents: Option<calc_size::HeightOfContents>,
    /// acrender: the item of a grid laid out last, where its `calc-size()` makes it another size than
    /// the area it was stretched to
    sized_by_calc: Option<(NodeId, taffy::Size<f32>)>,
    /// acrender: a table cell being measured whose percentages of the height will be of one
    pub(crate) cell_of_height: Option<crate::NodeId>,
    /// acrender: the box whose least width is being found, last
    in_least_width: Option<crate::NodeId>,
    /// acrender: the flex container that lays out its items, with the width of its content box
    /// where that is not of its contents (`ReplacedContext::flex_room`)
    flex_room: Option<(crate::NodeId, f32)>,
    /// acrender: the box about to be laid out in the width its contents were just found to have
    measured: Option<crate::NodeId>,
    /// acrender: the lanes whose algorithm runs, where they are laid out turned over
    mirrored: Option<(crate::NodeId, acss_taffy::Mirror)>,
    /// acrender: the grids that share their tracks with those in them
    shared: subgrid::SharedTracks,
    /// acrender: the items that are level with others by their baselines
    levels: level::Levels,
    /// acrender: the multi-column containers whose content is being laid out in one column
    column_flows: Vec<multicol::ColumnFlow>,
    /// acrender: the boxes whose content is being laid out as it is cut off
    clamp_flows: Vec<clamp::ClampFlow>,
    /// acrender: the box whose algorithm runs, and what of its size depends on its contents: while how
    /// large they are in one axis is worked out, its own limits in that axis have no part in it (Taffy's
    /// algorithms leave out its size alone)
    sized_contents: Option<(crate::NodeId, acss_taffy::StyleFlags)>,
    /// acrender: where the lines of an inline root go that are in more than one column
    pub(crate) line_places: Option<multicol::LinePlaces>,
    /// acrender: the floats laid out so far, for the lines beside their shapes
    #[cfg(feature = "floats")]
    pub(crate) float_shapes: inline::FloatShapes,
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
            height_of_contents: None,
            sized_by_calc: None,
            cell_of_height: None,
            in_least_width: None,
            flex_room: None,
            measured: None,
            mirrored: None,
            shared: subgrid::SharedTracks::default(),
            levels: level::Levels::default(),
            column_flows: Vec::new(),
            clamp_flows: Vec::new(),
            sized_contents: None,
            line_places: None,
            #[cfg(feature = "floats")]
            float_shapes: inline::FloatShapes::default(),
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

/// acrender: of a box that is measured with part of its content: it is as high as that, and no root of a
/// formatting context, which floats would make higher
const MEASURED_AS_CUT_OFF: acss_taffy::StyleFlags =
    acss_taffy::StyleFlags::SIZED_BY_CONTENTS.union(acss_taffy::StyleFlags::VIEWPORT_OVERFLOW);

/// acrender: the limits that have no part in what `inputs` ask for, how large the contents are in one axis
fn axis_of_contents(inputs: taffy::LayoutInput) -> Option<acss_taffy::StyleFlags> {
    let contents = inputs.run_mode == RunMode::ComputeSize
        && inputs.sizing_mode == taffy::SizingMode::ContentSize;
    match inputs.axis {
        taffy::RequestedAxis::Horizontal if contents => {
            Some(acss_taffy::StyleFlags::NO_WIDTH_LIMITS)
        }
        taffy::RequestedAxis::Vertical if contents => {
            Some(acss_taffy::StyleFlags::NO_HEIGHT_LIMITS)
        }
        _ => None,
    }
}

/// acrender: whether a width or a side of the padding of a box with `style` is a percentage of its
/// containing block's width
fn has_percentages(style: &taffy_style::LayoutStyle<'_>) -> bool {
    let (size, padding) = (style.size(), style.padding());
    let limits = [style.min_size().width, style.max_size().width];
    let padding = [padding.left, padding.right, padding.top, padding.bottom];
    size.width.into_raw().uses_percentage()
        || (limits.iter()).any(|limit| limit.into_raw().uses_percentage())
        || (padding.iter()).any(|side| side.into_raw().uses_percentage())
}

/// acrender: whether `node`, which lays out blocks, is an anonymous block or an inline element
fn is_no_containing_block(node: &Node) -> bool {
    node.is_anonymous()
        || node.display_style().is_some_and(|display| {
            display.outside() == display::DisplayOutside::Inline
                && display.inside() == display::DisplayInside::Flow
                && !(node.data.downcast_element()).is_some_and(is_replaced_element)
        })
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
            let data = self.nodes[dom_node_id(node_id)].layout_data_mut();
            data.laid_out = true;
            // (where what is around it puts it is not in a column yet)
            data.strip = None;
            data.fragments = None;
            self.disturbances += 1;
        }
        let disturbances = self.disturbances;
        let output =
            crate::with_stack(|| self.compute_layout_of_calc_size(node_id, inputs, block_ctx));
        // acrender: see `LayoutData::disturbed`
        if inputs.run_mode == RunMode::ComputeSize && self.disturbances != disturbances {
            self.nodes[dom_node_id(node_id)].layout_data_mut().disturbed = true;
        }
        if inputs.run_mode == RunMode::PerformLayout {
            let data = self.nodes[dom_node_id(node_id)].layout_data_mut();
            data.baselines = output.baselines; // acrender
        }
        output
    }

    fn compute_child_layout_of(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::tree::LayoutOutput {
        #[cfg(feature = "writing-mode")]
        return self.compute_child_layout_in_own_wm(node_id, inputs, block_ctx);
        #[cfg(not(feature = "writing-mode"))]
        return self.compute_child_layout_in_current_wm(node_id, inputs, block_ctx);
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
        let is_wide = inputs.known_dimensions.width.is_some(); // acrender
        let inputs = self.with_width_of_contents(node_id, inputs); // acrender
        let is_measured = !is_wide && inputs.known_dimensions.width.is_some(); // acrender
        self.measured = is_measured.then_some(dom_node_id(node_id)); // acrender
        self.measure_content_limits(node_id, inputs); // acrender
        let least = inputs.known_dimensions.width.is_none()
            && inputs.available_space.width == AvailableSpace::MinContent;
        let in_least_width = self.in_least_width;
        let replaced = self.nodes[dom_node_id(node_id)].data.downcast_element();
        if !replaced.is_some_and(is_replaced_element) {
            self.in_least_width = least.then_some(dom_node_id(node_id)); // acrender
        }
        let flex_room = self.flex_room; // acrender
        if self.nodes[dom_node_id(node_id)].taffy_display() == Display::Flex {
            self.flex_room = self.room_of_flex(node_id, inputs);
        }
        self.see_through_anonymous(node_id, inputs); // acrender
        let mut of_contents = axis_of_contents(inputs).unwrap_or(acss_taffy::StyleFlags::empty());
        if self.is_flex_of_unknown_height(node_id, inputs) {
            of_contents |= acss_taffy::StyleFlags::HEIGHT_OF_CONTENTS;
        }
        // (the basis of an orthogonal flow is not in its own axes)
        let is_orthogonal = self
            .orthogonal_percent_basis_of(dom_node_id(node_id))
            .is_some();
        if inputs.parent_size.width.is_none() && !is_orthogonal {
            of_contents |= acss_taffy::StyleFlags::OF_NO_WIDTH;
        }
        if self.leaves_out_height_limits(dom_node_id(node_id)) {
            of_contents |= acss_taffy::StyleFlags::NO_HEIGHT_LIMITS;
        }
        let of_contents = (dom_node_id(node_id), of_contents);
        let sized_contents = self.sized_contents.replace(of_contents);
        let mut output = self.dispatch_child_layout(node_id, inputs, block_ctx);
        self.apply_height_of_calc(node_id, inputs, &mut output); // acrender
        self.keep_margin_of_cut_off(node_id, inputs, &mut output); // acrender
        self.sized_contents = sized_contents;
        self.flex_room = flex_room; // acrender
        self.in_least_width = in_least_width; // acrender
        self.forget_height_of_ratio(node_id, of_ratio); // acrender
        self.basis_of_height = basis_of_height; // acrender
        self.keep_contents_inside(node_id, &mut output); // acrender
        self.place_marker(node_id, inputs, &mut output); // acrender
        if inputs.run_mode == RunMode::PerformLayout {
            self.place_top_layer(node_id, &mut output); // acrender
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
            let claims = self.get_core_container_style(node_id).is_containing_block();
            if let Some(area) = output.oof_positioning_area {
                let candidates = output.oof_candidates.as_slice();
                self.note_anchored_boxes([dom_node_id(node_id); 2], candidates, area, claims); // acrender
                self.size_positioned_boxes(node_id, &output, area, claims); // acrender
            }
            compute_oof_layout(self, node_id, &mut output);
            if self.root_element().id == dom_node_id(node_id) {
                self.size_boxes_of_the_viewport(node_id, &output); // acrender
            }
            if !in_parts.is_empty() {
                self.add_hoisted_children(node_id, &in_parts);
            }
        }
        output
    }

    /// acrender: the size `contain-intrinsic-size` gives the contents of a box with size containment, and
    /// whether that is of its width alone. The layout runs in the box's own writing mode, where
    /// its inline size is the width
    fn contained_size(&self, node: &crate::Node) -> Option<(bool, Size<f32>)> {
        let (inline_only, styles) = (node.size_containment()?, node.style()?);
        let zoom = styles.effective_zoom();
        let intrinsic = |value: &acss::values::ui::ComputedContainIntrinsic| {
            value.length.as_ref().map_or(0.0, |px| px.0 * zoom)
        };
        let contents = Size {
            width: intrinsic(styles.groups.contain_intrinsic_width()),
            height: intrinsic(styles.groups.contain_intrinsic_height()),
        };
        Some((inline_only, self.layout_frame().logical_size(contents)))
    }

    /// acrender: css-contain-2 size containment (`contain: size`, `strict` or `inline-size`, or a
    /// `container-type` of either size): in each contained axis whose size would come from the
    /// contents, the box is as large as if it were empty, its contents `contain-intrinsic-width` /
    /// `-height` large (0 for `none`), clamped by its min and max sizes. Its contents are laid out in
    /// that size and overflow it. Chrome 159 sizes a 2px padded, 1px bordered `contain: size` box
    /// around a 40x30 child 800x6 as a block, 6x6 as an inline-block or absolutely positioned, and
    /// 6x36 as an `inline-size` inline-block
    /// Replaced elements take the size for their natural one ([`ReplacedContext`])
    fn size_contained_inputs(
        &self,
        node_id: NodeId,
        mut inputs: taffy::tree::LayoutInput,
    ) -> taffy::tree::LayoutInput {
        let node = &self.nodes[dom_node_id(node_id)];
        let element = node.data.downcast_element();
        if element.is_some_and(is_replaced_element) {
            return inputs;
        }
        let Some((inline_only, contents)) = self.contained_size(node) else {
            return inputs;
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

    /// acrender: the writing mode whose axes the running algorithm lays out in
    #[inline]
    pub(crate) fn frame(&self) -> acss_taffy::Frame {
        #[cfg(feature = "writing-mode")]
        return self.layout_wm;
        #[cfg(not(feature = "writing-mode"))]
        acss_taffy::Frame::default()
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
            style.basis_of_height = self.basis_of_height_of(node);
            style
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let mut style = self.doc.layout_style_of(node);
            style.too_large_across = self.too_large_across_of(node);
            style.basis_of_height = self.basis_of_height_of(node);
            style
        }
    }

    /// acrender: what a drop-down box or an image shown as its text says is cut off at its border,
    /// so nothing scrolls to the rest of it
    fn keep_contents_inside(&self, node_id: NodeId, output: &mut taffy::LayoutOutput) {
        let Some(element) = self.nodes[dom_node_id(node_id)].element_data() else {
            return;
        };
        let drop_down = element
            .select_data()
            .is_some_and(|select| select.drawn && !select.list_box);
        if drop_down || element.is_image_as_box() {
            let reversed = output.scrollable_overflow_rect.is_reversed();
            output.scrollable_overflow_rect =
                taffy::ScrollableOverflow::new(taffy::Rect::ZERO, reversed);
        }
    }

    /// acrender: whether `inputs` measure `node_id`, which has sizes or padding that are percentages of
    /// the width of its containing block, where that is not known
    fn is_part_of_nothing(&self, node_id: NodeId, inputs: &taffy::LayoutInput) -> bool {
        if inputs.run_mode != RunMode::ComputeSize || inputs.parent_size.width.is_some() {
            return false;
        }
        let node = &self.nodes[dom_node_id(node_id)];
        node.style().is_some() && has_percentages(&self.child_layout_style(node))
    }

    /// acrender: whether `node_id` has heights that are percentages of another height in `inputs` than
    /// in what its caches hold, which do not tell them apart
    fn is_part_of_another(&self, node_id: NodeId, inputs: &taffy::LayoutInput) -> bool {
        let node = &self.nodes[dom_node_id(node_id)];
        let before = node.try_layout_data().and_then(|data| data.height_around);
        let (Some(before), Some(now)) = (before, inputs.parent_size.height) else {
            return false;
        };
        before != now && node.style().is_some() && {
            let style = self.child_layout_style(node);
            let limits = [style.min_size().height, style.max_size().height];
            style.size().height.into_raw().uses_percentage()
                || limits
                    .iter()
                    .any(|limit| limit.into_raw().uses_percentage())
        }
    }

    /// acrender: see [`Self::sized_contents`]
    fn limits_left_out(&self, node: crate::NodeId) -> acss_taffy::StyleFlags {
        match self.sized_contents {
            Some((measured, flags)) if measured == node => flags,
            _ => acss_taffy::StyleFlags::empty(),
        }
    }

    /// acrender: the `height` of the table cell that a replaced element is in, which its percentages
    /// are of, as in Chrome, however high the row is
    pub(super) fn styled_height_of_cell_around(&self, node: &Node) -> Option<f32> {
        let element = node.data.downcast_element()?;
        if !replaced::is_replaced_element(element) || node.is_out_of_flow() {
            return None;
        }
        let mut cell = &self.nodes[node.layout_parent.get()?];
        while cell.is_anonymous() && !cell.is_table_cell() {
            cell = &self.nodes[cell.layout_parent.get()?];
        }
        if !cell.is_table_cell() {
            return None;
        }
        let table = &self.nodes[cell.layout_parent.get()?];
        table.table_context()?.cell(cell.id)?.styled_height()
    }

    /// The height that percentages of `node`, a child of a box that is no containing block, are of
    fn basis_of_height_of(&self, node: &Node) -> Option<f32> {
        if let Some(height) = self.styled_height_of_cell_around(node) {
            return Some(height);
        }
        // What scrolls in a cell asks for no height of its own (css-tables-3 §3.9, as Chrome)
        if self.cell_of_height.is_some() && node.layout_parent.get() == self.cell_of_height {
            use acss::properties::keywords::Overflow::{Auto, Scroll};
            let overflow = node.style().map(|style| *style.groups.overflow_y());
            return matches!(overflow, Some(Auto | Scroll)).then_some(0.0);
        }
        let (parent, height) = self.basis_of_height?;
        let child = node.layout_parent.get() == Some(parent) && !node.is_out_of_flow();
        let through = is_no_containing_block(&self.nodes[parent]) || self.is_in_one_column(parent);
        (child && through).then_some(height)
    }

    /// acrender: an anonymous block, or an inline element around blocks, is not the containing block of what
    /// is in it: percentages of the height are of the block around it (CSS2 §9.2.1.1), whose height
    /// it is laid out with
    fn see_through_anonymous(&mut self, node_id: NodeId, inputs: taffy::tree::LayoutInput) {
        let node = &self.nodes[dom_node_id(node_id)];
        if !is_no_containing_block(node) {
            return;
        }
        let block = |id| {
            matches!(
                self.nodes[id].taffy_display(),
                Display::Block | Display::FlowRoot
            )
        };
        let in_block = node.layout_parent.get().is_some_and(block) && block(node.id);
        if let (true, Some(height)) = (in_block, inputs.parent_size.height) {
            self.basis_of_height = Some((node.id, height));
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
        // acrender
        if let Some(width) = self.least_width_of_control(node_id, inputs) {
            return taffy::LayoutOutput::from_outer_size(Size { width, height: 0.0 });
        }
        let orthogonal_percent_basis = self.orthogonal_percent_basis_of(dom_node_id(node_id));
        let node = &mut self.nodes[dom_node_id(node_id)];
        let native_appearance = node.has_native_appearance(); // acrender
        // acrender
        let has_shadow_tree =
            (node.shadow_root()).is_some_and(|root| !node.with(root).dom_children().is_empty());
        let shows_parts = has_shadow_tree && node.shows_parts();

        let font_styles = node.style().map(|style| {
            use acss::values::font::ComputedLineHeight;

            let font_size = crate::acss_to_parley::font_size(style);
            let zoom = style.effective_zoom();
            let line_height = crate::acss_to_parley::used_line_height(style, font_size, zoom);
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
                // acrender: the room of the text of a field is as high as a line of its font
                if matches!(
                    element_data.special_data,
                    crate::node::SpecialElementData::FieldText
                ) {
                    let node = &self.doc.nodes[dom_node_id(node_id)];
                    let field = node.parent.and_then(|id| node.with(id).parent);
                    let height = field.map_or(0.0, |id| line_height_of_field(node.with(id)));
                    let style = self.layout_style_of(node);
                    return compute_leaf_layout(inputs, &style, resolve_calc_value, |_, _| {
                        taffy::Size { width: 0.0, height }
                    });
                }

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
                    // (the bars that the page styles are in that room)
                    let bars = node.room_of_bars().unwrap_or(taffy::Size::ZERO);
                    let bars = node.writing_mode().logical_size(bars);
                    let gutter = (textarea_scrollbar_gutter(node) - bars.width).max(0.0);
                    let style = self.layout_style_of(node);
                    let mut output = compute_leaf_layout(
                        inputs,
                        &style,
                        resolve_calc_value,
                        |known, available| match input.filter(|_| sized_by_content(node)) {
                            Some(input) => input.content_size(known.width, available.width),
                            None => taffy::Size {
                                width: (cols as f32 * char_width).ceil() + gutter,
                                height: line_height * rows,
                            },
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
                        let content_width =
                            (output.size.width - pb.horizontal_axis_sum() - bars.width).max(0.0);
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
                                // (and no more than it: not the `rows` and `cols` that a box
                                // with a size of its own does not have)
                                let mut rect = overflow.rect();
                                rect.right = padding.left + content_width + padding.right;
                                rect.bottom = padding.top + text.height() / scale + padding.bottom;
                                output.scrollable_overflow_rect =
                                    taffy::ScrollableOverflow::new(rect, overflow.is_reversed());
                            }
                        }
                    }
                    return output;
                }

                // acrender: a select is a leaf sized by its rows (layout::select); a list box scrolls
                // through all of them
                if let Some(select) = element_data.select_data().filter(|s| s.drawn) {
                    let sizes = [select.content_size(), select.size_of_content()];
                    let rows = select.list_box.then(|| select.rows().height() as f32);
                    let node = &self.doc.nodes[dom_node_id(node_id)];
                    let style = self.layout_style_of(node);
                    let mut output = compute_leaf_layout(
                        inputs,
                        &style,
                        resolve_calc_value,
                        |_known_size, _available_space| {
                            let (width, height) = sizes[usize::from(sized_by_content(node))];
                            taffy::Size { width, height }
                        },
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
                        let height = output.size.height - edges.vertical_axis_sum();
                        let over = over_edge(node, edges);
                        let baseline = Some(self.baseline_of_control(
                            node.id,
                            output.size.height,
                            over + select.label_baseline(height),
                        ));
                        output.baselines = taffy::Baselines {
                            first: baseline,
                            last: baseline,
                        };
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
                                // acrender: one with a shadow tree is laid out by what is in it
                                && !has_shadow_tree
                                && ["checkbox", "radio", "range", "color"]
                                    .iter()
                                    .any(|kind| t.eq_ignore_ascii_case(kind)) =>
                        {
                            let color = t.eq_ignore_ascii_case("color");
                            let range = t.eq_ignore_ascii_case("range");
                            let node = &self.doc.nodes[dom_node_id(node_id)];
                            let style = self.layout_style_of(node);
                            let zoom = node.style().map_or(1.0, |s| s.effective_zoom());
                            // acrender: the boxes of Chrome's theme (a colour well's is its
                            // `width` and `height`)
                            let (width, height) = match (color, range) {
                                (true, _) => (0.0, 0.0),
                                (_, true) => (129.0, 16.0),
                                _ => (13.0, 13.0),
                            };
                            let natural = taffy::Size {
                                width: width * zoom,
                                height: height * zoom,
                            };
                            let mut output =
                                compute_leaf_layout(inputs, &style, resolve_calc_value, |_, _| {
                                    natural
                                });
                            // acrender: a native check box, radio button or slider sits on the
                            // baseline by its border box's bottom, its bottom margin below
                            // (Chrome's `LayoutTheme::BaselinePosition`); a colour well by the
                            // bottom of its swatch, which Chrome's swatch wrapper pads 4px above
                            // the content box's bottom, and 2px to its sides
                            let mut baseline = output.size.height;
                            if color {
                                let edges = style
                                    .padding()
                                    .resolve_or_zero(inputs.parent_size.width, resolve_calc_value)
                                    + style.border().resolve_or_zero(
                                        inputs.parent_size.width,
                                        resolve_calc_value,
                                    );
                                let around = if self.frame().swaps_axes() { 2.0 } else { 4.0 };
                                baseline -= edges.bottom + around * zoom;
                            }
                            // (in lines whose boxes are on their middles, the middle of the box is on
                            // that of the line, for one that takes a mark without its margins)
                            let on_middles = node
                                .style()
                                .is_some_and(|style| inline::stands_on_middles(style));
                            output.baselines.first = match on_middles {
                                false => Some(baseline),
                                true if color || range => None,
                                true => Some(output.size.height / 2.0),
                            };
                            // (there is nothing in it, however small it is made)
                            output.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
                                taffy::Rect::ZERO,
                                output.scrollable_overflow_rect.is_reversed(),
                            );
                            return output;
                        }
                        // acrender: a slider made of parts sits on the baseline as a native one
                        _ if shows_parts => {
                            let mut output = self.compute_blocks(node_id, inputs, None);
                            let bottom = Some(output.size.height);
                            output.baselines = taffy::Baselines {
                                first: bottom,
                                last: bottom,
                            };
                            return output;
                        }
                        t if construct::is_text_field_type(t) => {
                            let count = element_data
                                .attr(local_name!("size"))
                                .and_then(select::parse_non_negative_integer)
                                .filter(|&n| n > 0)
                                .unwrap_or(20);
                            // acrender: one with a button beside its text is as high as the higher
                            let container = self.doc.nodes[dom_node_id(node_id)].field_container();
                            let least = container.map_or(0.0, |id| self.height_of_field(id));
                            let node = &self.doc.nodes[dom_node_id(node_id)];
                            let input = node.element_data().and_then(|e| e.text_input_data());
                            // acrender: a line of a field is never lower than its font's, as in Chrome
                            let line = control_line_height(input).max(line_height_of_field(node));
                            let (char_width, extra_width) = input
                                .map(|i| (i.char_width, i.extra_width))
                                .filter(|(w, _)| *w > 0.0)
                                .unwrap_or((font_size.unwrap_or(16.0) * 0.5, 0.0));
                            let style = self.layout_style_of(node);
                            let mut output = compute_leaf_layout(
                                inputs,
                                &style,
                                resolve_calc_value,
                                |known, available| taffy::Size {
                                    width: match input.filter(|_| sized_by_content(node)) {
                                        Some(input) => {
                                            input.content_size(known.width, available.width).width
                                        }
                                        None => (count as f32 * char_width + extra_width).ceil(),
                                    },
                                    height: line.max(least),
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
                            let baseline = text.and_then(|t| {
                                let height = output.size.height;
                                let content = height - edges.vertical_axis_sum();
                                let under = centred_baseline(t, scale, content)?;
                                let under = over_edge(node, edges) + under;
                                Some(self.baseline_of_control(node.id, height, under))
                            });
                            output.baselines = taffy::Baselines {
                                first: baseline,
                                last: baseline,
                            };
                            if let Some(container) =
                                container.filter(|_| inputs.run_mode == RunMode::PerformLayout)
                            {
                                let corner = taffy::Point {
                                    x: edges.left,
                                    y: edges.top,
                                };
                                let content = taffy::Size {
                                    width: output.size.width - edges.horizontal_axis_sum(),
                                    height: output.size.height - edges.vertical_axis_sum(),
                                };
                                let content = content.map(|size| size.max(0.0));
                                self.place_field(container, corner, content, line, &mut output);
                            }
                            return output;
                        }
                        _ => {}
                    }
                }

                if is_replaced_element(element_data) {
                    let node = &self.doc.nodes[dom_node_id(node_id)];
                    let (intrinsic_sizes, default_object_size) =
                        self.sizes_of_generated(node, inputs.parent_size);
                    let around = node.layout_parent.get();
                    let replaced_context = ReplacedContext {
                        ratio: self.ratio_of_replaced(node, intrinsic_sizes.ratio),
                        is_without_picture: (node.element_data())
                            .is_some_and(crate::node::ElementData::is_without_picture),
                        intrinsic_sizes,
                        default_object_size,
                        flex_room: self
                            .flex_room
                            .filter(|(id, _)| Some(*id) == around)
                            .map(|(_, width)| width),
                        for_limit: self.measuring_contents == Some(dom_node_id(node_id)),
                        in_least_width: around.is_some() && self.in_least_width == around,
                    };

                    let mut style = self.layout_style_of(node);
                    style.set_percent_basis(orthogonal_percent_basis);
                    let inputs = self.before_lines_are_known(node, &style, inputs);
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
                    // acrender: what is in the shadow tree of a replaced element (the controls of a
                    // `<video>`) is laid out in the box the element has anyhow
                    if has_shadow_tree && inputs.run_mode == RunMode::PerformLayout {
                        let within = taffy::LayoutInput {
                            known_dimensions: output.size.map(Some),
                            known_dimensions_are_definite: Size {
                                width: true,
                                height: true,
                            },
                            ..inputs
                        };
                        let contents = self.compute_blocks(node_id, within, None);
                        return taffy::LayoutOutput {
                            size: output.size,
                            baselines: output.baselines,
                            ..contents
                        };
                    }
                    return output;
                }

                if node.flags.is_table_root() {
                    return self.compute_table_layout(node_id, inputs);
                }

                // acrender: its content is in columns, or was
                if node.is_multicol() && self.rendered_legend(dom_node_id(node_id)).is_none() {
                    return self.compute_multicol_layout(node_id, inputs);
                }
                self.leave_columns(dom_node_id(node_id));
                let node = &self.nodes[dom_node_id(node_id)];

                if node.flags.is_inline_root() {
                    return self.compute_inline_layout(dom_node_id(node_id), inputs, block_ctx);
                }
                let is_clamped = node.is_clamp_container(); // acrender
                if !is_clamped && inputs.run_mode == RunMode::PerformLayout {
                    self.suppress(dom_node_id(node_id), Vec::new());
                }
                let node = &self.nodes[dom_node_id(node_id)];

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
                        Display::Grid | Display::GridLanes => {
                            |tree, id, inputs| tree.compute_grid(id, inputs)
                        }
                        _ if node.is_multicol() => {
                            |tree, id, inputs| tree.compute_multicol_layout(id, inputs)
                        }
                        _ => |tree, id, inputs| tree.compute_blocks(id, inputs, None),
                    };
                    return self.compute_fieldset_layout(node_id, legend, inputs, algorithm);
                }

                // The default CSS file will set
                match display {
                    // acrender: as much of its content as shows
                    Display::Block | Display::FlowRoot if is_clamped => {
                        let mut output = self.compute_clamped_blocks(node_id, inputs);
                        if inputs.run_mode == RunMode::PerformLayout {
                            self.add_margins_to_overflow(node_id, inputs, &mut output);
                        }
                        output
                    }
                    Display::Block | Display::FlowRoot => {
                        let block_ctx = block_ctx.filter(|_| display == Display::Block);
                        let mut output = self.compute_blocks(node_id, inputs, block_ctx);
                        if inputs.run_mode == RunMode::PerformLayout {
                            self.add_margins_to_overflow(node_id, inputs, &mut output);
                        }
                        output
                    }
                    Display::Flex => {
                        #[cfg(feature = "writing-mode")]
                        {
                            self.current_align_axis_is_inline = column_flex;
                        }
                        let inputs = self.as_high_as_items(node_id, inputs);
                        self.compute_flex_layout(node_id, inputs)
                    }
                    Display::Grid | Display::GridLanes => self.compute_grid(node_id, inputs),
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
        // acrender: with those of the grids in it that its tracks are of too
        if let Some(children) = self.children_in_step(dom_node_id(node_id)) {
            return RefCellChildIter::new(children);
        }
        let layout_children = self.node_from_id(node_id).layout_children.borrow(); //.unwrap().as_ref();
        // acrender: nor what is cut off
        if let Some(children) = self.children_kept(dom_node_id(node_id)) {
            return RefCellChildIter::new(children);
        }
        // acrender: what spans all columns is laid out on its own
        if let Some(children) = self.children_in_flow(dom_node_id(node_id)) {
            return RefCellChildIter::new(children);
        }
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
        if let Some(children) = self.children_in_step(dom_node_id(node_id)) {
            return children.len();
        }
        let count = self
            .node_from_id(node_id)
            .layout_children
            .borrow()
            .as_ref()
            .map(|c| c.len())
            .unwrap_or(0);
        if let Some(children) = self.children_kept(dom_node_id(node_id)) {
            return children.len();
        }
        if let Some(children) = self.children_in_flow(dom_node_id(node_id)) {
            return children.len();
        }
        count - usize::from(self.fieldset_frame(dom_node_id(node_id)).is_some())
    }

    fn get_child_id(&self, node_id: NodeId, index: usize) -> NodeId {
        if let Some(children) = self.children_in_step(dom_node_id(node_id)) {
            return taffy_node_id(children[index]);
        }
        let children = self.node_from_id(node_id).layout_children.borrow();
        let children = children.as_ref().unwrap();
        if let Some(children) = self.children_kept(dom_node_id(node_id)) {
            return taffy_node_id(children[index]);
        }
        if let Some(children) = self.children_in_flow(dom_node_id(node_id)) {
            return taffy_node_id(children[index]);
        }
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
            if self.is_in_one_column(dom_id) {
                style.flags |= acss_taffy::StyleFlags::SIZED_BY_CONTENTS;
            }
            if self.is_measured_as_cut_off(dom_id) {
                style.flags |= MEASURED_AS_CUT_OFF;
            }
            style.flags |= self.limits_left_out(dom_id);
            style.content_limits.forget_found();
            if let Some((tracks, fills)) = self.borrowed_by(dom_id) {
                (style.borrowed, style.part.fills) = (tracks, fills);
            }
            style
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let mut style = self.doc.layout_style_of(self.node_from_id(node_id));
            style.legend_band = self
                .fieldset_frame(dom_node_id(node_id))
                .map(|frame| frame.band);
            if self.is_in_one_column(dom_node_id(node_id)) {
                style.flags |= acss_taffy::StyleFlags::SIZED_BY_CONTENTS;
            }
            if self.is_measured_as_cut_off(dom_node_id(node_id)) {
                style.flags |= MEASURED_AS_CUT_OFF;
            }
            style.flags |= self.limits_left_out(dom_node_id(node_id));
            style.content_limits.forget_found();
            if let Some((tracks, fills)) = self.borrowed_by(dom_node_id(node_id)) {
                (style.borrowed, style.part.fills) = (tracks, fills);
            }
            style
        }
    }

    fn set_unrounded_layout(&mut self, node_id: NodeId, layout: &Layout) {
        // acrender: the tracks are found before anything is where it stays
        if self.note_in_step(node_id, layout) || self.note_level(node_id, layout) {
            return;
        }
        let node = self.node_from_id(node_id);
        let bars = node.room_of_bars().map(|_| {
            let style = self.child_layout_style(node);
            (style.border_for_bars(), style.room_of_bars())
        });
        let of_calc = self.sized_by_calc.take_if(|(sized, _)| *sized == node_id);
        let data = self.node_from_id_mut(node_id).layout_data_mut();
        data.unrounded_layout = *layout;
        if let Some((_, size)) = of_calc {
            data.unrounded_layout.size = size; // acrender
        }
        // acrender: what of its scrollbars was laid out as borders
        if let Some((border, room)) = bars {
            let layout = &mut data.unrounded_layout;
            let own = layout.border;
            layout.border = taffy::Rect {
                left: own.left - border.left,
                right: own.right - border.right,
                top: own.top - border.top,
                bottom: own.bottom - border.bottom,
            };
            layout.scrollbar_size = room;
        }
        // acrender: the tracks of a subgrid may be smaller than nothing
        let size = &mut data.unrounded_layout.size;
        *size = size.map(|side| side.max(0.0));
        // acrender: it is where it was not moved to a column yet
        data.strip = None;
        data.fragments = None;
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
        // acrender
        if let Some(output) = self.answer_in_step(node_id, inputs) {
            return output;
        }
        let mut inputs = inputs;
        inputs.known_dimensions = inputs
            .known_dimensions
            .map(|side| side.map(|px| px.max(0.0)));
        let inputs = self.with_basis_of_height(node_id, inputs); // acrender
        let inputs = self.with_width_of_flex(node_id, inputs); // acrender
        let output = compute_cached_layout(self, node_id, inputs, |tree, node_id, inputs| {
            let mut output = tree.compute_child_layout_internal(node_id, inputs, None);
            tree.stand_on_middle(dom_node_id(node_id), &mut output); // acrender
            output
        });
        #[cfg(feature = "floats")]
        self.note_float(dom_node_id(node_id), inputs, output.size); // acrender
        self.note_calc_size(node_id, inputs, output.size); // acrender
        output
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
        // and `LayoutData::strip`: what is in it is still where another container's columns had it
        let moved = data.strip.is_some() || data.lines_moved;
        if (data.disturbed || moved) && inputs.run_mode == RunMode::PerformLayout {
            return None;
        }
        if self.is_cut_off(dom_node_id(node_id)) || self.is_part_of_another(node_id, inputs) {
            return None;
        }
        let mut output = match self.is_part_of_nothing(node_id, inputs) {
            true => data.no_width_cache.as_ref()?.get(inputs)?,
            false => data.cache.get(inputs)?,
        };
        // acrender: a size it was measured in comes without its baselines, and a line places a box
        // without any by its bottom edge. Chrome 159 leaves an `inline-block` where it is when its
        // block is laid out again; acdom moved it 2.6px up
        if inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != taffy::RequestedAxis::Horizontal
        {
            output.baselines = data.measured_baselines.at(output.size)?;
        }
        Some(output)
    }

    #[inline]
    fn cache_store(
        &mut self,
        node_id: NodeId,
        inputs: &taffy::LayoutInput,
        layout_output: taffy::LayoutOutput,
    ) {
        // acrender: with all of its content it is another
        if self.is_cut_off(dom_node_id(node_id)) {
            return;
        }
        let of_nothing = self.is_part_of_nothing(node_id, inputs);
        let of_another = self.is_part_of_another(node_id, inputs);
        let node = self.node_from_id_mut(node_id);
        // acrender: a replaced element without a size of its own is measured by what is around it too
        // (`ReplacedContext::flex_room`), and measuring one takes no time
        let replaced = node
            .data
            .downcast_element()
            .is_some_and(is_replaced_element);
        if replaced && inputs.run_mode == RunMode::ComputeSize {
            return;
        }
        let data = node.layout_data_mut();
        if of_another {
            data.clear_caches();
        }
        data.height_around = inputs.parent_size.height.or(data.height_around);
        if inputs.run_mode == RunMode::PerformLayout {
            data.disturbed = false; // acrender
        }
        if inputs.run_mode == RunMode::ComputeSize
            && inputs.axis != taffy::RequestedAxis::Horizontal
        {
            data.measured_baselines.store(&layout_output);
        }
        let cache = match of_nothing {
            true => data.no_width_cache.get_or_insert_default(),
            false => &mut data.cache,
        };
        cache.store(inputs, layout_output);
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
        let mut style = self.child_layout_style(self.node_from_id(child_node_id));
        // acrender: the columns before what spans all of them are not those after it
        if self.follows_spanner(dom_node_id(child_node_id)) {
            style.flags |= acss_taffy::StyleFlags::CLEARS_FLOATS;
        }
        // acrender: while the container is as wide as what is in it, that has nothing to be a part of
        if (self.sized_contents)
            .is_some_and(|(_, flags)| flags.contains(acss_taffy::StyleFlags::FINDS_WIDTH))
        {
            style.flags |= acss_taffy::StyleFlags::OF_NO_WIDTH;
            let max: taffy::Dimension = style.max_size().width.into();
            let is_percentage =
                !max.is_auto() && max.maybe_resolve(None, resolve_calc_value).is_none();
            let child = self.node_from_id(child_node_id).data.downcast_element();
            if is_percentage && child.is_some_and(is_replaced_element) {
                style.flags |= acss_taffy::StyleFlags::IS_COMPRESSIBLE;
            }
        }
        style
    }

    #[inline(always)]
    fn compute_block_child_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        let inputs = self.with_basis_of_height(node_id, inputs); // acrender
        // acrender: the lines beside floats are not only of the inputs, and floats in a block go on
        // beside the blocks after it: neither layout is kept
        #[cfg(feature = "floats")]
        if let Some(block_ctx) = block_ctx {
            use taffy::CacheTree as _;
            let beside_floats = block_ctx.has_active_floats(0.0);
            if !beside_floats && let Some(output) = self.cache_get(node_id, &inputs) {
                return output;
            }
            let before = block_ctx.float_mark();
            let output = self.compute_child_layout_internal(node_id, inputs, Some(&mut *block_ctx));
            if beside_floats || block_ctx.float_mark() != before {
                self.node_from_id_mut(node_id).layout_data_mut().disturbed = true;
            } else {
                self.cache_store(node_id, &inputs, output.clone());
            }
            return output;
        }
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
        let child = self.node_from_id(child_node_id);
        let mut style = self.child_layout_style(child);
        // acrender: Taffy finds the flex base size of what is stretched from the size of the line, also
        // where the size across is a keyword, which keeps it from being stretched
        if self.is_sized_across(child, &style) {
            style.flags |= acss_taffy::StyleFlags::SIZED_ACROSS;
        }
        style.level = self.level_of(child.id);
        style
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
        let mut style = self.get_core_container_style(node_id);
        style.mirror = self.mirror_of(dom_node_id(node_id));
        style
    }

    fn get_grid_child_style(&self, child_node_id: NodeId) -> Self::GridItemStyle<'_> {
        let child = self.node_from_id(child_node_id);
        let mut style = self.child_layout_style(child);
        if self.mirrored.is_some() {
            let parent = child.layout_parent.get();
            style.mirror = parent.and_then(|parent| self.mirror_of(parent));
        }
        if let Some(part) = self.part_of(dom_node_id(child_node_id)) {
            style.part = part;
        }
        style.level = self.level_of(child.id);
        style
    }

    fn set_detailed_grid_info(
        &mut self,
        node_id: NodeId,
        detailed_grid_info: taffy::DetailedGridInfo<String>,
    ) {
        let Some(detailed_grid_info) = self.keep_tracks(node_id, detailed_grid_info) else {
            return;
        };
        let Some(detailed_grid_info) = self.note_tracks(node_id, detailed_grid_info) else {
            return;
        };
        let node = self.node_from_id_mut(node_id);
        if let Some(element) = node.element_data_mut() {
            element.detailed_layout_info = DetailedLayoutInfo::Grid(Box::new(detailed_grid_info));
        }
    }

    fn set_detailed_grid_lanes_info(
        &mut self,
        node_id: NodeId,
        info: taffy::DetailedGridLanesInfo<String>,
    ) {
        let Some(info) = self.note_lanes(node_id, info) else {
            return;
        };
        if let Some(element) = self.node_from_id_mut(node_id).element_data_mut() {
            element.detailed_layout_info = DetailedLayoutInfo::GridLanes(Box::new(info));
        }
    }
}

impl RoundTree for LayoutPassState<'_> {
    fn get_unrounded_layout(&self, node_id: NodeId) -> Layout {
        *self.node_from_id(node_id).unrounded_layout()
    }

    fn set_final_layout(&mut self, node_id: NodeId, layout: &Layout) {
        let data = self.node_from_id_mut(node_id).layout_data_mut();
        data.final_layout = *layout;
        // acrender: until the transforms are worked out (layout::reach)
        if let Some(moved) = &mut data.moved {
            moved.laid = layout.scrollable_overflow_rect;
            data.final_layout.scrollable_overflow_rect = moved.shown;
        }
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
        let spans = node.element_data().and_then(|element| {
            let text = element.inline_layout_data.as_deref()?;
            Some(text.span_layers.spans.iter().map(|&(span, _)| span))
        });
        let is_sticky_span = |span: &crate::NodeId| {
            let span = self.nodes.get(*span);
            span.is_some_and(|span| is_sticky(span) && !span.is_in_parts())
        };
        sticky.extend(spans.into_iter().flatten().filter(is_sticky_span));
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

/// acrender: whether `node` is a control as large as what it shows (`field-sizing: content`)
pub(crate) fn sized_by_content(node: &Node) -> bool {
    use acss::properties::keywords::FieldSizing;
    node.style()
        .is_some_and(|style| *style.groups.field_sizing() == FieldSizing::Content)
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

/// acrender: how high a line of the font of the text field `node` is, in CSS px
fn line_height_of_field(node: &crate::Node) -> f32 {
    let element = node.element_data();
    let input = element.and_then(|element| element.text_input_data());
    input.map_or(0.0, |input| input.line_height)
}

/// acrender: the first baseline of a text field: that of the first line of `text`, drawn in the middle
/// of the `height` of the content box as paint draws it, from the top of that (CSS px)
fn centred_baseline(
    text: &parley::Layout<crate::node::TextBrush>,
    scale: f32,
    height: f32,
) -> Option<f32> {
    let line = text.lines().next()?;
    Some((height - text.height() / scale) / 2.0 + line.metrics().baseline / scale)
}

/// acrender: of `edges`, in the axes `node` is laid out in, the one at the side that the tops of its letters
/// are at
fn over_edge(node: &Node, edges: taffy::Rect<f32>) -> f32 {
    match crate::node::LineSpace::is_upside_down(node.writing_mode()) {
        true => edges.bottom,
        false => edges.top,
    }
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

    /// Chrome 159, and not its margin; a slider whose thumb or track the page styles hung below the line
    #[test]
    fn the_bottom_of_a_slider_is_on_the_line() {
        let track = "input::-webkit-slider-runnable-track { height: 8px }";
        for css in [
            "",
            "input { appearance: none }",
            track,
            "input::-webkit-slider-thumb { appearance: none; width: 16px; height: 10px; margin: 3px 0 7px }",
        ] {
            let doc = load(&format!(
                "<style>body {{ font: 20px/40px 'Go Mono' }} b {{ display: inline-block; width: 1px; height: 9px }}
                 input {{ height: 50px; margin: 5px; border: 3px solid; padding: 2px 0 6px }} {css}</style>
                 <b id=b></b><input id=i type=range>"
            ));
            let (b, i) = (rect(&doc, "b"), rect(&doc, "i"));
            assert_eq!(b.1 + b.3, i.1 + i.3, "{css}");
        }
    }

    /// Chrome 159: a drop-down box without a native appearance has the page's `line-height`
    #[test]
    fn the_line_of_a_drop_down_box_is_that_of_the_page() {
        let height = |css: &str| {
            let html = format!(
                "<style>select {{ font: 20px/50px 'Go Mono'; {css} }}</style><select id=s><option>a</select>"
            );
            rect(&load(&html), "s").3
        };
        let plain = "appearance: none; border: 0; padding: 0";
        assert_eq!(height(plain), 50.0);
        assert_eq!(height(&format!("{plain}; line-height: 7px")), 7.0);
        let own = height(&format!("{plain}; line-height: normal"));
        assert_eq!(height("border: 0; padding: 0"), own + 2.0);

        let html = "<style>body, select { font: 20px 'Go Mono' }</style><select id=a><option>a</select><select id=e></select>";
        let doc = load(html);
        assert_eq!(rect(&doc, "a").1, rect(&doc, "e").1);
    }

    /// Chrome 159: the middle of its text is in the middle of a field, and a drop-down box starts with it
    #[test]
    fn a_control_lower_than_its_text_is_level_with_the_line() {
        let tops = |tag: &str| {
            let style = "width: 50px; font: inherit; border: 0; padding: 0; appearance: none";
            let control = |id: &str, height: &str| match tag {
                "select" => format!("<select id={id} style='{style}; {height}'><option>x</select>"),
                _ => format!("<input id={id} value=x style='{style}; {height}'>"),
            };
            let (whole, low) = (control("a", ""), control("b", "height: 10px"));
            let doc = load(&format!(
                "<div style='font-size: 40px; line-height: 90px'>x{whole}{low}</div>"
            ));
            let (whole, low) = (rect(&doc, "a"), rect(&doc, "b"));
            (low.1 - whole.1, (whole.3 - low.3) / 2.0)
        };
        let (below, middle) = tops("input");
        assert!((below - middle).abs() <= 1.0, "{below} {middle}");
        assert_eq!(tops("select").0, 0.0);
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

    /// acrender: a check box, a radio button and a slider have their size by nature, not by a rule of
    /// the user agent's: one side alone leaves the other as it is, a grid or a flex line stretches
    /// them, `zoom` enlarges them, and `appearance: none` takes it away (as Chrome 159 does)
    #[test]
    fn check_boxes_and_sliders_have_a_natural_size() {
        let doc = load(
            "<style>body { margin: 0; width: 500px } input { margin: 0 } div { display: grid }</style>\
             <input type=checkbox id=wide style='width: 30px'><input type=radio id=tall style='height: 30px'>\
             <input type=checkbox id=least style='min-width: 30px'><input type=checkbox id=zoomed style='zoom: 2'>\
             <input type=checkbox id=bare style='appearance: none'><input type=range id=slim style='width: 40px'>\
             <input type=checkbox id=block style='display: block'><input type=range id=line style='display: block'>\
             <div><input type=checkbox id=grid></div><div><input type=range id=slider></div>\
             <div style='display: flex; height: 40px'><input type=checkbox id=flex></div>",
        );
        for (name, width, height) in [
            ("wide", 30.0, 13.0),
            ("tall", 13.0, 30.0),
            ("least", 30.0, 13.0),
            ("zoomed", 26.0, 26.0),
            ("bare", 0.0, 0.0),
            ("slim", 40.0, 16.0),
            ("block", 13.0, 13.0),
            ("line", 129.0, 16.0),
            ("grid", 500.0, 13.0),
            ("slider", 500.0, 16.0),
            ("flex", 13.0, 40.0),
        ] {
            let (_, _, w, h) = rect(&doc, name);
            assert_eq!((w, h), (width, height), "{name}");
        }
    }

    /// acrender: `display: block` (or `flex`) makes a control start a line, not fill it: its `auto`
    /// width is that of its content, and `auto` margins centre it. A grid, a column of a flex box
    /// and insets on both sides still stretch it
    #[test]
    fn a_control_that_is_a_block_is_as_wide_as_its_content() {
        let doc = load(
            "<style>body { margin: 0; width: 500px } button, input, select, textarea { margin: 0; font: 16px monospace }\
             .b { display: block } #part { width: 50% } #middle { margin: 0 auto }</style>\
             <p style='margin: 0'><button id=button>Go</button><input id=text><select id=select><option>One</select>\
             <textarea id=area></textarea></p>\
             <button class=b id=block_button>Go</button><input class=b id=block_text>\
             <select class=b id=block_select><option>One</select><textarea class=b id=block_area></textarea>\
             <button style='display: flex' id=flex_button>Go</button><button class=b id=part>Go</button>\
             <button class=b id=middle>Go</button>\
             <div style='display: grid'><button id=in_grid>Go</button></div>\
             <div style='display: flex; flex-direction: column'><button id=in_column>Go</button></div>",
        );
        let width = |name: &str| rect(&doc, name).2;
        for name in ["button", "text", "select", "area"] {
            let block = format!("block_{name}");
            assert_eq!(width(&block), width(name), "{name}");
            assert_eq!(rect(&doc, &block).0, 0.0, "{name}");
        }
        assert_eq!(width("flex_button"), width("button"));
        assert_eq!(width("part"), 250.0);
        let (x, _, w, _) = rect(&doc, "middle");
        assert!((w - width("button")).abs() <= 1.0, "to whole pixels: {w}");
        assert!((x - (500.0 - w) / 2.0).abs() <= 1.0, "in the middle: {x}");
        assert_eq!((width("in_grid"), width("in_column")), (500.0, 500.0));
    }

    /// acrender: a file input is 34 "0" wide whatever it shows, and shows
    /// the names of the files chosen in it, one that does not fit without its middle
    #[test]
    #[cfg(feature = "file-input")]
    fn a_file_input_shows_the_files_chosen_in_it() {
        use markup5ever::{QualName, ns};
        let mut doc = load(
            "<style>body { margin: 0; font: 10px sans-serif } input { font: 10px sans-serif }</style>\
             <input type=file id=a><input type=file id=b style='width: 140px'>",
        );
        let label = |doc: &BaseDocument, name: &str| {
            let part = doc.nodes[by_id(doc, name)].after().expect("a label");
            doc.nodes[part].text_content()
        };
        let own = rect(&doc, "a").2;
        assert_eq!(own, 34.0 * 5.0, "half an em each: the test's font has no 0");
        let (a, b) = (by_id(&doc, "a"), by_id(&doc, "b"));
        let name = "a long name of a picture.png";
        for input in [a, b] {
            doc.set_input_files(input, vec![name.into()]);
        }
        doc.resolve(0.0);
        for input in ["a", "b"] {
            let shown = label(&doc, input);
            let (start, end) = shown.split_once('\u{2026}').expect("cut");
            assert!(name.starts_with(start) && name.ends_with(end), "{shown}");
        }
        assert!(label(&doc, "a").len() > label(&doc, "b").len());
        assert_eq!(rect(&doc, "a").2, own, "not as wide as its file's name");
        let line = rect(&doc, "a").3;
        assert!(line < 25.0, "one line: {line}");

        let style = QualName::new(None, ns!(), local_name!("style"));
        doc.mutate().set_attribute(b, style, "width: 900px");
        doc.resolve(0.0);
        assert_eq!(label(&doc, "b"), name, "all of it once there is room");

        doc.set_input_files(a, vec!["a.txt".into(), "b.txt".into()]);
        let multiple = QualName::new(None, ns!(), local_name!("multiple"));
        doc.mutate().set_attribute(a, multiple, "");
        doc.resolve(0.0);
        assert_eq!(label(&doc, "a"), "2 files");
        let button = doc.nodes[a].before().expect("a button");
        assert_eq!(doc.nodes[button].text_content(), "Choose Files");
        doc.set_input_files(a, Vec::new());
        doc.resolve(0.0);
        assert_eq!(label(&doc, "a"), "No file chosen");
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
            assert_eq!(doc.nodes[button].text_content(), "Choose File");
            assert_eq!(
                doc.nodes[part(&doc, name, false)].text_content(),
                "No file chosen"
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
        assert!(width(&doc, "a") < 200.0, "a `button` rule is not for it");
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
    /// Pages lay their own look over boxes that they make small
    #[test]
    fn there_is_nothing_to_scroll_to_in_a_small_check_box() {
        for kind in ["checkbox", "radio"] {
            let small = format!("<input type={kind} id=i style='width: 0; height: 0; margin: 0'>");
            let doc = load(&format!(
                "<div id=s style='height: 5px; line-height: 0'>{small}</div>"
            ));
            for id in ["i", "s"] {
                let layout = doc.nodes[by_id(&doc, id)].final_layout();
                assert_eq!((layout.scroll_width(), layout.scroll_height()), (0.0, 0.0));
            }
        }
    }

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

    /// acrender: with `field-sizing: content` a field is as large as its value, or its placeholder
    /// while it is empty, whatever its `cols`, `rows` and `size`, and a select as the option it shows
    #[test]
    fn controls_are_as_large_as_their_content_when_asked() {
        let mut doc = load(
            "<style>body { margin: 0 } div { width: 200px } textarea, input, select { field-sizing: content; font: 16px monospace; padding: 0; border: 0 }</style>\
             <textarea id=t rows=5 cols=40>ab\ncdef  </textarea><textarea id=p placeholder=hello></textarea>\
             <div><textarea id=w>one two three four five six</textarea></div><textarea id=f style='width: 60px'>one two three</textarea>\
             <div style='width: min-content'><textarea id=m>one three</textarea></div>\
             <input id=i value=abcd size=30><input id=e><input id=q placeholder=abc><input type=date id=d>\
             <select id=s><option>a<option>a long one</select><select id=l multiple><option>a<option>b<option>c<option>d<option>e</select>\
             <select id=n size=3></select><select id=o style='field-sizing: fixed'><option>a<option>a long one</select>",
        );
        let char = 16.0 * 1229.0 / 2048.0;
        let near = |doc: &BaseDocument, id: &str, chars: f32, more: f32, height: f32| {
            let size = doc.nodes[by_id(doc, id)].unrounded_layout().size;
            let width = chars * char + more;
            assert!(
                (size.width - width).abs() < 0.1 && (size.height - height).abs() < 0.1,
                "{id}: {} x {}, not {width} x {height}",
                size.width,
                size.height
            );
        };
        near(&doc, "t", 6.0, 0.0, 36.0);
        near(&doc, "p", 5.0, 0.0, 18.0);
        near(&doc, "w", 0.0, 200.0, 36.0);
        near(&doc, "f", 0.0, 60.0, 54.0);
        near(&doc, "m", 5.0, 0.0, 36.0);
        near(&doc, "i", 4.0, 0.0, 18.0);
        near(&doc, "e", 0.0, 1.0, 18.0);
        near(&doc, "q", 3.0, 0.0, 18.0);
        let arrow = if cfg!(target_os = "macos") {
            12.0
        } else {
            16.0
        };
        near(&doc, "s", 1.0, 4.0 + arrow, 20.0);
        near(&doc, "l", 1.0, 4.0, 5.0 * (1228.0 / 64.0 + 1.0));
        near(&doc, "n", 0.0, 0.0, 0.0);
        near(&doc, "o", 0.0, 97.0 + 4.0 + arrow, 20.0);

        use markup5ever::{QualName, local_name, ns};
        let value = QualName::new(None, ns!(), local_name!("value"));
        let input = by_id(&doc, "i");
        doc.mutate().set_attribute(input, value.clone(), "abcdefgh");
        doc.resolve(0.0);
        near(&doc, "i", 8.0, 0.0, 18.0);
        doc.mutate().clear_attribute(input, value);
        doc.resolve(0.0);
        near(&doc, "i", 0.0, 1.0, 18.0);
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
            (0.0..1.0 / 64.0).contains(&(label + 4.0 - width)),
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

    /// Chrome 159: a percentage of the height of a box that is as high as its contents is `auto`,
    /// however much room there is around that
    #[test]
    fn a_percentage_of_the_height_of_an_inline_block_needs_one() {
        let canvas = |style: &str, size: (f64, f64)| {
            let html = format!(
                "<style>body {{ margin: 0; font-size: 0 }}</style><div style='height: 120px'>
                 <div style='{style}'><canvas id=c width=60 height=30 style='height: 50%'></canvas></div></div>"
            );
            sizes(&html, &[("c", size.0, size.1, true)]);
        };
        for style in [
            "display: inline-block",
            "display: inline-block; min-height: 100px",
            "display: table",
            "display: table; min-height: 100px",
        ] {
            canvas(style, (60.0, 30.0));
        }
        canvas("display: inline-block; height: 100px", (100.0, 50.0));
        canvas("display: table; height: 100px", (100.0, 50.0));
    }
}
