use crate::maps::HashMap;
use std::sync::PoisonError;

use crate::traits::node_id::NodeId;
use acss::properties::keywords::{self, TextWrapStyle};
use parley::{AlignmentOptions, IndentOptions};
use taffy::{
    AvailableSpace, AxisStaticPosition, BlockContainerStyle, BlockContext, BlockFormattingContext,
    BoxSizing, CollapsibleMarginSet, CoreStyle as _, Direction, LayoutInput, LayoutOutput,
    LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, OofCandidate, OofCandidates,
    OofItemStyle, OofPositioningArea, Overflow, Point, RequestedAxis, ResolveOrZero as _, RunMode,
    Size, SizingMode,
};

use parley::YieldData;
#[cfg(feature = "floats")]
use taffy::{BlockItemStyle as _, Float};

use crate::acss_to_parley;
use crate::layout::LayoutPassState;
use crate::layout::construct;
use crate::layout::display::{Display, DisplayInside, DisplayOutside};
use crate::layout::resolve_calc_value;
use crate::layout::text_box::Trim;

use super::boxes::inline_box_inputs;
#[cfg(feature = "floats")]
use super::floats::{ClearingBreaks, LinesBesideFloats};

impl LayoutPassState<'_> {
    pub(crate) fn compute_inline_layout(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: Option<&mut BlockContext<'_>>,
    ) -> taffy::LayoutOutput {
        let LayoutInput {
            known_dimensions,
            parent_size,
            run_mode,
            ..
        } = inputs;
        let mut style = self.layout_style_of(&self.nodes[node_id]);
        style.set_percent_basis(self.orthogonal_percent_basis_of(node_id));
        if self.leaves_out_height_limits(node_id) {
            style.flags |= acss_taffy::StyleFlags::NO_HEIGHT_LIMITS;
        }

        // Pull these out earlier to avoid borrowing issues
        let is_scroll_container =
            style.overflow().x.is_scroll_container() || style.overflow().y.is_scroll_container();
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let padding_border_size = (padding + border).sum_axes();
        let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            padding_border_size
        } else {
            Size::ZERO
        };

        // Resolve node's preferred/min/max sizes (width/heights) against the available space (percentages resolve to pixel values)
        // For ContentSize mode, we pretend that the node has no size styles as these should be ignored.
        let (clamped_style_size, min_size, max_size, _aspect_ratio) = match inputs.sizing_mode {
            SizingMode::ContentSize => {
                let node_size = known_dimensions;
                let node_min_size = Size::NONE;
                let node_max_size = Size::NONE;
                (node_size, node_min_size, node_max_size, None)
            }
            SizingMode::InherentSize => {
                let aspect_ratio = style.aspect_ratio();
                let style_size = style
                    .size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_min_size = style
                    .min_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_max_size = style
                    .max_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_add(box_sizing_adjustment);

                let node_size =
                    known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
                (node_size, style_min_size, style_max_size, aspect_ratio)
            }
        };

        // If both min and max in a given axis are set and max <= min then this determines the size in that axis
        let min_max_definite_size = min_size.zip_map(max_size, |min, max| match (min, max) {
            (Some(min), Some(max)) if max <= min => Some(min),
            _ => None,
        });

        let styled_based_known_dimensions = known_dimensions
            .or(min_max_definite_size)
            .or(clamped_style_size)
            .maybe_max(padding_border_size);

        // Short-circuit layout if the container's size is fully determined by the container's size and the run mode
        // is ComputeSize (and thus the container's size is all that we're interested in)
        if run_mode == RunMode::ComputeSize {
            if let Size {
                width: Some(width),
                height: Some(height),
            } = styled_based_known_dimensions
            {
                return LayoutOutput::from_outer_size(Size { width, height });
            }
        }

        drop(style);

        // Unwrap the block formatting context if one was passed, or else create a new one
        match block_ctx {
            Some(inherited_bfc) if !is_scroll_container => self.compute_inline_layout_inner(
                node_id,
                LayoutInput {
                    known_dimensions: styled_based_known_dimensions,
                    ..inputs
                },
                inherited_bfc,
            ),
            _ => {
                let mut root_bfc = BlockFormattingContext::new();
                let mut root_ctx = root_bfc.root_block_context();
                self.compute_inline_layout_inner(
                    node_id,
                    LayoutInput {
                        known_dimensions: styled_based_known_dimensions,
                        ..inputs
                    },
                    &mut root_ctx,
                )
            }
        }
    }

    fn compute_inline_layout_inner(
        &mut self,
        node_id: NodeId,
        inputs: taffy::tree::LayoutInput,
        block_ctx: &mut BlockContext<'_>,
    ) -> taffy::LayoutOutput {
        let scale = self.viewport.scale();
        let LayoutInput {
            known_dimensions,
            parent_size,
            available_space,
            sizing_mode,
            ..
        } = inputs;

        // Take inline layout to satisfy borrow checker
        let mut inline_layout = self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .take_inline_layout()
            .unwrap();

        // acrender: whether the first line is still to be found out, which has styles of its own (it is
        // known when the lines are only moved to their columns)
        let only_moved = (self.line_places.as_ref()).is_some_and(|places| places.root == node_id);
        if !only_moved {
            self.open_lines(node_id, &mut inline_layout);
        }
        let mut first_line = !only_moved && self.open_first_line(node_id, &mut inline_layout);

        let mut style = self.layout_style_of(&self.nodes[node_id]);
        style.set_percent_basis(self.orthogonal_percent_basis_of(node_id));
        if self.leaves_out_height_limits(node_id) {
            style.flags |= acss_taffy::StyleFlags::NO_HEIGHT_LIMITS;
        }

        // Note: both horizontal and vertical percentage padding/borders are resolved against the container's inline size (i.e. width).
        // This is not a bug, but is how CSS is specified (see: https://developer.mozilla.org/en-US/docs/Web/CSS/padding#values)
        let padding = style
            .padding()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let border = style
            .border()
            .resolve_or_zero(parent_size.width, resolve_calc_value);
        let container_pb = padding + border;
        let pb_sum = container_pb.sum_axes();
        let box_sizing_adjustment = if style.box_sizing() == BoxSizing::ContentBox {
            pb_sum
        } else {
            Size::ZERO
        };

        // Scrollbar gutters are reserved when the `overflow` property is set to `Overflow::Scroll`.
        // However, the axis are switched (transposed) because a node that scrolls vertically needs
        // *horizontal* space to be reserved for a scrollbar
        let scrollbar_gutter = style.overflow().transpose().map(|overflow| match overflow {
            Overflow::Scroll => style.scrollbar_width(),
            _ => 0.0,
        });
        let mut content_box_inset = container_pb;
        // acrender: at the end of the lines
        let gutter = match style.direction() {
            taffy::Direction::Rtl => (scrollbar_gutter.x, 0.0),
            taffy::Direction::Ltr => (0.0, scrollbar_gutter.x),
        };
        content_box_inset.left += gutter.0;
        content_box_inset.right += gutter.1;
        content_box_inset.bottom += scrollbar_gutter.y;
        // acrender: the lines are as far from the edges as the scrollbars leave them
        let container_pb = content_box_inset;

        let container_direction = style.direction();
        let is_scroll_container =
            style.overflow().x.is_scroll_container() || style.overflow().y.is_scroll_container();
        let has_styles_preventing_being_collapsed_through = !style.is_block()
            || is_scroll_container
            || style.position().is_out_of_flow()
            || padding.top > 0.0
            || padding.bottom > 0.0
            || border.top > 0.0
            || border.bottom > 0.0;
        // || matches!(node_size.height, Some(h) if h > 0.0)
        // || matches!(node_min_size.height, Some(h) if h > 0.0)
        // || !inline_layout.text.is_empty();
        // || inline_layout.layout.inline_boxes().len() > 0;

        // Resolve node's preferred/min/max sizes (width/heights) against the available space (percentages resolve to pixel values)
        // For ContentSize mode, we pretend that the node has no size styles as these should be ignored.
        let (node_size, node_min_size, node_max_size, aspect_ratio) = match sizing_mode {
            SizingMode::ContentSize => {
                let node_size = known_dimensions;
                let node_min_size = Size::NONE;
                let node_max_size = Size::NONE;
                (node_size, node_min_size, node_max_size, None)
            }
            SizingMode::InherentSize => {
                let aspect_ratio = style.aspect_ratio();
                let style_size = style
                    .size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_min_size = style
                    .min_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_apply_aspect_ratio(aspect_ratio)
                    .maybe_add(box_sizing_adjustment);
                let style_max_size = style
                    .max_size()
                    .maybe_resolve(parent_size, resolve_calc_value)
                    .maybe_add(box_sizing_adjustment);

                let node_size =
                    known_dimensions.or(style_size.maybe_clamp(style_min_size, style_max_size));
                (node_size, style_min_size, style_max_size, aspect_ratio)
            }
        };

        // acrender: where the marks over the first line may be, over the box
        let margin_above = match has_styles_preventing_being_collapsed_through {
            true if border.top > 0.0 || !style.is_block() || is_scroll_container => 0.0,
            _ => {
                style
                    .margin()
                    .resolve_or_zero(parent_size.width, resolve_calc_value)
                    .top
            }
        }
        .max(0.0);
        let has_height = !style.size().height.is_auto();
        let suppresses_baseline = style.contain().suppresses_baseline();
        drop(style);

        // Compute available space
        let available_space = Size {
            width: known_dimensions
                .width
                .map(AvailableSpace::from)
                .unwrap_or(available_space.width)
                .maybe_set(known_dimensions.width)
                .maybe_set(node_size.width)
                .map_definite_value(|size| {
                    (size.maybe_clamp(node_min_size.width, node_max_size.width)
                        - content_box_inset.horizontal_axis_sum())
                    .max(0.0)
                }),
            height: known_dimensions
                .height
                .map(AvailableSpace::from)
                .unwrap_or(available_space.height)
                .maybe_set(known_dimensions.height)
                .maybe_set(node_size.height)
                .map_definite_value(|size| {
                    (size.maybe_clamp(node_min_size.height, node_max_size.height)
                        - content_box_inset.vertical_axis_sum())
                    .max(0.0)
                }),
        };

        // acrender: the width of a box sized by its content is not known to the percentages of what
        // is in it while the content is measured (css-sizing-3 §5.2.1): `width: 100%` is `auto`
        // then, and is of the width that comes out when the boxes are laid out
        let by_content = known_dimensions.width.is_none()
            && node_size.width.is_none()
            && self.has_percentage_boxes(&inline_layout.layout);

        // Compute size of inline boxes
        let mut child_inputs = taffy::tree::LayoutInput {
            known_dimensions: Size::NONE,
            available_space,
            sizing_mode: SizingMode::InherentSize,
            parent_size: Size {
                width: match by_content {
                    true => None,
                    false => available_space.width.into_option(),
                },
                // Anonymous blocks do not establish the containing block for percentages.
                // acrender: (the box of a pseudo-element, which may have a height, does)
                height: if self.nodes[node_id].is_anonymous()
                    && !self.nodes[node_id].is_table_cell()
                    && !has_height
                {
                    parent_size.height
                } else if known_dimensions.height.is_some()
                    && !inputs.known_dimensions_are_definite.height
                    || known_dimensions.height.or(node_size.height).is_none()
                {
                    // acrender: (a table cell as high as its row, a stretched flex item, a box as
                    // high as its contents, whatever the room for them)
                    None
                } else {
                    available_space.height.into_option()
                },
            },
            // Atomic inlines (e.g. inline-block) establish independent formatting
            // contexts: their margins never collapse with their children's margins.
            vertical_margins_are_collapsible: taffy::Line::FALSE,
            ..inputs
        };
        // (they are laid out once that width is known)
        let sized_again = by_content && available_space.width.is_definite();
        let first_inputs = match sized_again {
            true => LayoutInput {
                run_mode: RunMode::ComputeSize,
                axis: RequestedAxis::Horizontal,
                ..child_inputs
            },
            false => child_inputs,
        };
        // acrender: (the lines there are stay those of the boxes they were broken with)
        let finds_width =
            inputs.run_mode == RunMode::ComputeSize && inputs.axis == RequestedAxis::Horizontal;
        let sizes_in_lines: Vec<_> = match finds_width {
            true => (inline_layout.layout.inline_boxes())
                .map(|ibox| (ibox.width, ibox.height, ibox.baseline))
                .collect(),
            false => Vec::new(),
        };
        self.size_inline_boxes(
            &mut inline_layout.layout,
            (
                inline_layout.rtl_edges.as_deref(),
                &inline_layout.rubies,
                (
                    &inline_layout.on_middle,
                    &inline_layout.middles,
                    &inline_layout.raised,
                ),
            ),
            first_inputs,
            scale,
        );

        // acrender: no line ends with a hyphen until they are broken (they are already when they are
        // only moved to their columns)
        if !only_moved {
            super::hyphens::hide(&mut inline_layout);
            self.settle_rubies(node_id, &mut inline_layout, child_inputs);
        }

        let is_annotation = super::ruby::is_annotation(&self.nodes, &self.nodes[node_id]);

        // the indent (unzoomed, resolved later against the line width) and its zoom
        let (text_indent, indent_zoom, indent_options) = self.nodes[node_id]
            .style()
            .map(|s| {
                let text_indent = s.groups.text_indent();
                let options = IndentOptions {
                    each_line: text_indent.each_line,
                    hanging: text_indent.hanging,
                };
                (text_indent.length.clone(), s.effective_zoom(), options)
            })
            // acrender: the lines behind a block have none of their container, whose first line is
            // before them
            .filter(|(_, _, options)| {
                options.each_line || options.hanging || !self.is_behind_a_box(node_id)
            })
            .unwrap_or((
                acss::values::calc::ComputedLp::Px(0.0),
                1.0,
                IndentOptions {
                    each_line: false,
                    hanging: false,
                },
            ));
        // Percentage indents do not contribute to intrinsic widths.
        // acrender: nor does one of a line that is not there, with no more than boxes out of the flow
        let no_line = inline_layout.text.is_empty() && {
            let mut boxes = inline_layout.layout.inline_boxes();
            boxes.all(|ibox| {
                let node = NodeId::from_u64(ibox.id);
                crate::node::InlineEdge::of(ibox.id).is_none()
                    && self
                        .nodes
                        .get(node)
                        .is_some_and(crate::Node::is_out_of_flow)
            })
        };
        let intrinsic_indent = match is_annotation || no_line {
            true => 0.0,
            false => text_indent.resolve(0.0) * indent_zoom * scale,
        };
        if known_dimensions.width.is_none() {
            let indent = (intrinsic_indent, indent_options);
            self.settle_tabs(node_id, &mut inline_layout, None, indent);
        }
        inline_layout
            .layout
            .set_text_indent(intrinsic_indent, indent_options);

        // acrender: an initial letter is as large as what it shows
        let ink = (self.nodes.initial_letter(node_id).is_some())
            .then(|| super::initial_letter::ink(&mut inline_layout.layout, &inline_layout.upright));
        // (its own indent is on the side the lines start at)
        let frame = self.frame();
        let rtl = container_direction.is_rtl() != frame.line_left_is_bottom();
        if let Some((letter, (ink, indent, end))) = self.nodes.initial_letter_mut(node_id).zip(ink)
        {
            let out = if rtl {
                ink.right - end
            } else {
                indent - ink.left
            };
            letter.out = (out / scale).max(0.0);
        }
        let letter_indent = ink.map_or(0.0, |(_, indent, _)| indent);
        let ink = ink.map(|(ink, ..)| ink);

        let pbw = container_pb.horizontal_components().sum() * scale;
        let width = known_dimensions
            .width
            .map(|w| (w * scale) - pbw)
            .or(ink.map(|ink| ink.right - ink.left + letter_indent))
            .unwrap_or_else(|| {
                // TODO: Cache content widths.
                //
                // This is a little tricky as the size of the inline boxes may depend on whether we are sizing under
                // and a min-content or max-content constraint. So if we want to compute both widths in one pass then
                // we need to store both a min-content and max-content size on each box.
                // acrender: without inline boxes they only depend on the text and the style, so the
                // cached widths hold (cleared with the layout cache, see Node::invalidate_layout_cache)
                // acrender: a file input is as wide by itself whatever it shows
                let content_sizes = if let Some(width) = file_input_width(self, node_id) {
                    parley::ContentWidths {
                        min: width * scale,
                        max: width * scale,
                    }
                } else if inline_layout.layout.inline_boxes().len() == 0 {
                    inline_layout.content_widths()
                } else {
                    let widths = super::hyphens::content_widths(&mut inline_layout);
                    let widths = super::clones::content_widths(&inline_layout, widths);
                    super::ruby::content_widths(&mut inline_layout, widths)
                };
                // acrender: (an annotation is spread in the room it has)
                let spread_by = inline_layout.rubies.spread_by() * scale;
                let content_sizes = match is_annotation {
                    true => parley::ContentWidths {
                        min: content_sizes.min - spread_by,
                        max: content_sizes.max - spread_by,
                    },
                    false => content_sizes,
                };
                let min_content_width = content_sizes.min;
                let max_content_width = content_sizes.max;

                #[cfg(feature = "floats")]
                let float_width = self.float_content_width(
                    &mut inline_layout.layout,
                    available_space.width,
                    child_inputs.parent_size,
                    child_inputs,
                    scale,
                );

                #[cfg(not(feature = "floats"))]
                let float_width = 0.0;

                let computed_width = match available_space.width {
                    AvailableSpace::MinContent => min_content_width.max(float_width),
                    AvailableSpace::MaxContent => max_content_width + float_width,
                    AvailableSpace::Definite(limit) => (limit * scale)
                        .min(max_content_width + float_width)
                        .max(min_content_width),
                };
                let computed_width = ceil_to_layout_unit(computed_width, scale);

                let style_width = node_size.width.map(|w| w * scale);
                let min_width = node_min_size.width.map(|w| w * scale);
                let max_width = node_max_size.width.map(|w| w * scale);

                (style_width)
                    .unwrap_or(computed_width + pbw)
                    .max(computed_width)
                    .maybe_clamp(min_width, max_width)
                    - pbw
            });

        // acrender: `text-box-trim`: how far over and under their baselines the first line starts and
        // the last one ends, and how much of a line of text alone is cut off by that
        let trim = match ink {
            Some(_) => Default::default(),
            None => self.nodes.text_box_trims.of(node_id),
        };
        let (cut_at, cut_of_strut) = match is_annotation {
            // (as high as the font, as an inline element is)
            true => (self.font_area(node_id), 0.0),
            false => self.lines_cut_at(node_id, trim),
        };
        #[cfg(feature = "floats")]
        let line_inset = taffy::Rect {
            top: container_pb.top - cut_of_strut,
            ..container_pb
        };

        #[cfg(not(feature = "floats"))]
        let _ = (block_ctx, cut_of_strut); // Suppress unused variable warning

        // Set block context width if this is a block context root
        #[cfg(feature = "floats")]
        let is_bfc_root = block_ctx.is_bfc_root();
        #[cfg(feature = "floats")]
        if is_bfc_root {
            block_ctx.set_width((width + pbw) / scale);
        }

        // Create sub-context to account for the inline layout's padding/border
        #[cfg(feature = "floats")]
        let outer_block_ctx = block_ctx;
        #[cfg(feature = "floats")]
        let mut block_ctx = outer_block_ctx.sub_context(
            line_inset.top,
            taffy::FloatInsets::new(container_pb.left, container_pb.right),
        );
        // block_ctx.apply_content_box_inset(taffy::FloatInsets::new(container_pb.left, container_pb.right));

        if finds_width {
            for (index, size) in sizes_in_lines.into_iter().enumerate() {
                (inline_layout.layout).edit_inline_box(index, |ibox| {
                    (ibox.width, ibox.height, ibox.baseline) = size;
                });
            }
            // Put layout back
            self.nodes[node_id]
                .data
                .downcast_element_mut()
                .unwrap()
                .inline_layout_data = Some(inline_layout);

            let measured_size = inputs.known_dimensions.unwrap_or(taffy::Size {
                width: ceil_to_layout_unit(width, scale) / scale,
                // Height is ignored if RequestedAxis if Horizontal
                height: 0.0,
            });

            let clamped_size = inputs
                .known_dimensions
                .or(node_size)
                .unwrap_or(measured_size + content_box_inset.sum_axes())
                .maybe_clamp(node_min_size, node_max_size)
                .maybe_max(container_pb.sum_axes().map(Some));

            return LayoutOutput::from_outer_size(clamped_size);
        }

        if sized_again {
            let gutter = content_box_inset.horizontal_axis_sum()
                - container_pb.horizontal_components().sum();
            let content_width = (width / scale - gutter).max(0.0);
            child_inputs.parent_size.width = Some(content_width);
            child_inputs.available_space.width = AvailableSpace::Definite(content_width);
            self.size_inline_boxes(
                &mut inline_layout.layout,
                (
                    inline_layout.rtl_edges.as_deref(),
                    &inline_layout.rubies,
                    (
                        &inline_layout.on_middle,
                        &inline_layout.middles,
                        &inline_layout.raised,
                    ),
                ),
                child_inputs,
                scale,
            );
        }
        #[cfg(feature = "floats")]
        let float_child_inputs = taffy::tree::LayoutInput {
            available_space: Size {
                width: AvailableSpace::Definite(width / scale),
                height: AvailableSpace::MaxContent,
            },
            parent_size: Size {
                width: Some(width / scale),
                ..child_inputs.parent_size
            },
            ..child_inputs
        };

        // acrender: measuring breaks the lines too (see `LayoutData::disturbed`)
        self.disturbances += 1;

        let resolved_text_indent = match is_annotation {
            true => 0.0,
            false => text_indent.resolve((width / scale).max(0.0) / indent_zoom) * indent_zoom,
        };
        // (the same tolerance as below)
        let indent = (resolved_text_indent * scale, indent_options);
        self.settle_tabs(
            node_id,
            &mut inline_layout,
            Some(width + super::slack(scale)),
            indent,
        );
        if is_annotation {
            self.spread_annotation(node_id, &mut inline_layout, width);
        }
        let (alignment, last_line_alignment) = self.nodes[node_id]
            .style()
            .map(|s| {
                (
                    acss_to_parley::text_align(s),
                    acss_to_parley::text_align_last(s),
                )
            })
            .unwrap_or((parley::layout::Alignment::Start, None));

        // acrender: an initial letter is where it shows, in the box's start (`ink`)
        let how = (self.nodes[node_id].style()).map_or(acss::values::TextJustify::Auto, |style| {
            *style.groups.text_justify()
        });
        let is_stretched = how != acss::values::TextJustify::None;
        let alignment = match ink {
            Some(_) => parley::layout::Alignment::Left,
            None if is_annotation => (self.nodes[node_id].style())
                .map_or(alignment, |style| super::ruby::alignment(style)),
            None if alignment == parley::Alignment::Justify && !is_stretched => {
                parley::Alignment::Start
            }
            None => alignment,
        };
        let last_line_alignment = last_line_alignment.map(|alignment| match alignment {
            parley::Alignment::Justify if !is_stretched => parley::Alignment::Start,
            _ => alignment,
        });
        // (last lines, and the others)
        let starts = [
            last_line_alignment.unwrap_or(match alignment {
                parley::Alignment::Justify => parley::Alignment::Start,
                _ => alignment,
            }),
            alignment,
        ]
        .map(|how| super::before_slack(how, inline_layout.layout.is_rtl(), scale));
        let before = if starts[0] == starts[1] {
            starts[0]
        } else {
            0.0
        };
        let set_lines = |layout: &mut parley::Layout<crate::node::TextBrush>| {
            layout.set_text_indent(resolved_text_indent * scale, indent_options);
            layout.set_alignment(
                alignment,
                AlignmentOptions {
                    align_when_overflowing: false,
                    last_line_alignment,
                },
            );
        };
        set_lines(&mut inline_layout.layout);

        // acrender: lines that must start at given offsets (`BaseDocument::set_line_starts`) end
        // early, at as many characters (see `next_forced_line`); the lines are broken again after
        // each one found, as it moves the lines after it
        let line_starts =
            std::mem::take(&mut self.nodes[node_id].element_data_mut().unwrap().line_starts);
        let mut forced_lines: Vec<(usize, u32)> = Vec::new();
        // acrender: and so do the lines of balanced text, once it is known how they come out
        // (not of a first line with other styles, which end where they do not fit)
        let mut balance = line_starts.is_empty()
            && !first_line
            && self.nodes[node_id].style().is_some_and(|style| {
                *style.groups.text_wrap_style() == TextWrapStyle::Balance
                    && acss_to_parley::text_wrap_mode(style) == parley::TextWrapMode::Wrap
            });
        // (what is narrow at the ends of lines is found out as they are broken)
        let trims_ends = !balance;
        let mut narrow_ends: Vec<usize> = Vec::new();
        let room = |height: f32| (height - content_box_inset.vertical_axis_sum()).max(0.0);
        let own_height = (inputs.known_dimensions.height)
            .or(node_size.height)
            .unwrap_or(f32::INFINITY)
            .maybe_clamp(node_min_size.height, node_max_size.height);
        let asked = self.asked_cut(node_id, own_height.is_finite().then(|| room(own_height)));
        let free = [padding.top + margin_above, padding.bottom].map(|room| room * scale);
        let turns_over = crate::node::LineSpace::is_upside_down(frame);
        let mut clamping = super::clamp::Clamping::new(asked, &inline_layout, (free, turns_over));
        let mut balanced_lines =
            |inline: &mut crate::node::TextLayout, clamping: &mut super::clamp::Clamping| {
                // (what shows of a text is balanced, not all of it)
                if !clamping.is_settled()
                    || !std::mem::take(&mut balance)
                    || inline.layout.len() < 2
                {
                    return Vec::new();
                }
                let widths = super::hyphens::content_widths(inline);
                let narrowest = super::clones::content_widths(inline, widths).min;
                let room = [narrowest, width];
                let lines = super::balance::balanced_lines(inline, clamping.cut(), room, scale);
                if let Some(last) = lines.last {
                    clamping.balanced(last);
                }
                lines.ends
            };

        // acrender: the lines are where they were broken before, moved to their columns
        let places = self.line_places.take_if(|places| places.root == node_id);
        if let Some(places) = &places {
            if crate::node::LineSpace::is_upside_down(frame) {
                let height = inline_layout.lines_height * scale;
                turn_over(&mut inline_layout, height, (width, scale));
            }
            place_lines(&mut inline_layout, &places.moved, width, scale);
            inline_layout.in_columns = true;
        } else if inputs.run_mode == RunMode::PerformLayout {
            self.nodes[node_id].layout_data_mut().lines_moved = false;
            inline_layout.laid_out_with = Some(inputs);
        }
        if places.is_none() {
            inline_layout.in_columns = false;
        }

        #[cfg(not(feature = "floats"))]
        while places.is_none() {
            // acrender: a shrink-to-fit box measured its max-content width, but the known width it is laid out at
            // comes back through percentages / padding sums in f32 (82.2 - 60.2 = 21.999998 for 22px of text):
            // the last word then wraps. Breaking only needs to tolerate that rounding, not any real overflow.
            let mut hyphens = super::hyphens::Lines::new(&inline_layout.hyphens);
            let mut clones = super::clones::Lines::new(
                (&inline_layout.clones, &inline_layout.text),
                &inline_layout.layout,
            );
            let text = &inline_layout.text;
            let mut spacing = super::spacing::Lines::new(&inline_layout.spacing, text, trims_ends);
            let mut breaker = inline_layout.layout.break_lines();
            let state = breaker.state_mut();
            state.set_line_x(before);
            state.set_layout_max_advance(width + super::slack(scale));
            state.set_line_max_advance(width + super::slack(scale));
            // acrender: where the line starts, and how long it can be
            let take = |breaker: &mut parley::layout::BreakLines<'_, crate::node::TextBrush>,
                        clones: &Option<super::clones::Lines<'_>>,
                        spacing: &Option<super::spacing::Lines<'_>>,
                        (clamping, line): (&super::clamp::Clamping, usize)| {
                let edges = super::clones::taken(clones.as_ref(), spacing.as_ref());
                let edges = clamping.taken(line, edges);
                edges.give(
                    breaker.state_mut(),
                    before,
                    width + super::slack(scale),
                    width + super::slack(scale),
                );
            };
            let mut lines_done = 0;
            if clamping.has_mark(0) {
                take(&mut breaker, &None, &None, (&clamping, 0));
            }
            if let Some(spacing) = &mut spacing {
                spacing.start(&breaker);
            }
            if let Some(hyphens) = &mut hyphens {
                hyphens.start(&breaker);
            }
            if let Some(clones) = &mut clones {
                clones.start(&breaker);
            }
            loop {
                let forced = forced_line(&forced_lines, lines_done);
                if let (Some(chars), Some(clones)) = (forced, &mut clones) {
                    clones.ends_after(lines_done, chars);
                }
                if forced.is_some() && clones.is_some() {
                    take(&mut breaker, &clones, &spacing, (&clamping, lines_done));
                }
                let broken = match forced {
                    Some(chars) => match breaker.break_next_with_length(chars) {
                        Some(()) => None,
                        None => break,
                    },
                    None => match breaker.break_next() {
                        Some(YieldData::LineBreak(line)) => Some(line),
                        Some(YieldData::FloatedBox(found)) => {
                            if let Some(spacing) = &mut spacing {
                                spacing.meets(&found);
                            }
                            if let Some(hyphens) = &mut hyphens {
                                hyphens.meets(&found);
                            }
                            if let Some(clones) = &mut clones {
                                clones.meets(&found);
                            }
                            continue;
                        }
                        Some(YieldData::MaxHeightExceeded(_)) => continue,
                        None => break,
                    },
                };
                if let (Some(line), Some(spacing)) = (&broken, &mut spacing)
                    && spacing.refuses(&mut breaker, line)
                {
                    if let Some(hyphens) = &mut hyphens {
                        hyphens.start(&breaker);
                    }
                    if let Some(clones) = &mut clones {
                        clones.start(&breaker);
                    }
                    continue;
                }
                if let Some(hyphens) = &mut hyphens {
                    if let Some(line) = &broken
                        && hyphens.refuses(&mut breaker, line)
                    {
                        continue;
                    }
                    breaker
                        .state_mut()
                        .set_line_max_advance(width + super::slack(scale));
                }
                if let Some(lines) = &mut clones {
                    let taken = spacing.as_ref().map_or(0.0, |spacing| spacing.taken());
                    let taken = clamping
                        .taken(lines_done, super::clones::Taken::of(taken))
                        .taken;
                    if let Some(line) = &broken
                        && lines.refuses(&mut breaker, line, width + super::slack(scale) - taken)
                    {
                        take(&mut breaker, &clones, &spacing, (&clamping, lines_done));
                        if let Some(hyphens) = &mut hyphens {
                            hyphens.start(&breaker);
                        }
                        if let Some(spacing) = &mut spacing {
                            spacing.start(&breaker);
                        }
                        continue;
                    }
                    lines.end(broken.as_ref());
                }
                if let Some(spacing) = &mut spacing {
                    spacing.end(broken.as_ref(), forced);
                }
                clamping.ended(lines_done, broken.as_ref());
                let marked = clamping.has_mark(lines_done) || clamping.has_mark(lines_done + 1);
                if clones.is_some() || spacing.is_some() || marked {
                    take(&mut breaker, &clones, &spacing, (&clamping, lines_done + 1));
                }
                if let Some(spacing) = &mut spacing {
                    spacing.start(&breaker);
                }
                if let Some(clones) = &mut clones {
                    clones.start(&breaker);
                }
                if let Some(hyphens) = &mut hyphens {
                    hyphens.start(&breaker);
                }
                lines_done += 1;
                if first_line {
                    break;
                }
            }
            breaker.finish();
            inline_layout.moved_lines = Vec::new();
            narrow_ends.extend(spacing.into_iter().flat_map(|spacing| spacing.found()));
            if std::mem::take(&mut first_line)
                && let Some(chars) = self.close_first_line(
                    node_id,
                    &mut inline_layout,
                    child_inputs,
                    (width, indent),
                )
            {
                forced_lines = vec![(0, chars)];
                set_lines(&mut inline_layout.layout);
                continue;
            }
            if next_forced_line(&inline_layout, &line_starts, &mut forced_lines) {
                continue;
            }
            if forced_lines.is_empty() && super::ruby::bar(&mut inline_layout) {
                continue;
            }
            let balanced = balanced_lines(&mut inline_layout, &mut clamping);
            if balanced.is_empty() {
                let settled = match inputs.run_mode {
                    taffy::RunMode::PerformLayout => self.settle_hyphens(
                        node_id,
                        &mut inline_layout,
                        child_inputs,
                        (width, indent),
                    ),
                    _ => None,
                };
                if let Some(ends) = settled {
                    forced_lines = ends;
                    set_lines(&mut inline_layout.layout);
                    continue;
                }
                narrow_ends.sort_unstable();
                if let Some(ends) = self.trim_lines(
                    node_id,
                    &mut inline_layout,
                    &narrow_ends,
                    child_inputs,
                    (width, indent),
                ) {
                    forced_lines = ends;
                    set_lines(&mut inline_layout.layout);
                    continue;
                }
                if clamping.goes_on(&mut inline_layout, &mut forced_lines, (width, scale)) {
                    continue;
                }
                let balanced = balanced_lines(&mut inline_layout, &mut clamping);
                if !balanced.is_empty() {
                    forced_lines = balanced;
                    continue;
                }
                if clamping.gives_up_line(&mut inline_layout, scale) {
                    continue;
                }
                break;
            }
            forced_lines = balanced;
        }

        // Out-of-flow candidates bubbled up from this container and its in-flow subtree.
        // These are laid out by the out-of-flow positioning pass (`compute_oof_layout`).
        let mut oof_candidates = OofCandidates::new();

        #[cfg(feature = "floats")]
        let wraps = self.nodes[node_id].style().is_none_or(|style| {
            acss_to_parley::text_wrap_mode(style) == parley::TextWrapMode::Wrap
        });

        // acrender: how many floats are placed before the lines are broken again, and where the first
        // line goes then, once it is known
        #[cfg(feature = "floats")]
        let mut placed_before: Option<usize> = None;
        #[cfg(feature = "floats")]
        let mut first_top: Option<f32> = None;

        // acrender: where the room beside the floats starts and how wide it is for each box out of
        // the flow, as it is met (CSS pixels), in a root that has no text
        #[cfg(feature = "floats")]
        let mut rooms: Vec<(u64, f32, f32)> = Vec::new();
        #[cfg(not(feature = "floats"))]
        let rooms: Vec<(u64, f32, f32)> = Vec::new();

        // Perform inline layout
        // acrender: the room left above lines that moved down past floats, and above the last line
        #[cfg(feature = "floats")]
        let (skipped, skipped_last, cleared) = loop {
            if places.is_some() {
                break (0.0, 0.0, f32::NEG_INFINITY);
            }
            // acrender: a float is placed once, the first time the lines are broken; later times
            // (with forced lines, which come before any float, or once the first line is known) take
            // the room it left
            let placed_letter = (placed_before.map(|_| &inline_layout.layout))
                .and_then(|layout| self.initial_letter_of(layout));
            let first_cut = match self.initial_letter_of(&inline_layout.layout) {
                Some(_) => 0.0,
                None => cut_of_strut,
            };
            let mut lines =
                LinesBesideFloats::new(width, scale, wraps, first_cut, self.float_shapes.clone());
            lines.before = before;
            lines.is_rtl = container_direction.is_rtl();
            lines.is_mirrored = frame.line_left_is_bottom();
            lines.letter = ink.map(|ink| if rtl { 0.0 } else { letter_indent } - ink.left);
            let mut hyphens = super::hyphens::Lines::new(&inline_layout.hyphens);
            let mut clones = super::clones::Lines::new(
                (&inline_layout.clones, &inline_layout.text),
                &inline_layout.layout,
            );
            let text = &inline_layout.text;
            let mut spacing = super::spacing::Lines::new(&inline_layout.spacing, text, trims_ends);
            let mut clearing = ClearingBreaks::of(self, &inline_layout.breaks);
            let mut breaker = inline_layout.layout.break_lines();
            breaker
                .state_mut()
                .set_layout_max_advance(width + super::slack(scale));
            lines.edges = clamping.taken(0, lines.edges);
            lines.start(&mut breaker, &block_ctx, taffy::Clear::None);
            if let Some(top) = first_top
                && top > lines.slot.y
            {
                lines.move_down(&mut breaker, &block_ctx, top);
            }
            if let Some(hyphens) = &mut hyphens {
                hyphens.start(&breaker);
            }

            if let Some(letter) = placed_letter {
                let inputs = (float_child_inputs, container_direction);
                self.meet_initial_letter(letter, (&mut lines, &mut breaker), inputs, &block_ctx);
            }

            if let Some(clones) = &mut clones {
                clones.start(&breaker);
            }
            if let Some(spacing) = &mut spacing {
                spacing.start(&breaker);
            }

            let mut lines_done = 0;
            let (mut moved_lines, mut end_of_line) = (Vec::new(), 0.0);
            loop {
                let forced = forced_line(&forced_lines, lines_done);
                if let (Some(chars), Some(clones)) = (forced, &mut clones) {
                    clones.ends_after(lines_done, chars);
                    lines.edges = super::clones::taken(Some(clones), spacing.as_ref());
                    lines.edges = clamping.taken(lines_done, lines.edges);
                    lines.take(&mut breaker);
                }
                let yield_data = match forced {
                    Some(chars) => match breaker.break_next_with_length(chars) {
                        Some(()) => None,
                        None => break,
                    },
                    None => match breaker.break_next() {
                        Some(yield_data) => Some(yield_data),
                        None => break,
                    },
                };
                let line = match yield_data {
                    Some(YieldData::MaxHeightExceeded(_)) => continue,
                    Some(YieldData::FloatedBox(found)) => {
                        if crate::node::InlineEdge::punctuation_of(found.id).is_some() {
                            if let Some(spacing) = &mut spacing {
                                spacing.meets(&found);
                            }
                            continue;
                        }
                        if (hyphens.as_mut()).is_some_and(|hyphens| hyphens.meets(&found)) {
                            continue;
                        }
                        if (clones.as_mut()).is_some_and(|clones| clones.meets(&found)) {
                            continue;
                        }
                        let float = NodeId::from_u64(found.id);
                        let is_placed = placed_before.is_some_and(|placed| found.index < placed);
                        if is_placed || lines.has_placed(found.index) {
                            continue;
                        }
                        if (spacing.as_mut()).is_some_and(|spacing| spacing.gives_up(&mut breaker))
                        {
                            if let Some(hyphens) = &mut hyphens {
                                hyphens.start(&breaker);
                            }
                            if let Some(clones) = &mut clones {
                                clones.start(&breaker);
                            }
                            continue;
                        }
                        if let Some(mut letter) = self.initial_letter_in_line(float) {
                            letter.place = None;
                            self.meet_initial_letter(
                                (float, letter),
                                (&mut lines, &mut breaker),
                                (float_child_inputs, container_direction),
                                &block_ctx,
                            );
                            lines.placed = found.index + 1;
                            continue;
                        }
                        let Some(float) =
                            self.measure_float(float, float_child_inputs, container_direction)
                        else {
                            let is_met = rooms.iter().any(|(id, ..)| *id == found.id);
                            if inline_layout.text.is_empty() && !is_met {
                                rooms.push((found.id, lines.slot.x, lines.slot.width));
                            }
                            continue;
                        };
                        let indented = lines_done == 0 && !indent_options.hanging;
                        let indent = if indented { resolved_text_indent } else { 0.0 };
                        // A float met in a line that has no room left for it beside its text goes
                        // below that line, and so do the ones after it (CSS2 §9.5.1, rules 5 and 6)
                        if lines.waits(&breaker, found.advance, indent, &float) {
                            lines.waiting.push((found.index, float));
                            continue;
                        }
                        let top = lines.top();
                        let candidates = &mut oof_candidates;
                        self.place_float(float, top, line_inset, &mut block_ctx, candidates);
                        lines.placed = found.index + 1;
                        lines.look_again(&mut breaker, &block_ctx, found.advance);
                        continue;
                    }
                    Some(YieldData::LineBreak(line)) => Some(line),
                    None => None,
                };

                if let (Some(line), Some(spacing)) = (&line, &mut spacing)
                    && spacing.refuses(&mut breaker, line)
                {
                    if let Some(hyphens) = &mut hyphens {
                        hyphens.start(&breaker);
                    }
                    if let Some(clones) = &mut clones {
                        clones.start(&breaker);
                    }
                    continue;
                }
                if let (Some(line), Some(hyphens)) = (&line, &mut hyphens)
                    && hyphens.refuses(&mut breaker, line)
                {
                    continue;
                }
                if let (Some(line), Some(clones)) = (&line, &mut clones)
                    && clones.refuses(&mut breaker, line, lines.all_room())
                {
                    lines.edges = super::clones::taken(Some(clones), spacing.as_ref());
                    lines.edges = clamping.taken(lines_done, lines.edges);
                    lines.waiting.clear();
                    lines.take(&mut breaker);
                    if let Some(hyphens) = &mut hyphens {
                        hyphens.start(&breaker);
                    }
                    if let Some(spacing) = &mut spacing {
                        spacing.start(&breaker);
                    }
                    continue;
                }
                let hyphen = (line.as_ref().zip(hyphens.as_ref()))
                    .map_or(0.0, |(line, hyphens)| hyphens.adds(line))
                    - spacing.as_ref().map_or(0.0, |spacing| spacing.trimmed());
                // acrender: a line that has no room beside its initial letter goes below that
                if let Some(line) = &line
                    && lines.initial.is_some()
                    && lines.fits_letter(line, hyphen).is_none()
                {
                    let candidates = &mut oof_candidates;
                    let place = (line_inset, &mut block_ctx, candidates);
                    self.place_initial_letter(&mut lines, 0.0, place);
                    lines.break_again(&mut breaker, &block_ctx);
                    if let Some(hyphens) = &mut hyphens {
                        hyphens.start(&breaker);
                    }
                    if let Some(clones) = &mut clones {
                        clones.start(&breaker);
                    }
                    if let Some(spacing) = &mut spacing {
                        spacing.start(&breaker);
                    }
                    continue;
                }
                // (a line does not go below floats that its mark alone fits beside)
                if let Some(line) = &line
                    && let enough = clamping.enough(lines_done)
                    && lines.moves_down(&mut breaker, &block_ctx, line, hyphen, enough)
                {
                    if let Some(hyphens) = &mut hyphens {
                        hyphens.start(&breaker);
                    }
                    if let Some(clones) = &mut clones {
                        clones.start(&breaker);
                    }
                    if let Some(spacing) = &mut spacing {
                        spacing.start(&breaker);
                    }
                    continue;
                }
                clamping.ended(lines_done, line.as_ref());
                if let Some(line) = line.as_ref().filter(|it| it.line_y_start != end_of_line) {
                    moved_lines.push((lines_done, line.line_y_start));
                }
                end_of_line = breaker.state().line_y();
                lines_done += 1;
                if lines.initial.is_some() {
                    let left = (line.as_ref()).and_then(|line| lines.fits_letter(line, hyphen));
                    let last = breaker.is_done().then_some(last_line_alignment).flatten();
                    let alignment = last.unwrap_or(alignment);
                    let rtl = container_direction.is_rtl();
                    let moved = super::initial_letter::aligned(alignment, rtl, left.unwrap_or(0.0));
                    let indent = if indent_options.hanging {
                        0.0
                    } else {
                        resolved_text_indent
                    };
                    let place = (line_inset, &mut block_ctx, &mut oof_candidates);
                    self.place_initial_letter(&mut lines, moved + indent, place);
                }
                let top = lines.slot.y;
                let bottom = breaker.state().line_y() as f32 / scale;
                for (index, float) in std::mem::take(&mut lines.waiting) {
                    let candidates = &mut oof_candidates;
                    self.place_float(float, bottom, line_inset, &mut block_ctx, candidates);
                    lines.placed = index + 1;
                }
                if let Some(spacing) = &mut spacing {
                    spacing.end(line.as_ref(), forced);
                }
                if first_line {
                    first_top = Some(top);
                    break;
                }
                if let Some(clones) = &mut clones {
                    clones.end(line.as_ref());
                }
                lines.edges = super::clones::taken(clones.as_ref(), spacing.as_ref());
                lines.edges = clamping.taken(lines_done, lines.edges);
                let clear = clearing.after(line.as_ref(), forced, &inline_layout.text);
                lines.start(&mut breaker, &block_ctx, clear);
                if let Some(hyphens) = &mut hyphens {
                    hyphens.start(&breaker);
                }
                if let Some(clones) = &mut clones {
                    clones.start(&breaker);
                }
                if let Some(spacing) = &mut spacing {
                    spacing.start(&breaker);
                }
            }
            breaker.finish();
            inline_layout.moved_lines = moved_lines;
            narrow_ends.extend(spacing.into_iter().flat_map(|spacing| spacing.found()));
            if std::mem::take(&mut first_line)
                && let Some(chars) = self.close_first_line(
                    node_id,
                    &mut inline_layout,
                    child_inputs,
                    (width, indent),
                )
            {
                forced_lines = vec![(0, chars)];
                placed_before = Some(lines.placed);
                set_lines(&mut inline_layout.layout);
                continue;
            }
            placed_before = Some(usize::MAX);
            if next_forced_line(&inline_layout, &line_starts, &mut forced_lines) {
                continue;
            }
            if forced_lines.is_empty() && super::ruby::bar(&mut inline_layout) {
                continue;
            }
            let balanced = balanced_lines(&mut inline_layout, &mut clamping);
            if balanced.is_empty() {
                let settled = match inputs.run_mode {
                    taffy::RunMode::PerformLayout => self.settle_hyphens(
                        node_id,
                        &mut inline_layout,
                        child_inputs,
                        (width, indent),
                    ),
                    _ => None,
                };
                if let Some(ends) = settled {
                    forced_lines = ends;
                    set_lines(&mut inline_layout.layout);
                    continue;
                }
                narrow_ends.sort_unstable();
                if let Some(ends) = self.trim_lines(
                    node_id,
                    &mut inline_layout,
                    &narrow_ends,
                    child_inputs,
                    (width, indent),
                ) {
                    forced_lines = ends;
                    set_lines(&mut inline_layout.layout);
                    continue;
                }
                if clamping.goes_on(&mut inline_layout, &mut forced_lines, (width, scale)) {
                    continue;
                }
                let balanced = balanced_lines(&mut inline_layout, &mut clamping);
                if !balanced.is_empty() {
                    forced_lines = balanced;
                    continue;
                }
                if clamping.gives_up_line(&mut inline_layout, scale) {
                    continue;
                }
                break (lines.skipped, lines.skipped_last, lines.cleared);
            }
            forced_lines = balanced;
        };
        self.nodes[node_id].element_data_mut().unwrap().line_starts = line_starts;
        // acrender: the height the marks of `text-emphasis` add to the lines
        let mut for_marks = 0.0;
        let mut under_last = 0.0;
        if places.is_none() {
            // acrender: the hyphens the lines end with, whose lines stay where they are
            let hyphenated = super::hyphens::show(&mut inline_layout, &mut forced_lines);
            inline_layout.forced_lines = forced_lines;
            if hyphenated {
                place_lines(&mut inline_layout, &[], width, scale);
            }
            if starts[0] != starts[1] {
                let lines = inline_layout.layout.lines();
                let moved = lines.map(|line| {
                    let reason = line.break_reason();
                    let goes_on = matches!(
                        reason,
                        parley::BreakReason::Regular | parley::BreakReason::Emergency
                    );
                    Point {
                        x: starts[usize::from(goes_on)] / scale,
                        y: 0.0,
                    }
                });
                let moved: Vec<_> = moved.collect();
                place_lines(&mut inline_layout, &moved, width, scale);
            }
            // acrender: justified lines are stretched between ideographs too
            let justified = super::justify::Justified {
                how,
                lines: (alignment, last_line_alignment),
            };
            if inputs.run_mode == taffy::RunMode::PerformLayout && !is_annotation {
                let lines = self.stretch_lines(node_id, &mut inline_layout, justified);
                if let Some(lines) = lines {
                    set_lines(&mut inline_layout.layout);
                    place_as(&mut inline_layout, lines, &[], (width, scale));
                }
            }
            super::ruby::place(&mut inline_layout);
            let with = (scale, turns_over);
            if let Some(moved) = super::emphasis::moved(&inline_layout, free, with) {
                place_lines(&mut inline_layout, &moved.lines, width, scale);
                for_marks = moved.height;
                let shown = clamping.last_shown();
                under_last = shown
                    .and_then(|at| moved.beyond.get(at).copied())
                    .unwrap_or(0.0);
            }
            let strut = match clamping.is_alone() {
                true => self.bare_line_of(node_id),
                false => (0.0, 0.0),
            };
            clamping.place(&mut inline_layout, alignment, strut);
        }

        // Propagate the height consumed by floats placed within this container to the
        // enclosing block context (so that the BFC root can contain them)
        #[cfg(feature = "floats")]
        let float_height_contribution = block_ctx.floated_content_height_contribution();
        #[cfg(feature = "floats")]
        outer_block_ctx.add_child_floated_content_height_contribution(
            line_inset.top + float_height_contribution,
        );

        inline_layout.generation = self.nodes.next_text_generation();

        // Parley lays out empty text as a single strut-height line (text-editor semantics),
        // but a line box containing no text, inline boxes or other in-flow content is a
        // zero-height line box in CSS (CSS2 §9.4.2).
        // acrender: a button input keeps that line for an empty label (Chrome's html.css gives it
        // `-internal-empty-line-height: fabricated`), an editable element one to type in
        let empty_line = inline_layout.empty_line;
        let fabricated_line = empty_line.is_some()
            || self.nodes[node_id]
                .element_data()
                .is_some_and(|e| e.is_button_input());
        // acrender: an initial letter with no text after it is in a line all the same
        let letter_line = self
            .initial_letter_of(&inline_layout.layout)
            .map(|(_, letter)| letter.line.height * scale);
        let has_inline_content = letter_line.is_some()
            || !inline_layout.text.is_empty()
            || inline_layout.layout.inline_boxes().len() > 0
            || fabricated_line;

        let has_text = !inline_layout.text.is_empty();
        let mut height = if has_inline_content {
            let line = empty_line.or(letter_line).unwrap_or(0.0);
            inline_layout.layout.height().max(line)
        } else {
            0.0
        };
        #[cfg(feature = "floats")]
        if has_inline_content {
            height += skipped;
        }
        height += for_marks;

        // A forced line break (e.g. `<br>` or a preserved newline) at the end of the inline
        // content ends the final line box without starting a new one. Parley still emits an
        // empty line after it (so that editors have a line to place the cursor on), so that
        // line is excluded from the measured height.
        if inline_layout.ends_with_no_line()
            && let Some(last_line) = inline_layout.layout.lines().next_back()
        {
            height -= last_line.metrics().line_height;
            #[cfg(feature = "floats")]
            {
                height -= skipped_last;
            }
        }

        inline_layout.measure_line_parts(frame);
        height += inline_layout.left_out_of_height();
        if places.is_none() {
            let (over, under) = cut_at;
            let count = inline_layout.layout.len() - usize::from(inline_layout.ends_with_no_line());
            let last = inline_layout.clamp.unwrap_or(count);
            let line = |index: Option<usize>| {
                let line = inline_layout
                    .layout
                    .get(index.filter(|_| has_inline_content)?)?;
                Some(*line.metrics())
            };
            let start = over.zip(line(Some(0)));
            let end = under.zip(line(last.checked_sub(1)));
            inline_layout.cut = (
                start.map_or(0.0, |(at, line)| line.baseline - line.block_min_coord - at),
                end.map_or(0.0, |(at, line)| line.block_max_coord - line.baseline - at),
            );
        }
        let cut = inline_layout.cut;
        height -= cut.0 + cut.1;
        // (a line break at the end that clears floats has no line after it to be under them)
        #[cfg(feature = "floats")]
        {
            height = height.max(cleared * scale - cut.0);
        }

        #[cfg(feature = "floats")]
        {
            if is_bfc_root && asked.is_none() {
                height = height.max((float_height_contribution - cut_of_strut) * scale)
            };
        }

        // acrender: what is cut off takes no room
        let alone = inline_layout.mark.and_then(|mark| mark.alone);
        if let Some(shown) = inline_layout.clamp {
            let last = shown
                .checked_sub(1)
                .and_then(|at| inline_layout.end_of_line(at));
            height = last.map_or(0.0, |line| line + under_last - cut.0 - cut.1);
        }
        if let Some(bottom) = alone {
            height = bottom - cut.0 - cut.1;
        }

        if let Some(ink) = ink {
            height = ink.bottom - ink.top;
        }

        // Note: `width` and `height` are content-box measurements of the inline content.
        // `known_dimensions` must not be substituted in here: those are border-box sizes, and
        // using them for the scrollable overflow rect (which adds padding below) would
        // double-count padding, incorrectly making the container's content overflow it.
        let measured_size = taffy::Size {
            width: width / scale,
            height: height / scale,
        };

        // Unbreakable content (e.g. `white-space: pre` text) may overflow the max advance the
        // lines were broken at. `width` is the advance the lines were broken at, so the actual
        // extent of the line boxes must be taken from the laid-out lines for `content_size`.
        let shown_lines = inline_layout.clamp.unwrap_or(usize::MAX);
        let lines_width = match inline_layout.clamp {
            Some(shown) => (inline_layout.layout.lines().take(shown))
                .map(|line| line.metrics().advance - line.metrics().hanging_advance)
                .fold(0.0, f32::max),
            None => inline_layout.layout.width(),
        };
        // How far down there is something in the lines, if not in the last: Chrome has none scroll to
        // a line that takes no width, but in a scroll container itself
        let lines_height = {
            let mut lines = inline_layout.layout.lines().take(shown_lines);
            let takes_none = |line: &parley::Line<'_, _>| {
                line.metrics().advance - line.metrics().hanging_advance <= 0.0
            };
            (lines.next_back().is_some_and(|line| takes_none(&line))).then(|| {
                let last = lines.rfind(|line| !takes_none(line));
                last.map_or(0.0, |line| line.metrics().block_max_coord / scale)
            })
        };
        let mark_end = inline_layout.shown_mark();
        let mark_end = mark_end.map_or(0.0, |(mark, layout)| mark.x + layout.full_width());
        let content_width = f32_max(f32_max(width, lines_width), mark_end) / scale;
        // What is cut off is scrolled to in the box that is cut off itself: scripts find out by it
        // that some of the text doesn't show
        let whole = inline_layout.whole.filter(|_| is_scroll_container);
        let whole = whole.map(|(width, height)| (width / scale, (height - cut.0) / scale));
        let content_width = whole.map_or(content_width, |(width, _)| width.max(content_width));

        let clamped_size = inputs
            .known_dimensions
            .or(node_size)
            .unwrap_or(measured_size + content_box_inset.sum_axes())
            .maybe_clamp(node_min_size, node_max_size);
        let final_size = Size {
            width: clamped_size.width,
            height: f32_max(
                clamped_size.height,
                aspect_ratio
                    .map(|ratio| clamped_size.width / ratio)
                    .unwrap_or(0.0),
            ),
        }
        .maybe_max(container_pb.sum_axes().map(Some));

        // `align-content` aligns the line boxes (as a single unit) within the content box in
        // the block axis. Floats are positioned relative to the formatting context and are not
        // moved. The offset is stored on the text layout for painting and hit-testing.
        let align_content =
            BlockContainerStyle::align_content(&self.layout_style_of(&self.nodes[node_id]));
        let block_offset = if align_content.keyword() == taffy::AlignContentKeyword::Normal {
            0.0
        } else {
            let free_space =
                final_size.height - content_box_inset.vertical_axis_sum() - measured_size.height;
            taffy::compute_block_align_content_offset(align_content, free_space)
        };
        let aligned_by = ink.map_or(block_offset, |ink| -ink.top / scale);
        let block_offset = aligned_by - cut.0 / scale;
        inline_layout.block_offset = block_offset;
        // acrender: the lines are in a space of their own from here on
        inline_layout.frame = frame;
        if crate::node::LineSpace::is_upside_down(frame) {
            let bottoms = inline_layout.layout.lines();
            let bottoms = bottoms.map(|line| line.metrics().block_max_coord);
            let height = bottoms.fold(0.0, f32::max);
            inline_layout.lines_height = height / scale;
            turn_over(&mut inline_layout, height, (width, scale));
        }
        let (cuts, behind_cuts) = {
            let content = final_size.width - content_box_inset.horizontal_axis_sum();
            self.cut_lines(node_id, &inline_layout, (content * scale, scale))
        };
        inline_layout.cuts = cuts;
        inline_layout.behind_cuts = behind_cuts;
        let space = {
            let content = final_size - content_box_inset.sum_axes();
            let place = (block_offset, inline_layout.lines_height);
            crate::node::LineSpace::new(frame, content, place)
        };
        let corner = Point {
            x: container_pb.left,
            y: container_pb.top,
        };

        // One walk of the lines' items: the atomic inline boxes in them, placed below, and (acrender)
        // what the inline elements take of them (`TextLayout::pieces`), recorded each time the
        // lines are broken so that they always go with them
        let mut pieces = std::mem::take(&mut inline_layout.pieces);
        pieces.clear();
        let mut ordinary_boxes = Vec::new();
        super::clones::Clones::place(&mut inline_layout);
        super::ruby::place(&mut inline_layout);
        super::emphasis::place(&mut inline_layout);
        let clones = &inline_layout.clones;
        let part_of_box = inline_layout.parts_of_boxes();
        for (index, line) in inline_layout.layout.lines().enumerate() {
            let part = inline_layout.line_part(index);
            // acrender: nothing is seen of a line that is cut off
            if !inline_layout.shows_line(index) {
                let boxes = line.items().filter_map(|item| match item {
                    parley::layout::PositionedLayoutItem::InlineBox(ibox) => Some(ibox),
                    parley::layout::PositionedLayoutItem::GlyphRun(_) => None,
                });
                let boxes = boxes.filter(|ibox| crate::node::InlineEdge::of(ibox.id).is_none());
                ordinary_boxes.extend(
                    boxes.map(|b| (None, Some(line), b.id, b.x, b.y + part_of_box(index, b.id))),
                );
            } else {
                clones.add_pieces(&mut pieces, (index, &line, part), false);
                for item in line.items() {
                    if let parley::layout::PositionedLayoutItem::InlineBox(ibox) = &item
                        && crate::node::InlineEdge::of(ibox.id).is_none()
                    {
                        let y = ibox.y + part_of_box(index, ibox.id);
                        ordinary_boxes.push((None, Some(line), ibox.id, ibox.x, y));
                    }
                    let parent = |id: NodeId| {
                        let node = self.nodes.get(id)?;
                        let floats = *node.style()?.groups.float() != keywords::Float::None;
                        let is_in_line = !floats && !node.is_out_of_flow();
                        node.parent.filter(|&at| is_in_line && at != node_id)
                    };
                    crate::node::LinePiece::add(
                        (&mut pieces, &inline_layout.fonts),
                        (index, &line, part),
                        &item,
                        parent,
                    );
                }
                clones.add_pieces(&mut pieces, (index, &line, part), true);
            }
            if let Some((mark, layout)) = inline_layout.shown_mark()
                && mark.line == index
            {
                let ends = (mark.x, mark.x + layout.full_width());
                let mark = (node_id, true, ends.0, ends.1);
                let nowhere = crate::node::NOWHERE;
                crate::node::LinePiece::add_part(&mut pieces, (index, &line, part), mark, nowhere);
            }
        }

        // acrender: the offsets of the relatively positioned spans, which move what is in them, and
        // the positioned spans, which paint as layers
        if inputs.run_mode == RunMode::PerformLayout {
            let content = final_size - content_box_inset.sum_axes();
            let definite_height = node_size.height.is_some();
            let (shifts, layers) =
                self.inline_span_shifts((node_id, &inline_layout), content, definite_height);
            inline_layout.span_shifts = shifts;
            // acrender: their ink is worked out with the overflow (`resolve_transforms`), which
            // visits every box laid out
            // (keeping the room of their ink, which the overflow pass works out again into it)
            let mut ink = std::mem::take(&mut inline_layout.span_layers.ink);
            ink.clear();
            inline_layout.span_layers = crate::node::SpanLayers { ink, ..layers };
            // (each piece's element's, looked up once: the bounds of the layers and the ink take
            // them from the piece)
            for piece in &mut pieces {
                piece.placed = Some(inline_layout.placement(node_id, piece));
            }
        }
        inline_layout.pieces = pieces;
        if inputs.run_mode == RunMode::PerformLayout {
            let (bounds, lines) = super::boxes::span_layer_bounds(node_id, &inline_layout);
            inline_layout.span_layers.bounds = bounds;
            inline_layout.span_layers.lines = lines;
        }

        // Store sizes and positions of inline boxes
        let mut ibox_order: u32 = 0;
        // acrender: what the atomic inline boxes and the floats reach in the root's scrollable
        // overflow, as a block's children into its
        let mut boxes_overflow: Option<taffy::Rect<f32>> = None;
        let padding_box = Point {
            x: border.left + gutter.0,
            y: border.top,
        };
        let scrolls = {
            let client = final_size.width - border.horizontal_axis_sum() - gutter.0 - gutter.1;
            super::boxes::Scrolls::of(is_scroll_container, container_direction, client)
        };
        let mut reaches = |layout: &taffy::Layout, clip| {
            let reach = super::boxes::overflow_reach(layout, padding_box, clip, scrolls);
            if let Some(reach) = reach {
                boxes_overflow = Some(boxes_overflow.map_or(reach, |r| r.union(reach)));
            }
        };
        let extracted_boxes = inline_layout.layout.floated_boxes();
        let extracted_boxes =
            extracted_boxes.filter(|ibox| crate::node::InlineEdge::of(ibox.id).is_none());
        // acrender: where a line would be, were there anything on it
        let no_line = inline_layout.text.is_empty() && ordinary_boxes.is_empty();
        let cut_off = inline_layout.cut_off(); // acrender
        let mut suppressed = Vec::new(); // acrender
        let mut floats = Vec::new(); // acrender
        let rtl_lines = container_direction.is_rtl() != frame.line_left_is_bottom();
        let content = (final_size.width - content_box_inset.horizontal_axis_sum()).max(0.0);
        // (indented wherever the container's first line is)
        let (align, indent) = (self.nodes[node_id].style()).filter(|_| no_line).map_or(
            (parley::Alignment::Start, 0.0),
            |style| {
                let (zoom, indent) = (style.effective_zoom(), style.groups.text_indent());
                let indented = indent.length.resolve(content / zoom) * zoom;
                let indent = if indent.hanging { 0.0 } else { indented };
                (acss_to_parley::text_align(style), indent)
            },
        );
        let empty_x = |id: u64| {
            let room = rooms.iter().find(|(met, ..)| *met == id);
            let (start, free) = room.map_or((0.0, content), |(_, x, width)| (*x, width.max(0.0)));
            let rtl = rtl_lines;
            let along = match align {
                parley::Alignment::Center => free / 2.0,
                parley::Alignment::Right => free,
                parley::Alignment::Left => 0.0,
                parley::Alignment::End if !rtl => free,
                parley::Alignment::End => 0.0,
                parley::Alignment::Start | parley::Alignment::Justify if rtl => free,
                parley::Alignment::Start | parley::Alignment::Justify => 0.0,
            };
            let indent = match rtl {
                true => -indent,
                false => indent,
            };
            scale * (start + along + indent)
        };
        let extracted_boxes = extracted_boxes.map(|ibox| {
            if no_line {
                return (Some(ibox.index), None, ibox.id, empty_x(ibox.id), 0.0);
            }
            let (line, x) = inline_layout
                .layout
                .primary_caret(ibox.index)
                .map_or((None, 0.0), |(line, x)| (Some(line), x));
            (Some(ibox.index), line, ibox.id, x, 0.0)
        });
        // acrender: over the lines, or under them
        let annotations: HashMap<u64, super::ruby::Annotation> =
            (inline_layout.rubies.placed().iter())
                .map(|annotation| (annotation.node.as_u64(), *annotation))
                .collect();
        for (index, line, box_id, box_x, box_y) in ordinary_boxes.into_iter().chain(extracted_boxes)
        {
            if crate::node::InlineEdge::of(box_id).is_some() {
                continue;
            }
            let order = ibox_order;
            ibox_order += 1;
            // acrender: whether it is cut off with the lines
            let place = index.or_else(|| Some(line.as_ref()?.text_range().start));
            let is_cut_off = cut_off.zip(place).is_some_and(|(from, at)| at >= from);
            let node = &self.nodes[NodeId::from_u64(box_id)];
            let style = self.child_layout_style(node);
            let padding = style
                .padding()
                .resolve_or_zero(child_inputs.parent_size.width, resolve_calc_value);
            let border = style
                .border()
                .resolve_or_zero(child_inputs.parent_size.width, resolve_calc_value);
            let margin = style
                .margin()
                .resolve_or_zero(child_inputs.parent_size.width, resolve_calc_value);

            #[cfg(feature = "floats")]
            let is_floated = style.float() != Float::None;
            #[cfg(not(feature = "floats"))]
            let is_floated = false;

            let position = style.position();
            let is_absolute = position.is_out_of_flow();
            let item_direction = style.direction();
            // Inline formatting contexts have no `justify-items`/`align-items` for an
            // `auto` self-alignment to defer to, so it behaves as `normal`.
            let justify_self =
                OofItemStyle::justify_self(&style).unwrap_or(taffy::AlignItems::NORMAL);
            let align_self = OofItemStyle::align_self(&style).unwrap_or(taffy::AlignItems::NORMAL);

            // The static position of an absolutely positioned box depends on the
            // display its hypothetical box would have had (the display specified
            // before position:absolute blockified it): inline-level boxes sit at
            // their position within the line, while block-level boxes start at the
            // content-box left edge of their containing block.
            let is_inline_level = Display::from_acss(style.style.original_display).outside()
                == DisplayOutside::Inline;

            // Resolve relative inset offsets against the containing block
            // (the content box of the inline container).
            let container_content_size = final_size - content_box_inset.sum_axes();
            let inset_style = style.inset();
            let inset = taffy::Rect {
                left: inset_style
                    .left
                    .maybe_resolve(container_content_size.width, resolve_calc_value),
                right: inset_style
                    .right
                    .maybe_resolve(container_content_size.width, resolve_calc_value),
                top: inset_style
                    .top
                    .maybe_resolve(container_content_size.height, resolve_calc_value),
                bottom: inset_style
                    .bottom
                    .maybe_resolve(container_content_size.height, resolve_calc_value),
            };
            let annotation = annotations.get(&box_id);
            let box_inputs = match annotation {
                Some(annotation) => annotation.inputs(child_inputs, margin, scale),
                None => inline_box_inputs(style.size().width, margin, child_inputs),
            };
            let clip = (style.overflow(), style.contain());
            drop(style);

            if is_absolute {
                // The static-position rectangle
                // (https://www.w3.org/TR/css-position-3/#staticpos-rect):
                // - An inline-level box's rectangle is zero-width at its position
                //   within the line (`box_y` is the baseline as out-of-flow boxes are
                //   zero-sized) and spans the line box in the block axis.
                // - A block-level box's rectangle spans the containing block's content
                //   box in the inline axis and is zero-height below the line box
                //   (acrender: or at its top when nothing on the line is before it, as in Chrome).
                // acrender: moved with the relatively positioned spans it is in, as in Chrome
                let shift = inline_layout.shift_of(NodeId::from_u64(box_id));
                let x = box_x / scale;
                let line_of = |line: &parley::Line<'_, _>| {
                    let (metrics, part) = (line.metrics(), inline_layout.part_of_line(line));
                    let (top, bottom) = (metrics.block_min_coord, metrics.block_max_coord);
                    (top + part, bottom + part)
                };
                let area = match line.as_ref().map(line_of) {
                    Some((top, bottom)) => space.rect_to_flow(taffy::Rect {
                        left: x + shift.x,
                        right: x + shift.x,
                        top: top / scale + shift.y,
                        bottom: bottom / scale + shift.y,
                    }),
                    None => {
                        let at = space.rect_to_flow(taffy::Rect {
                            left: x + shift.x,
                            right: x + shift.x,
                            top: 0.0,
                            bottom: inline_layout.lines_height,
                        });
                        let shift = crate::node::flow_shift(frame, shift);
                        taffy::Rect {
                            top: at.top + shift.y,
                            bottom: at.top + shift.y,
                            ..at
                        }
                    }
                };
                let area = super::boxes::moved_by(area, corner);
                let (line_top, line_bottom) = (area.top, area.bottom);
                let (inline_area, block_area) = if is_inline_level {
                    let x = area.left;
                    (
                        taffy::Line { start: x, end: x },
                        taffy::Line {
                            start: line_top,
                            end: line_bottom,
                        },
                    )
                } else {
                    let follows = index.zip(line.as_ref()).is_none_or(|(index, line)| {
                        index > line.text_range().start
                            || inline_layout
                                .after_boxes
                                .contains(&NodeId::from_u64(box_id))
                    });
                    let top = if follows { line_bottom } else { line_top };
                    (
                        taffy::Line {
                            start: container_pb.left,
                            end: final_size.width - container_pb.right,
                        },
                        taffy::Line {
                            start: top,
                            end: top,
                        },
                    )
                };

                // acrender: a box in the line goes on from there as the text around it does (Chrome)
                let goes_left = match is_inline_level && justify_self == taffy::AlignItems::NORMAL {
                    true => {
                        let is_rtl = inline_layout.rtl_floats.binary_search(&box_id).is_ok();
                        is_rtl != frame.line_left_is_bottom()
                    }
                    false => container_direction.is_rtl(),
                };
                oof_candidates.push(OofCandidate {
                    node: taffy::NodeId::from(box_id),
                    order,
                    position,
                    static_position: taffy::Point {
                        x: AxisStaticPosition::from_alignment(
                            justify_self.resolve_self_relative(
                                item_direction,
                                container_direction,
                                true,
                            ),
                            inline_area,
                            goes_left,
                        ),
                        y: AxisStaticPosition::from_alignment(
                            align_self.resolve_self_relative(
                                item_direction,
                                container_direction,
                                false,
                            ),
                            block_area,
                            false,
                        ),
                    },
                });
            } else if is_floated {
                let layout = self.nodes[NodeId::from_u64(box_id)].unrounded_layout_mut();
                layout.padding = padding; //.map(|p| p / scale);
                layout.border = border; //.map(|p| p / scale);
                layout.margin = margin;
                if is_cut_off {
                    suppressed.push(NodeId::from_u64(box_id));
                    continue;
                }
                floats.push(NodeId::from_u64(box_id));
                reaches(layout, clip);
            } else {
                // Re-measure the box to get its border-box size (this hits the layout
                // cache). The size cannot be recovered from `ibox` dimensions as the
                // space reserved in the line is clamped to be non-negative.
                let mut output = self.compute_child_layout(taffy::NodeId::from(box_id), box_inputs);
                let span_shift = inline_layout.shift_of(NodeId::from_u64(box_id));
                let size = output.size;
                let (box_x, box_y) = match annotation {
                    Some(annotation) => (
                        annotation.x,
                        annotation.top(&output, margin, (scale, turns_over)),
                    ),
                    None => (box_x, box_y),
                };
                let node = &mut self.nodes[NodeId::from_u64(box_id)];

                let is_relative = position == taffy::Position::Relative;
                let inset_offset = if is_relative {
                    taffy::Point {
                        x: if container_direction == Direction::Rtl {
                            inset.right.map(|x| -x).or(inset.left).unwrap_or(0.0)
                        } else {
                            inset.left.or(inset.right.map(|x| -x)).unwrap_or(0.0)
                        },
                        y: inset.top.or(inset.bottom.map(|x| -x)).unwrap_or(0.0),
                    }
                } else {
                    taffy::Point::ZERO
                };

                let layout = node.unrounded_layout_mut();
                layout.size = size;
                layout.scrollable_overflow_rect = output.scrollable_overflow_rect;
                // Parley positions the margin box; offset to the border box even
                // when a negative top margin makes it extend above the margin box.
                // acrender: moved with the relatively positioned spans it is in
                let (x, y) = (box_x / scale + span_shift.x, box_y / scale + span_shift.y);
                let margin_box = space.rect_to_flow(taffy::Rect {
                    left: x,
                    right: x + margin.left + size.width + margin.right,
                    top: y,
                    bottom: y + margin.top + size.height + margin.bottom,
                });
                layout.location.x =
                    margin_box.left + margin.left + container_pb.left + inset_offset.x;
                layout.location.y = margin_box.top + margin.top + container_pb.top + inset_offset.y;
                layout.padding = padding; //.map(|p| p / scale);
                layout.border = border; //.map(|p| p / scale);
                layout.margin = margin;
                // (one behind the cut of its line does not show, and still takes its place)
                let is_behind = (inline_layout.behind_cuts).contains(&NodeId::from_u64(box_id));
                if is_cut_off || is_behind {
                    suppressed.push(NodeId::from_u64(box_id));
                }
                if !is_cut_off {
                    reaches(layout, clip);
                }

                // Translate anchors from item-relative to container-relative
                // coordinates and collect candidates bubbled from the box's subtree
                if !output.oof_candidates.is_empty() {
                    let location = layout.location;
                    output.oof_candidates.translate(location);
                    oof_candidates.append(&mut output.oof_candidates);
                }
            }
        }

        // println!("INLINE LAYOUT FOR {:?}. max_advance: {:?}", node_id, max_advance);
        // dbg!(&inline_layout.text);
        // println!("Computed: w: {} h: {}", inline_layout.layout.width(), inline_layout.layout.height());
        // println!("known_dimensions: w: {:?} h: {:?}", inputs.known_dimensions.width, inputs.known_dimensions.height);
        // println!("\n");

        // acrender: (the baseline of vertical text is in the middle of its font)
        let central = self.central_baseline_of(node_id);
        let line_baseline = |line: parley::Line<'_, _>| {
            let part = inline_layout.part_of_line(&line);
            let y = (line.metrics().baseline + part - central) / scale;
            space.to_flow(Point { x: 0.0, y }).y + container_pb.top
        };
        let exports_baseline = has_inline_content && !suppresses_baseline;
        // acrender: from lines with content (an empty line box does not exist, CSS2 §9.4.2), or a
        // button input's line for its empty label, or an editable element's to type in
        let shown = inline_layout.clamp.unwrap_or(usize::MAX);
        let content_lines = || {
            let lines = inline_layout.layout.lines().take(shown);
            let lines = exports_baseline.then_some(lines).into_iter().flatten();
            lines.filter(|line| {
                let broken = line.break_reason() == parley::BreakReason::Explicit;
                fabricated_line || broken || line.items().next().is_some()
            })
        };
        let first_baseline = content_lines().next().map(line_baseline);
        let last_baseline = content_lines().next_back().map(line_baseline);

        if inputs.run_mode == RunMode::PerformLayout {
            self.suppress(node_id, suppressed); // acrender
            // acrender: they show no further than the content of a box that can be cut off
            if self.nodes[node_id].is_clamp_container() {
                self.float_cuts.set(node_id, &floats);
            }
            inline_layout.padding_border = container_pb;
            inline_layout.content_size = final_size - content_box_inset.sum_axes();
            // acrender: what the text and the edges in the lines reach, which may be more than those do
            let content = inline_layout.content_size.width;
            if let Some(reach) = self.reach_of_text(&inline_layout, space, content) {
                let reach = super::boxes::moved_by(reach, corner);
                let reach = taffy::Rect {
                    left: reach.left - border.left - gutter.0,
                    right: reach.right - border.left - gutter.0,
                    top: reach.top - border.top,
                    bottom: reach.bottom - border.top,
                };
                boxes_overflow = Some(boxes_overflow.map_or(reach, |boxes| boxes.union(reach)));
            }
        }

        // Put layout back
        self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .inline_layout_data = Some(inline_layout);

        let oof_position_inset = taffy::Rect {
            left: border.left + gutter.0,
            right: border.right + gutter.1,
            top: border.top,
            bottom: border.bottom + scrollbar_gutter.y,
        };

        let client = final_size.width - oof_position_inset.horizontal_axis_sum();

        LayoutOutput {
            size: final_size,
            scrollable_overflow_rect: {
                // acrender: the lines from the padding box's start; a scroll container's end
                // padding past them (Taffy's block layout too), any other box's not: its padding
                // is in its own box, and what overflows it is the lines alone
                let end_padding = match is_scroll_container {
                    true if container_direction == Direction::Rtl => (padding.left, padding.bottom),
                    true => (padding.right, padding.bottom),
                    false => (0.0, 0.0),
                };
                // (lines from right to left reach out at the left, where their scroller goes)
                let (left, right) = match container_direction == Direction::Rtl {
                    true => (
                        client - padding.right - content_width - end_padding.0,
                        client,
                    ),
                    false => (0.0, padding.left + content_width + end_padding.0),
                };
                let lines = taffy::Rect {
                    left: left.min(0.0),
                    right: right.max(0.0),
                    top: 0.0,
                    bottom: match lines_height {
                        Some(0.0) if !is_scroll_container => 0.0,
                        height => {
                            let height = height.filter(|_| !is_scroll_container);
                            let height = height.unwrap_or(measured_size.height);
                            let height = whole.map_or(height, |(_, whole)| whole.max(height));
                            // (the lines of a column box can all be above it, in a later column)
                            (padding.top + height + aligned_by.max(0.0) + end_padding.1).max(0.0)
                        }
                    },
                };
                let mut rect = boxes_overflow.map_or(lines, |boxes| lines.union(boxes));
                if is_scroll_container {
                    rect.top = rect.top.max(0.0);
                    match container_direction == Direction::Rtl {
                        true => rect.right = rect.right.min(client.max(0.0)),
                        false => rect.left = rect.left.max(0.0),
                    }
                }
                let reversed = is_scroll_container && container_direction == Direction::Rtl;
                taffy::ScrollableOverflow::new(
                    rect,
                    taffy::Point {
                        x: reversed,
                        y: false,
                    },
                )
            },
            baselines: taffy::Baselines {
                first: first_baseline,
                last: last_baseline,
            },
            top_margin: CollapsibleMarginSet::ZERO,
            bottom_margin: CollapsibleMarginSet::ZERO,
            // (a line with text in it is there even where that has no size)
            margins_can_collapse_through: !has_styles_preventing_being_collapsed_through
                && !has_text
                && final_size.height == 0.0
                && measured_size.height == 0.0,
            oof_candidates,
            oof_positioning_area: Some(OofPositioningArea {
                size: final_size - oof_position_inset.sum_axes(),
                offset: Point {
                    x: oof_position_inset.left,
                    y: oof_position_inset.top,
                },
            }),
        }
    }
}

