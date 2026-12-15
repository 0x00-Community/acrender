use crate::traits::node_id::NodeId;
use acss::properties::keywords::BaselineSource;
use taffy::{
    AvailableSpace, CompactLength, CoreStyle as _, LayoutInput, LayoutPartialTree as _,
    MaybeMath as _, Overflow, ResolveOrZero as _, Size,
};

#[cfg(feature = "floats")]
use taffy::{BlockItemStyle as _, Clear, Float};

use acss_taffy::StyleFlags;

use crate::layout::LayoutPassState;
use crate::layout::display::{Display, DisplayInside};
use crate::layout::resolve_calc_value;
use crate::node::TextBrush;

/// Subtract a child's margins from the definite axes of the available space it is laid out in.
/// Taffy's convention is that the parent subtracts a child's margins from the available space
/// before passing it to the child, and that the child does not subtract them again.
fn subtract_margins(mut child_inputs: LayoutInput, margin: taffy::Rect<f32>) -> LayoutInput {
    child_inputs.available_space = child_inputs
        .available_space
        .maybe_sub(margin.sum_axes())
        .maybe_max(Size::ZERO);
    child_inputs
}

/// Layout inputs for an atomic inline box, with any sizing keyword on its `width` style
/// (`min-content`, `max-content`, `fit-content`, `fit-content(...)`, `stretch`) resolved
/// into the available space or known width the box is measured with.
pub(super) fn inline_box_inputs(
    width_style: taffy::Dimension,
    margin: taffy::Rect<f32>,
    child_inputs: LayoutInput,
) -> LayoutInput {
    let mut inputs = subtract_margins(child_inputs, margin);
    let stretch_width = inputs.available_space.width.into_option();
    let percent_basis = child_inputs.parent_size.width;

    match width_style.tag() {
        CompactLength::MIN_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MinContent,
        CompactLength::MAX_CONTENT_TAG => inputs.available_space.width = AvailableSpace::MaxContent,
        CompactLength::FIT_CONTENT_PX_TAG => {
            inputs.available_space.width = AvailableSpace::Definite(width_style.value())
        }
        CompactLength::FIT_CONTENT_PERCENT_TAG => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(basis * width_style.value());
            }
        }
        CompactLength::FIT_CONTENT_KEYWORD_TAG => {
            if let Some(width) = stretch_width {
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ if width_style.is_fit_content_calc() => {
            if let Some(basis) = percent_basis {
                inputs.available_space.width =
                    AvailableSpace::Definite(resolve_calc_value(width_style.calc_value(), basis));
            }
        }
        CompactLength::STRETCH_TAG => {
            if let Some(width) = stretch_width {
                inputs.known_dimensions.width = Some(width);
                inputs.available_space.width = AvailableSpace::Definite(width);
            }
        }
        _ => {}
    }
    inputs
}

