use crate::traits::node_id::NodeId;
use parley::{AlignmentOptions, BreakReason, IndentOptions};
use taffy::{
    AvailableSpace, AxisStaticPosition, BlockContainerStyle, BlockContext, BlockFormattingContext,
    BoxSizing, CollapsibleMarginSet, CoreStyle as _, Direction, LayoutInput, LayoutOutput,
    LayoutPartialTree as _, MaybeMath as _, MaybeResolve as _, OofCandidate, OofCandidates,
    OofItemStyle, OofPositioningArea, Overflow, Point, RequestedAxis, ResolveOrZero as _, RunMode,
    Size, SizingMode,
};

#[cfg(feature = "floats")]
use parley::YieldData;
#[cfg(feature = "floats")]
use taffy::{BlockItemStyle as _, Clear, Float, prelude::TaffyMaxContent};

use crate::acss_to_parley;
use crate::layout::LayoutPassState;
use crate::layout::display::{Display, DisplayOutside};
use crate::layout::resolve_calc_value;

use super::boxes::inline_box_inputs;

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
        let style = self.layout_style_of(&self.nodes[node_id]);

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

        let style = self.layout_style_of(&self.nodes[node_id]);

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
        // TODO: make side configurable based on the `direction` property
        let mut content_box_inset = container_pb;
        content_box_inset.right += scrollbar_gutter.x;
        content_box_inset.bottom += scrollbar_gutter.y;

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

        let suppresses_baseline = style.contain().suppresses_baseline();
        drop(style);

        // Short circuit if inline context contains no text or inline boxes
        if !has_styles_preventing_being_collapsed_through
            && inline_layout.text.is_empty()
            && inline_layout.layout.inline_boxes().len() == 0
            && inline_layout.layout.floated_boxes().len() == 0
        {
            // Put layout back
            self.nodes[node_id]
                .data
                .downcast_element_mut()
                .unwrap()
                .inline_layout_data = Some(inline_layout);
            return LayoutOutput::from_outer_size(
                Size::ZERO.maybe_max(container_pb.sum_axes().map(Some)),
            );
        }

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
                height: if self.nodes[node_id].is_anonymous() {
                    parent_size.height
                } else {
                    available_space.height.into_option()
                },
            },
            // Atomic inlines (e.g. inline-block) establish independent formatting
            // contexts: their margins never collapse with their children's margins.
            vertical_margins_are_collapsible: taffy::Line::FALSE,
            ..inputs
        };
        self.size_inline_boxes(&mut inline_layout.layout, child_inputs, scale);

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
            .unwrap_or((
                acss::values::calc::ComputedLp::Px(0.0),
                1.0,
                IndentOptions {
                    each_line: false,
                    hanging: false,
                },
            ));
        // acrender: the first line of an image that is laid out as its text starts after the icon
        let icon = match &self.nodes[node_id].element_data() {
            Some(element) if element.image_text().is_some() => {
                crate::node::MissingImage::ICON as f32 * indent_zoom
            }
            _ => 0.0,
        };
        // Percentage indents do not contribute to intrinsic widths.
        inline_layout.layout.set_text_indent(
            (text_indent.resolve(0.0) * indent_zoom + icon) * scale,
            indent_options,
        );

        let pbw = container_pb.horizontal_components().sum() * scale;
        let width = known_dimensions
            .width
            .map(|w| (w * scale) - pbw)
            .unwrap_or_else(|| {
                // TODO: Cache content widths.
                //
                // This is a little tricky as the size of the inline boxes may depend on whether we are sizing under
                // and a min-content or max-content constraint. So if we want to compute both widths in one pass then
                // we need to store both a min-content and max-content size on each box.
                // acrender: without inline boxes they only depend on the text and the style, so the
                // cached widths hold (cleared with the layout cache, see Node::invalidate_layout_cache)
                let content_sizes = if inline_layout.layout.inline_boxes().len() == 0 {
                    inline_layout.content_widths()
                } else {
                    inline_layout.layout.calculate_content_widths()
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

        #[cfg(not(feature = "floats"))]
        let _ = block_ctx; // Suppress unused variable warning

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
            container_pb.top,
            taffy::FloatInsets::new(container_pb.left, container_pb.right),
        );
        // block_ctx.apply_content_box_inset(taffy::FloatInsets::new(container_pb.left, container_pb.right));

        if inputs.run_mode == taffy::RunMode::ComputeSize
            && inputs.axis == RequestedAxis::Horizontal
        {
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

        if by_content && available_space.width.into_option().is_some() {
            let gutter = content_box_inset.horizontal_axis_sum()
                - container_pb.horizontal_components().sum();
            let content_width = (width / scale - gutter).max(0.0);
            child_inputs.parent_size.width = Some(content_width);
            child_inputs.available_space.width = AvailableSpace::Definite(content_width);
            self.size_inline_boxes(&mut inline_layout.layout, child_inputs, scale);
        }
        #[cfg(feature = "floats")]
        let float_child_inputs = taffy::tree::LayoutInput {
            available_space: Size::MAX_CONTENT,
            ..child_inputs
        };

        // acrender: measuring breaks the lines too (see `LayoutData::disturbed`)
        self.disturbances += 1;

        let resolved_text_indent =
            text_indent.resolve((width / scale).max(0.0) / indent_zoom) * indent_zoom + icon;
        inline_layout
            .layout
            .set_text_indent(resolved_text_indent * scale, indent_options);

        let (alignment, last_line_alignment) = self.nodes[node_id]
            .style()
            .map(|s| {
                (
                    acss_to_parley::text_align(s),
                    acss_to_parley::text_align_last(s),
                )
            })
            .unwrap_or((parley::layout::Alignment::Start, None));

        inline_layout.layout.set_alignment(
            alignment,
            AlignmentOptions {
                align_when_overflowing: false,
                last_line_alignment,
            },
        );

        // acrender: lines that must start at given offsets (`BaseDocument::set_line_starts`) end
        // early, at as many characters (see `next_forced_line`); the lines are broken again after
        // each one found, as it moves the lines after it
        let line_starts =
            std::mem::take(&mut self.nodes[node_id].element_data_mut().unwrap().line_starts);
        let mut forced_lines: Vec<(usize, u32)> = Vec::new();

        #[cfg(not(feature = "floats"))]
        loop {
            // acrender: a shrink-to-fit box measured its max-content width, but the known width it is laid out at
            // comes back through percentages / padding sums in f32 (82.2 - 60.2 = 21.999998 for 22px of text):
            // the last word then wraps. Breaking only needs to tolerate that rounding, not any real overflow.
            let mut breaker = inline_layout.layout.break_lines();
            let state = breaker.state_mut();
            state.set_layout_max_advance(width + 0.01);
            state.set_line_max_advance(width + 0.01);
            let mut lines_done = 0;
            loop {
                let broke = match forced_lines.iter().find(|(line, _)| *line == lines_done) {
                    Some(&(_, chars)) => breaker.break_next_with_length(chars).is_some(),
                    None => breaker.break_next().is_some(),
                };
                if !broke {
                    break;
                }
                lines_done += 1;
            }
            breaker.finish();
            if !next_forced_line(&inline_layout, &line_starts, &mut forced_lines) {
                break;
            }
        }

        // Out-of-flow candidates bubbled up from this container and its in-flow subtree.
        // These are laid out by the out-of-flow positioning pass (`compute_oof_layout`).
        let mut oof_candidates = OofCandidates::new();

        // Perform inline layout
        #[cfg(feature = "floats")]
        loop {
            // acrender: a float is placed once, the first time the lines are broken; later times
            // (with forced lines, which come before any float) take the room it left
            let floats_placed = !forced_lines.is_empty();
            let mut breaker = inline_layout.layout.break_lines();
            let initial_slot = block_ctx.find_content_slot(0.0, 0.0, Clear::None, None);
            let mut has_active_floats = initial_slot.segment_id.is_some();
            let state = breaker.state_mut();
            // acrender: the same f32 slack as without floats (see `break_all_lines` below the cfg)
            state.set_layout_max_advance(width + 0.01);
            state.set_line_max_advance(match has_active_floats {
                true => initial_slot.width * scale,
                false => width + 0.01,
            });
            state.set_line_x(initial_slot.x * scale);
            state.set_line_y((initial_slot.y * scale) as f64);

            // TODO: revert state and retry layout if a line doesn't fit
            //
            // Save initial state. Saved state is used to revert the layout to a previous state if needed
            // (e.g. to revert a line that doesn't fit in the space it was laid out into)
            //
            // let mut saved_state = breaker.state().clone();

            let mut lines_done = 0;
            loop {
                let yield_data = match forced_lines.iter().find(|(line, _)| *line == lines_done) {
                    Some(&(_, chars)) => match breaker.break_next_with_length(chars) {
                        Some(()) => None,
                        None => break,
                    },
                    None => match breaker.break_next() {
                        Some(yield_data) => Some(yield_data),
                        None => break,
                    },
                };
                match yield_data {
                    None | Some(YieldData::LineBreak(_)) => {
                        lines_done += 1;
                        let state = breaker.state_mut();

                        if has_active_floats {
                            // TODO: revert state and retry layout if a line doesn't fit
                            // saved_state = state.clone();

                            let min_y = state.line_y() / scale as f64;
                            let next_slot =
                                block_ctx.find_content_slot(min_y as f32, 0.0, Clear::None, None);
                            has_active_floats = next_slot.segment_id.is_some();

                            state.set_line_max_advance(next_slot.width * scale);
                            state.set_line_x(next_slot.x * scale);
                            state.set_line_y((next_slot.y * scale) as f64);
                        } else {
                            state.set_line_x(0.0);
                            state.set_line_max_advance(width + 0.01);
                        }

                        continue;
                    }
                    Some(YieldData::MaxHeightExceeded(_data)) => {
                        // TODO
                        continue;
                    }
                    Some(YieldData::FloatedBox(box_break_data)) => {
                        let state = breaker.state_mut();
                        let node_id = NodeId::from_u64(box_break_data.id);

                        let (direction, clear, margin) = {
                            let style = self.child_layout_style(&self.nodes[node_id]);
                            // We can assume that the box is a float because we only set `break_on_box: true` for floats
                            if style.position().is_out_of_flow() {
                                continue;
                            }
                            let direction = match style.float() {
                                Float::Left => taffy::FloatDirection::Left,
                                Float::Right => taffy::FloatDirection::Right,
                                Float::None => unreachable!(),
                            };
                            (
                                direction,
                                style.clear(),
                                style
                                    .margin()
                                    .resolve_or_zero(child_inputs.parent_size, resolve_calc_value),
                            )
                        };

                        if floats_placed {
                            let min_y = state.line_y() / scale as f64;
                            let next_slot =
                                block_ctx.find_content_slot(min_y as f32, 0.0, Clear::None, None);
                            has_active_floats = next_slot.segment_id.is_some();
                            state.set_line_max_advance(next_slot.width * scale);
                            state.set_line_x(next_slot.x * scale);
                            state.set_line_y((next_slot.y * scale) as f64);
                            continue;
                        }

                        let margin_sum = margin.sum_axes();
                        let mut output = self.compute_child_layout(
                            crate::taffy_node_id(node_id),
                            float_child_inputs,
                        );
                        let min_y = state.line_y() as f32 / scale;

                        // Note: `pos` is content-box relative
                        let pos = block_ctx.place_floated_box(
                            crate::taffy_node_id(node_id).into(),
                            output.size + margin_sum,
                            min_y,
                            direction,
                            clear,
                            false,
                        );

                        let min_y = state.line_y() / scale as f64; //.max(pos.y as f64);
                        let next_slot =
                            block_ctx.find_content_slot(min_y as f32, 0.0, Clear::None, None);
                        has_active_floats = next_slot.segment_id.is_some();

                        state.set_line_max_advance(next_slot.width * scale);
                        state.set_line_x(next_slot.x * scale);
                        state.set_line_y((next_slot.y * scale) as f64);

                        let location = taffy::Point {
                            x: pos.x + margin.left + container_pb.left,
                            y: pos.y + margin.top + container_pb.top,
                        };
                        let layout = self.nodes[node_id].unrounded_layout_mut();
                        layout.size = output.size;
                        layout.location = location;
                        layout.margin = margin;

                        // Translate anchors from item-relative to container-relative
                        // coordinates and collect candidates bubbled from the float's subtree
                        if !output.oof_candidates.is_empty() {
                            output.oof_candidates.translate(location);
                            oof_candidates.append(&mut output.oof_candidates);
                        }

                        // dbg!(&layout.size);
                        // dbg!(&layout.location);
                    }
                }
            }
            breaker.finish();
            if !next_forced_line(&inline_layout, &line_starts, &mut forced_lines) {
                break;
            }
        }
        self.nodes[node_id].element_data_mut().unwrap().line_starts = line_starts;

        // Propagate the height consumed by floats placed within this container to the
        // enclosing block context (so that the BFC root can contain them)
        #[cfg(feature = "floats")]
        let float_height_contribution = block_ctx.floated_content_height_contribution();
        #[cfg(feature = "floats")]
        outer_block_ctx.add_child_floated_content_height_contribution(
            container_pb.top + float_height_contribution,
        );

        inline_layout.generation = self.nodes.next_text_generation();

        // Parley lays out empty text as a single strut-height line (text-editor semantics),
        // but a line box containing no text, inline boxes or other in-flow content is a
        // zero-height line box in CSS (CSS2 §9.4.2).
        // acrender: a button input keeps that line for an empty label (Chrome's html.css gives it
        // `-internal-empty-line-height: fabricated`)
        let fabricated_line = self.nodes[node_id]
            .element_data()
            .is_some_and(|e| e.is_button_input());
        let has_inline_content = !inline_layout.text.is_empty()
            || inline_layout.layout.inline_boxes().len() > 0
            || fabricated_line;

        let mut height = if has_inline_content {
            inline_layout.layout.height()
        } else {
            0.0
        };

        // A forced line break (e.g. `<br>` or a preserved newline) at the end of the inline
        // content ends the final line box without starting a new one. Parley still emits an
        // empty line after it (so that editors have a line to place the cursor on), so that
        // line is excluded from the measured height.
        let line_count = inline_layout.layout.len();
        if line_count >= 2
            && let (Some(prev_line), Some(last_line)) = (
                inline_layout.layout.get(line_count - 2),
                inline_layout.layout.get(line_count - 1),
            )
            && prev_line.break_reason() == BreakReason::Explicit
            && last_line.text_range().is_empty()
            && last_line.items().next().is_none()
        {
            height -= last_line.metrics().line_height;
        }

        #[cfg(feature = "floats")]
        {
            if is_bfc_root {
                height = height.max(float_height_contribution * scale)
            };
        }

        // acrender: `line-clamp` / `-webkit-line-clamp`: the box ends after its N-th line
        inline_layout.clamp =
            super::line_clamp(&self.nodes, node_id).filter(|&n| inline_layout.layout.len() > n);
        if let Some(line) = inline_layout
            .clamp
            .and_then(|n| inline_layout.layout.get(n - 1))
        {
            height = line.metrics().block_max_coord;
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
        let content_width = f32_max(width, inline_layout.layout.width()) / scale;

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

        let container_direction = self.layout_style_of(&self.nodes[node_id]).direction();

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
        inline_layout.block_offset = block_offset;
        let line_box_top = container_pb.top + block_offset;

        // One walk of the lines' items: the atomic inline boxes in them, placed below, and (acrender)
        // what the inline elements take of them (`TextLayout::pieces`), recorded each time the
        // lines are broken so that they always go with them
        let mut pieces = std::mem::take(&mut inline_layout.pieces);
        pieces.clear();
        let mut ordinary_boxes = Vec::new();
        for (index, line) in inline_layout.layout.lines().enumerate() {
            for item in line.items() {
                if let parley::layout::PositionedLayoutItem::InlineBox(ibox) = &item
                    && crate::node::InlineEdge::of(ibox.id).is_none()
                {
                    ordinary_boxes.push((Some(line), ibox.id, ibox.x, ibox.y));
                }
                crate::node::LinePiece::add(&mut pieces, (index, &line), &item);
            }
        }

        // acrender: the offsets of the relatively positioned spans, which move what is in them, and
        // the positioned spans, which paint as layers
        if inputs.run_mode == RunMode::PerformLayout {
            let content = final_size - content_box_inset.sum_axes();
            let definite_height = node_size.height.is_some();
            let (shifts, layers) = self.inline_span_shifts(node_id, content, definite_height);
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
        // acrender: what the atomic inline boxes reach in the root's scrollable overflow
        let (border_of_root, mut boxes_overflow) = (border, None);
        let extracted_boxes = inline_layout.layout.floated_boxes().map(|ibox| {
            let (line, x) = inline_layout
                .layout
                .primary_caret(ibox.index)
                .map_or((None, 0.0), |(line, x)| (Some(line), x));
            (line, ibox.id, x, 0.0)
        });
        for (line, box_id, box_x, box_y) in ordinary_boxes.into_iter().chain(extracted_boxes) {
            if crate::node::InlineEdge::of(box_id).is_some() {
                continue;
            }
            let order = ibox_order;
            ibox_order += 1;
            let node = &self.nodes[NodeId::from_u64(box_id)];
            let style = self.child_layout_style(node);
            let padding = style
                .padding()
                .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
            let border = style
                .border()
                .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);
            let margin = style
                .margin()
                .resolve_or_zero(child_inputs.parent_size, resolve_calc_value);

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
            let box_inputs = inline_box_inputs(style.size().width, margin, child_inputs);
            let clip = (style.overflow(), style.contain());
            drop(style);

            if is_absolute {
                // The static-position rectangle
                // (https://www.w3.org/TR/css-position-3/#staticpos-rect):
                // - An inline-level box's rectangle is zero-width at its position
                //   within the line (`box_y` is the baseline as out-of-flow boxes are
                //   zero-sized) and spans the line box in the block axis.
                // - A block-level box's rectangle spans the containing block's content
                //   box in the inline axis and is zero-height below the line box.
                let (line_top, line_bottom) =
                    line.as_ref().map_or((line_box_top, line_box_top), |line| {
                        let metrics = line.metrics();
                        (
                            metrics.block_min_coord / scale + line_box_top,
                            metrics.block_max_coord / scale + line_box_top,
                        )
                    });
                // acrender: moved with the relatively positioned spans it is in, as in Chrome
                let shift = inline_layout.shift_of(NodeId::from_u64(box_id));
                let (line_top, line_bottom) = (line_top + shift.y, line_bottom + shift.y);
                let (inline_area, block_area) = if is_inline_level {
                    let x = (box_x / scale) + container_pb.left + shift.x;
                    (
                        taffy::Line { start: x, end: x },
                        taffy::Line {
                            start: line_top,
                            end: line_bottom,
                        },
                    )
                } else {
                    (
                        taffy::Line {
                            start: container_pb.left,
                            end: final_size.width - container_pb.right,
                        },
                        taffy::Line {
                            start: line_bottom,
                            end: line_bottom,
                        },
                    )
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
                            container_direction.is_rtl(),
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
            } else {
                // Re-measure the box to get its border-box size (this hits the layout
                // cache). The size cannot be recovered from `ibox` dimensions as the
                // space reserved in the line is clamped to be non-negative.
                let mut output = self.compute_child_layout(taffy::NodeId::from(box_id), box_inputs);
                let span_shift = inline_layout.shift_of(NodeId::from_u64(box_id));
                let size = output.size;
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
                layout.location.x =
                    (box_x / scale) + margin.left + container_pb.left + inset_offset.x;
                // Parley positions the margin box; offset to the border box even
                // when a negative top margin makes it extend above the margin box.
                layout.location.y = (box_y / scale) + margin.top + line_box_top + inset_offset.y;
                // acrender: moved with the relatively positioned spans it is in
                layout.location.x += span_shift.x;
                layout.location.y += span_shift.y;
                layout.padding = padding; //.map(|p| p / scale);
                layout.border = border; //.map(|p| p / scale);
                layout.margin = margin;
                // acrender: the box and what overflows it (a long word in a narrow inline block)
                // reach into the root's scrollable overflow, as a block's children into its
                let frame = Point {
                    x: border_of_root.left,
                    y: border_of_root.top,
                };
                if let Some(reach) =
                    super::boxes::overflow_reach(layout, frame, clip, is_scroll_container)
                {
                    boxes_overflow =
                        Some(boxes_overflow.map_or(reach, |r: taffy::Rect<f32>| r.union(reach)));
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

        let line_baseline =
            |line: parley::Line<'_, _>| (line.metrics().baseline / scale) + line_box_top;
        let exports_baseline = has_inline_content && !suppresses_baseline;
        // acrender: from lines with content (an empty line box does not exist, CSS2 §9.4.2), or a
        // button input's line for its empty label
        let content_lines = || {
            let lines = inline_layout.layout.lines();
            let lines = exports_baseline.then_some(lines).into_iter().flatten();
            lines.filter(|line| fabricated_line || line.items().next().is_some())
        };
        let first_baseline = content_lines().next().map(line_baseline);
        let last_baseline = content_lines().next_back().map(line_baseline);

        if inputs.run_mode == RunMode::PerformLayout {
            inline_layout.padding_border = container_pb;
            inline_layout.content_size = final_size - content_box_inset.sum_axes();
        }

        // Put layout back
        self.nodes[node_id]
            .data
            .downcast_element_mut()
            .unwrap()
            .inline_layout_data = Some(inline_layout);

        let oof_position_inset = taffy::Rect {
            left: border.left,
            right: border.right + scrollbar_gutter.x,
            top: border.top,
            bottom: border.bottom + scrollbar_gutter.y,
        };

        LayoutOutput {
            size: final_size,
            scrollable_overflow_rect: {
                // acrender: the lines from the padding box's start; a scroll container's end
                // padding past them (Taffy's block layout too), any other box's not: its padding
                // is in its own box, and what overflows it is the lines alone
                let end_padding = match is_scroll_container {
                    true => (padding.right, padding.bottom),
                    false => (0.0, 0.0),
                };
                let lines = taffy::Rect {
                    left: 0.0,
                    right: padding.left + content_width + end_padding.0,
                    top: 0.0,
                    bottom: padding.top
                        + measured_size.height
                        + block_offset.max(0.0)
                        + end_padding.1,
                };
                let mut rect = boxes_overflow.map_or(lines, |boxes| lines.union(boxes));
                if is_scroll_container {
                    (rect.left, rect.top) = (rect.left.max(0.0), rect.top.max(0.0));
                }
                taffy::ScrollableOverflow::new(rect, taffy::Point { x: false, y: false })
            },
            baselines: taffy::Baselines {
                first: first_baseline,
                last: last_baseline,
            },
            top_margin: CollapsibleMarginSet::ZERO,
            bottom_margin: CollapsibleMarginSet::ZERO,
            margins_can_collapse_through: !has_styles_preventing_being_collapsed_through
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
    let last_float = inline.layout.floated_boxes().map(|float| float.index).max();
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
        if forced.iter().any(|(line, _)| *line == index) {
            continue;
        }
        let chars = inline.text[range.start..start].chars().count();
        forced.push((index, u32::try_from(chars).unwrap_or(u32::MAX)));
        return true;
    }
    false
}