impl LayoutPassState<'_> {
    /// acrender: whether `node` is an anonymous block of a block container's with a box in the flow
    /// before it, so that the container's first line is not in it
    fn is_behind_a_box(&self, node: NodeId) -> bool {
        let anonymous = &self.nodes[node];
        let parent = anonymous.layout_parent.get();
        let Some(parent) = parent.filter(|_| anonymous.is_anonymous()) else {
            return false;
        };
        let parent = &self.nodes[parent];
        let is_block = parent.display_style().is_some_and(|display| {
            matches!(
                display.inside(),
                DisplayInside::Flow | DisplayInside::FlowRoot | DisplayInside::TableCell
            )
        });
        let in_flow = |child: &NodeId| {
            let child = &self.nodes[*child];
            !construct::joins_inline_run(child)
                && !child.display_style().is_some_and(|d| d.is_none())
        };
        let siblings = parent.layout_children.borrow();
        let first = siblings
            .as_ref()
            .and_then(|s| s.iter().find(|s| in_flow(s)));
        is_block && first.is_some_and(|&first| first != node)
    }
}

impl LayoutPassState<'_> {
    /// acrender: how far (device px) the font of the inline root `root` is over its baseline and under it
    fn font_area(&self, root: NodeId) -> (Option<f32>, Option<f32>) {
        let Some(style) = self.nodes[root].style() else {
            return (None, None);
        };
        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(PoisonError::into_inner);
        let edges = crate::font_metrics::text_edges(&mut fonts, style, self.viewport.scale());
        (Some(edges.ascent), Some(edges.descent))
    }

    /// acrender: how far (device px) over the baseline the first line of the inline root `root` is cut
    /// off, and under it the last one, as `trim` has them; and how much that is of a first line with
    /// nothing in it but text, in CSS px
    fn lines_cut_at(&self, root: NodeId, trim: Trim) -> ((Option<f32>, Option<f32>), f32) {
        let own = self.nodes[root].style();
        let first = self.nodes.first_line_style(root).or(own);
        let over = first.filter(|_| trim.start).map(|style| {
            let scale = self.viewport.scale();
            let over = self.text_box_edges(style).0;
            let mut fonts = (self.font_ctx.lock()).unwrap_or_else(PoisonError::into_inner);
            let line = crate::font_metrics::text_line(&mut fonts, style, scale);
            (over, line.baseline - over / scale)
        });
        let under = own.filter(|_| trim.end);
        let under = under.map(|style| self.text_box_edges(style).1);
        (
            (over.map(|(over, _)| over), under),
            over.map_or(0.0, |(_, cut)| cut),
        )
    }
}