impl LayoutPassState<'_> {
    /// The out-of-flow positions for which an inline span between the inline box `box_id` and its
    /// inline root `root_id` is a containing block (as `SPAN_*_CB` flags)
    pub(super) fn inline_span_cb_flags(&self, root_id: NodeId, box_id: NodeId) -> StyleFlags {
        let root = &self.nodes[root_id];
        // The spans of an anonymous inline root are descendants of its parent
        let root_parent = root.is_anonymous().then_some(root.parent).flatten();

        let mut flags = StyleFlags::empty();
        let mut current = self.nodes[box_id].parent;
        while let Some(id) = current {
            if id == root_id || Some(id) == root_parent {
                return flags;
            }
            let ancestor = &self.nodes[id];
            if let Some(style) = ancestor.style() {
                if Display::from_acss(*style.groups.display()).is_inline_flow() {
                    let claims = acss_taffy::convert::inline_containing_block_claims(style);
                    if claims.absolute {
                        flags |= StyleFlags::SPAN_ABSOLUTE_CB;
                    }
                    if claims.fixed {
                        flags |= StyleFlags::SPAN_FIXED_CB;
                    }
                }
            }
            current = ancestor.parent;
        }
        StyleFlags::empty()
    }

    pub(super) fn size_inline_boxes(
        &mut self,
        layout: &mut parley::Layout<TextBrush>,
        parent_size: Size<Option<f32>>,
        child_inputs: LayoutInput,
        scale: f32,
    ) {
        let box_count = layout.inline_boxes().len();
        for index in 0..box_count {
            layout.edit_inline_box(index, |ibox| {
                // acrender: a span's edge: as wide as that side's margin + border + padding, no height
                if let Some(edge) = crate::node::InlineEdge::of(ibox.id) {
                    let style = self.child_layout_style(&self.nodes[edge.node]);
                    let side = |r: taffy::Rect<f32>| if edge.end { r.right } else { r.left };
                    // percentages: of the containing block's width (this inline container's content box)
                    let basis = child_inputs.parent_size;
                    let width = side(style.margin().resolve_or_zero(basis, resolve_calc_value))
                        + side(style.border().resolve_or_zero(basis, resolve_calc_value))
                        + side(style.padding().resolve_or_zero(basis, resolve_calc_value));
                    (ibox.width, ibox.height, ibox.baseline) = (width.max(0.0) * scale, 0.0, None);
                    return;
                }
                let style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                let margin = style
                    .margin()
                    .resolve_or_zero(parent_size, resolve_calc_value);

                #[cfg(feature = "floats")]
                let is_floated = style.float().is_floated();
                #[cfg(not(feature = "floats"))]
                let is_floated = false;

                let is_out_of_flow = style.position().is_out_of_flow();
                // `baseline-source: auto` selects the last baseline for inline-blocks and the first
                // for other atomic inlines. A block-axis scroll-container inline-block (except buttons)
                // instead uses its bottom margin edge, but only with `auto` (css-align-3 §9.1).
                // `overflow: clip` is not a scroll container. Exported scroll-container baselines
                // are clamped to the border box.
                // A layout-contained box is treated as having no baseline (css-contain-1 §3.3).
                let overflow = style.overflow();
                let box_style = &style.style.groups;
                let is_flow = matches!(
                    Display::from_acss(style.effective_display()).inside(),
                    DisplayInside::Flow | DisplayInside::FlowRoot
                );
                let baseline_source = *box_style.baseline_source();
                let uses_last_baseline = match baseline_source {
                    BaselineSource::Auto => is_flow,
                    BaselineSource::First => false,
                    BaselineSource::Last => true,
                };
                let is_scroll_container = !matches!(overflow.y, Overflow::Visible | Overflow::Clip);
                let is_block_axis_scroll_container = is_flow
                    && is_scroll_container
                    && !style
                        .flags
                        .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT);
                let contain_layout = match box_style.contain() {
                    acss::values::effects::Contain::None => false,
                    acss::values::effects::Contain::Strict
                    | acss::values::effects::Contain::Content => true,
                    acss::values::effects::Contain::Flags(f) => f.layout,
                };
                let exports_baseline = !(baseline_source == BaselineSource::Auto
                    && is_block_axis_scroll_container)
                    && !contain_layout;
                // acrender: Chrome lays a button's content out as one anonymous flex item, whose
                // block-end edge stands in for a baseline the content does not have: an empty
                // button or one holding only blocks sits on the baseline by its content box's
                // bottom, its padding and border below
                let synthesized_baseline_inset = style
                    .flags
                    .intersects(StyleFlags::IS_BUTTON | StyleFlags::IS_BUTTON_INPUT)
                    .then(|| {
                        let padding = style
                            .padding()
                            .resolve_or_zero(parent_size, resolve_calc_value);
                        let border = style
                            .border()
                            .resolve_or_zero(parent_size, resolve_calc_value);
                        padding.bottom + border.bottom
                    });
                let box_inputs = inline_box_inputs(style.size().width, margin, child_inputs);
                drop(style);

                if is_out_of_flow || is_floated {
                    ibox.width = 0.0;
                    ibox.height = 0.0;
                    ibox.baseline = None;
                } else {
                    let output =
                        self.compute_child_layout(taffy::NodeId::from(ibox.id), box_inputs);
                    ibox.width = (margin.left + margin.right + output.size.width) * scale;
                    ibox.baseline = if exports_baseline {
                        let baseline = if uses_last_baseline {
                            output.baselines.last.or(output.baselines.first)
                        } else {
                            output.baselines.first.or(output.baselines.last)
                        }
                        .or_else(|| {
                            synthesized_baseline_inset.map(|inset| output.size.height - inset)
                        });
                        baseline.map(|baseline| {
                            let baseline = if is_scroll_container {
                                baseline.clamp(0.0, output.size.height)
                            } else {
                                baseline
                            };
                            (margin.top + baseline) * scale
                        })
                    } else {
                        None
                    };
                    // Vertical margins adjust the space the box reserves in the line. A box with a
                    // baseline splits that space into ascent (`margin.top + baseline`) and descent
                    // (`margin.bottom + height - baseline`), either of which may be negative. A box
                    // without a baseline sits on the baseline and cannot reserve negative space.
                    // Kept finite: huge author lengths can sum to infinity, which is taller than
                    // the line breaker's `f32::MAX` height limit, and it then yields
                    // `MaxHeightExceeded` for this box forever without advancing.
                    let margin_box_height = margin.top + margin.bottom + output.size.height;
                    ibox.height = if ibox.baseline.is_some() {
                        (margin_box_height * scale).min(f32::MAX)
                    } else {
                        (margin_box_height.max(0.0) * scale).min(f32::MAX)
                    };
                }
            });
        }
    }

    #[cfg(feature = "floats")]
    pub(super) fn float_content_width(
        &mut self,
        layout: &mut parley::Layout<TextBrush>,
        available: AvailableSpace,
        parent_size: Size<Option<f32>>,
        child_inputs: LayoutInput,
        scale: f32,
    ) -> f32 {
        match available {
            AvailableSpace::Definite(_) => 0.0,
            AvailableSpace::MinContent => {
                let mut width: f32 = 0.0;
                for ibox in layout.floated_boxes() {
                    if crate::node::InlineEdge::of(ibox.id).is_some() {
                        continue;
                    }
                    let (is_floated, margin) = {
                        let style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                        (
                            style.float().is_floated(),
                            style
                                .margin()
                                .resolve_or_zero(parent_size, resolve_calc_value),
                        )
                    };

                    if is_floated {
                        let output = self.compute_child_layout(
                            taffy::NodeId::from(ibox.id),
                            subtract_margins(child_inputs, margin),
                        );
                        width = width.max(output.size.width + margin.left + margin.right);
                    }
                }

                width * scale
            }
            AvailableSpace::MaxContent => {
                // When computing a max-content size the available width is effectively
                // infinite, so floats never wrap onto a new "band" due to a lack of
                // horizontal space. They only move below preceding floats when the `clear`
                // property forces them to.
                //
                // Floats that share a band sit side-by-side and so their widths sum, whereas
                // floats pushed onto a new band (via `clear`) stack vertically and so we
                // take the maximum extent across bands rather than summing.
                let mut left_band: f32 = 0.0;
                let mut right_band: f32 = 0.0;
                let mut width: f32 = 0.0;
                for ibox in layout.floated_boxes() {
                    if crate::node::InlineEdge::of(ibox.id).is_some() {
                        continue;
                    }
                    let (float, clear, margin) = {
                        let style = self.child_layout_style(&self.nodes[NodeId::from_u64(ibox.id)]);
                        (
                            style.float(),
                            style.clear(),
                            style
                                .margin()
                                .resolve_or_zero(parent_size, resolve_calc_value),
                        )
                    };

                    if float.is_floated() {
                        if matches!(clear, Clear::Left | Clear::Both) {
                            left_band = 0.0;
                        }
                        if matches!(clear, Clear::Right | Clear::Both) {
                            right_band = 0.0;
                        }

                        let output = self.compute_child_layout(
                            taffy::NodeId::from(ibox.id),
                            subtract_margins(child_inputs, margin),
                        );
                        let box_width = output.size.width + margin.left + margin.right;

                        match float {
                            Float::Left => left_band += box_width,
                            Float::Right => right_band += box_width,
                            Float::None => {}
                        }
                        width = width.max(left_band + right_band);
                    }
                }

                width * scale
            }
        }
    }
}