impl LayoutPassState<'_> {
    /// acrender: how high a line of the inline root `root` is with nothing on it, and how far down its
    /// baseline is (device px)
    fn bare_line_of(&self, root: NodeId) -> (f32, f32) {
        let Some(style) = self.nodes[root].style() else {
            return (0.0, 0.0);
        };
        let scale = self.viewport.scale();
        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(PoisonError::into_inner);
        let line = crate::font_metrics::text_line(&mut fonts, style, scale);
        (line.height * scale, line.baseline * scale)
    }
}

fn layout_line(inline: &crate::node::TextLayout, at: usize) -> Option<parley::layout::LineMetrics> {
    Some(*inline.layout.get(at)?.metrics())
}

#[inline(always)]
fn f32_max(a: f32, b: f32) -> f32 {
    a.max(b)
}

/// acrender: `width` (in device pixels at `scale`) rounded up to Blink's `LayoutUnit`, 1/64 of a CSS pixel, as
/// Chrome sizes a shrink-to-fit box: up to a whole device pixel it was half a pixel too wide at 2x (libacde#80).
/// The thousandth of a unit absorbs the f32 noise of summed advances.
pub(crate) fn ceil_to_layout_unit(width: f32, scale: f32) -> f32 {
    ((width / scale * 64.0 - 0.001).ceil() / 64.0) * scale
}

/// acrender: how many characters the line `line` keeps, if `forced` (in the order of the lines) says
fn forced_line(forced: &[(usize, u32)], line: usize) -> Option<u32> {
    let at = forced.binary_search_by_key(&line, |(line, _)| *line);
    Some(forced[at.ok()?].1)
}

/// acrender: adds to `forced` the first line of `inline` that one of `starts` falls inside, with the
/// characters it keeps (from its start to that offset), so that broken again the next line starts
/// there; false when no start falls inside a line not forced already.
///
/// A start at either end of the text or inside a character is left out. So is every start once a
/// float is at or after it: floats are placed the first time the lines are broken, and one after a
/// forced line would have been placed against the lines before they moved.
fn next_forced_line(
    inline: &crate::node::TextLayout,
    starts: &[usize],
    forced: &mut Vec<(usize, u32)>,
) -> bool {
    let floats = inline.layout.floated_boxes();
    let last_float = floats
        .filter(|float| crate::node::InlineEdge::of(float.id).is_none())
        .map(|float| float.index)
        .max();
    for &start in starts {
        if start == 0 || start >= inline.text.len() || !inline.text.is_char_boundary(start) {
            continue;
        }
        if last_float.is_some_and(|float| float >= start) {
            log::debug!("a line start at {start} is left out: a float follows it");
            return false;
        }
        let line = inline
            .layout
            .lines()
            .map(|line| line.text_range())
            .enumerate()
            .find(|(_, range)| range.start < start && start < range.end);
        let Some((index, range)) = line else {
            continue;
        };
        let Err(at) = forced.binary_search_by_key(&index, |(line, _)| *line) else {
            continue;
        };
        let chars = inline.text[range.start..start].chars().count();
        forced.insert(at, (index, u32::try_from(chars).unwrap_or(u32::MAX)));
        return true;
    }
    false
}

/// acrender: breaks the lines of `inline` where they are broken, `width` wide, each as far from its
/// place as `moved` says (CSS pixels)
fn place_lines(inline: &mut crate::node::TextLayout, moved: &[Point<f32>], width: f32, scale: f32) {
    let lines = lines_of(inline);
    place_as(inline, lines, moved, (width, scale));
    inline.measure_line_parts(inline.frame);
}

/// acrender: where the lines of `inline` start, how wide they are and where their tops are
pub(super) fn lines_of(inline: &crate::node::TextLayout) -> Vec<(f32, f32, f32)> {
    (inline.layout)
        .lines()
        .map(|line| {
            let line = line.metrics();
            let start = line.inline_min_coord;
            (start, line.inline_max_coord - start, line.block_min_coord)
        })
        .collect()
}

/// acrender: breaks the lines of `inline` as [`place_lines`] does, for ones that were at `lines`
fn place_as(
    inline: &mut crate::node::TextLayout,
    lines: Vec<(f32, f32, f32)>,
    moved: &[Point<f32>],
    (width, scale): (f32, f32),
) {
    let forced = std::mem::take(&mut inline.forced_lines);
    let mut breaker = inline.layout.break_lines();
    breaker
        .state_mut()
        .set_layout_max_advance(width + super::slack(scale));
    'lines: for (index, (start, advance, top)) in lines.into_iter().enumerate() {
        let moved = moved.get(index).copied().unwrap_or(Point::ZERO);
        let state = breaker.state_mut();
        state.set_line_x(start + moved.x * scale);
        state.set_layout_max_advance((width + super::slack(scale)).max(advance));
        state.set_line_max_advance(advance);
        let by = moved.y * scale;
        state.set_line_y(f64::from(top + by));
        for (_, start) in inline.moved_lines.iter_mut().filter(|it| it.0 == index) {
            *start += f64::from(by);
        }
        if let Some(chars) = forced_line(&forced, index) {
            if breaker.break_next_with_length(chars).is_none() {
                break;
            }
            continue;
        }
        loop {
            match breaker.break_next() {
                Some(parley::YieldData::LineBreak(_)) => break,
                Some(_) => {}
                None => break 'lines,
            }
        }
    }
    breaker.finish();
    inline.forced_lines = forced;
}

/// acrender: puts the lines of `inline`, `height` high together (device px), the other way up, the last
/// one first, or back as they were
fn turn_over(inline: &mut crate::node::TextLayout, height: f32, room: (f32, f32)) {
    let mark = inline.mark.and_then(|mark| layout_line(inline, mark.line));
    let mut lines = lines_of(inline);
    for (line, (_, _, top)) in inline.layout.lines().zip(&mut lines) {
        *top = height - line.metrics().block_max_coord;
    }
    place_as(inline, lines, &[], room);
    let turned = inline.mark.and_then(|mark| layout_line(inline, mark.line));
    if let (Some(mark), Some((before, line))) = (&mut inline.mark, mark.zip(turned)) {
        mark.baseline += line.block_min_coord - before.block_min_coord;
        let moved = line.block_min_coord - before.block_min_coord;
        mark.alone = mark.alone.map(|end| end + moved);
    }
}

/// acrender: how wide the content of a file input is by itself: 34 times the "0" of its font, as in Chrome
fn file_input_width(doc: &crate::BaseDocument, node_id: NodeId) -> Option<f32> {
    const CHARS: f32 = 34.0;
    let node = &doc.nodes[node_id];
    if !node.element_data()?.is_file_input() {
        return None;
    }
    let style = node.style()?;
    let zero = crate::font_metrics::zero_advance(&doc.font_ctx, style) as f32;
    let spacing = crate::acss_to_parley::letter_spacing(style);
    Some((CHARS * (zero * style.effective_zoom() + spacing)).ceil())
}
