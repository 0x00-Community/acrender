use crate::render::*;

impl<'dom, 'a> DocumentPainter<'dom, 'a> {
    /// Renders a node, but is guaranteed that the node is an element
    /// This is because the font_size is calculated from layout resolution and all text is rendered directly here,
    /// instead
    /// of a separate text stroking phase.
    ///
    /// In Blitz, text styling gets its attributes from its container element/resolved styles
    /// In other libraries, text gets its attributes from a `text` element - this is not how HTML works.
    ///
    /// Approaching rendering this way guarantees we have all the styles we need when rendering text with not having
    /// to traverse back to the parent for its styles, or needing to pass down styles
    pub(in crate::render) fn render_element(
        &self,
        scene: &mut Scene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];

        // acrender: while recording a fragment, a boundary child becomes a reference (it gets its own
        // fragment) and every other element is noted as one this fragment depends on
        let recording = self.recording.borrow().last().map(|b| b.node);
        if recording.is_none() && self.pinned.contains(&node_id) {
            return;
        }
        if let Some(root) = recording {
            if root != node_id && (PaintCache::is_boundary(node) || self.pinned.contains(&node_id))
            {
                let r = Ref {
                    at: scene.commands.len(),
                    node: node_id,
                    transform: parent_style_transform,
                };
                self.recording
                    .borrow_mut()
                    .last_mut()
                    .expect("recording")
                    .refs
                    .push(r);
                return;
            }
            let selection = self.selection_ranges.get(&node_id).copied();
            self.recording
                .borrow_mut()
                .last_mut()
                .expect("recording")
                .visit(self.dom, node, selection);
        }

        // Only draw elements with a style
        let Some(style) = node.style() else {
            return;
        };

        // Early return if the element is hidden (`display: contents` generates no box of its own)
        if matches!(style.groups.display(), Display::None | Display::Contents) {
            return;
        }

        // Hide inputs with type=hidden
        // Implemented here rather than using the style engine for performance reasons
        if node.data.is_element_with_tag_name(&local_name!("input"))
            && node.attr(local_name!("type")) == Some("hidden")
        {
            return;
        }

        // acrender: `visibility: hidden` / `collapse` hides only what the element paints itself; its
        // descendants paint by their own `visibility` (CSS 2.1 §11.2), and its clips and effects still
        // apply to them
        let shown = *style.groups.visibility() == Visibility::Visible;

        let opacity = style.groups.opacity().0;
        if opacity == 0.0 {
            return;
        }
        let has_opacity = opacity < 1.0;

        // TODO: account for overflow_x vs overflow_y
        let overflow_x = *style.groups.overflow_x();
        let overflow_y = *style.groups.overflow_y();
        // `contain: paint` (and stronger values like `strict`/`content`) clips the element's
        // contents to its padding box. Paint containment does not apply to non-atomic inlines
        // or internal table boxes other than table-cell.
        let contain_paint = contains_paint(style.groups.contain()) && {
            let display = *style.groups.display();
            let is_inline_flow = matches!(
                display,
                Display::Pair {
                    outside: Outside::Inline,
                    inside: Inside::Flow,
                    ..
                }
            );
            let is_internal_table_box_other_than_cell = matches!(
                display,
                Display::Internal(
                    Internal::TableRowGroup
                        | Internal::TableHeaderGroup
                        | Internal::TableFooterGroup
                        | Internal::TableRow
                        | Internal::TableColumnGroup
                        | Internal::TableColumn
                )
            );
            !is_inline_flow && !is_internal_table_box_other_than_cell
        };
        let is_image = node
            .element_data()
            .and_then(|e| e.raster_image_data())
            .is_some();
        let is_sub_doc = node
            .element_data()
            .and_then(|el| el.sub_doc_data())
            .is_some();
        let is_text_input = node
            .element_data()
            .and_then(|el| el.text_input_data())
            .is_some();
        // The root element's overflow is propagated to the viewport (which is clipped by the
        // window/surface bounds), so the root element must not clip its own overflow.
        let is_root_element = self.root_element_id == Some(node_id);
        let should_clip = !is_root_element
            && (is_image
                || is_sub_doc
                || is_text_input
                || contain_paint
                || !matches!(overflow_x, Overflow::Visible)
                || !matches!(overflow_y, Overflow::Visible));

        // Apply padding/border offset to inline root
        let taffy::Layout {
            size,
            border,
            padding,
            location,
            ..
        } = *node.final_layout();
        let box_position = Vec2::new(location.x as f64, location.y as f64) * self.scale;
        let box_size = Size::new(size.width as f64, size.height as f64);
        // acrender: in the element's own space, like `overflow` (upstream placed it at
        // `box_position`, unscaled, which `transform` translates by again: the culling and fragment
        // bounds grew by the element's position, so a moved fragment never looked in view)
        let border_box = Rect::from_origin_size(Point::ZERO, box_size * self.scale);
        let scaled_pb = (padding + border).map(f64::from);
        let content_position = kurbo::Point {
            x: scaled_pb.left,
            y: scaled_pb.top,
        };
        let content_box_size = kurbo::Size {
            width: (size.width as f64 - scaled_pb.left - scaled_pb.right) * self.scale,
            height: (size.height as f64 - scaled_pb.top - scaled_pb.bottom) * self.scale,
        };

        // Don't render things that are out of view
        let overflow = *node.scrollable_overflow();
        let transform = parent_style_transform
            * Affine::translate(box_position)
            * node.transform().as_deref().copied().unwrap_or_default();

        // acrender: while recording a fragment `transform` is in the fragment's local space; its
        // placement on screen (where this frame puts it) maps it back for culling
        let screen_transform = self.screen_transform(transform);
        let screen_bbox = screen_transform.transform_rect_bbox(overflow.union(border_box));

        // Cull elements that fall entirely outside the current clip rectangle. In addition to
        // the viewport, `clip_rect` is narrowed by any ancestor scrollport (see below), so this
        // also culls elements scrolled out of view inside a clipping/scrolling container.
        let culled = screen_bbox.x1 < clip_rect.x0
            || screen_bbox.x0 > clip_rect.x1
            || screen_bbox.y1 < clip_rect.y0
            || screen_bbox.y0 > clip_rect.y1;
        if let Some(b) = self.recording.borrow_mut().last_mut() {
            b.painted(
                culled.then_some(overflow),
                transform.transform_rect_bbox(overflow.union(border_box)),
            );
        }
        if culled {
            return;
        }

        // Cull elements whose transformed geometry is not representable in f32 (e.g.
        // `transform: scale(99e99)`): the renderer works in f32 and flattening such paths
        // can attempt to allocate an unbounded number of line segments.
        // acrender: the element's own box, not `screen_bbox`: that holds the overflow, which a
        // descendant too large for f32 (`border: calc(infinity * 1px)` sums to infinity) makes
        // infinite in every ancestor, so the root and with it the whole page was left out
        let own_bbox = screen_transform.transform_rect_bbox(border_box);
        let f32_max = f64::from(f32::MAX);
        if !own_bbox.is_finite()
            || [own_bbox.x0, own_bbox.y0, own_bbox.x1, own_bbox.y1]
                .iter()
                .any(|c| c.abs() > f32_max)
        {
            return;
        }

        // Optimise zero-area (/very small area) clips by not rendering at all
        let clip_area = content_box_size.width * content_box_size.height;
        let overflow_area =
            node.scrollable_overflow().width() * node.scrollable_overflow().height();
        if should_clip && clip_area < 0.01 && overflow_area < 0.01 {
            return;
        }

        // Apply CSS transform property (where transforms are 2d)

        let Some(mut cx) = self.element_cx(node, *node.final_layout(), transform) else {
            return;
        };

        // If this element clips its overflow it establishes a scrollport: narrow the clip
        // rectangle passed to descendants to the visible (clipped) region so that content
        // scrolled out of view is culled rather than drawn and clipped away. The box used
        // here matches the clip applied to the content below.
        // acrender: cached and reference painting cull against the viewport only (a fragment is reused
        // wherever it lands, not just inside the scrollport it was recorded in)
        let child_clip_rect = if should_clip && self.scrollport_cull {
            // acrender: the box's rect (the bounding box of its path)
            let clip_box = if is_text_input {
                cx.frame.content_box
            } else {
                cx.frame.padding_box
            };
            clip_rect.intersect(screen_transform.transform_rect_bbox(clip_box))
        } else {
            clip_rect
        };

        // Compute clip-path (if any) and wrap all rendering in a clip layer
        let clip_path_for_layer = cx.clip_path_shape().map(|mut path| {
            path.apply_affine(Affine::scale(self.scale));
            path
        });

        // CSS 2 `clip` property (absolutely positioned elements only). Applies to the whole of
        // the element's rendering (including outlines and shadows), so it is the outermost layer.
        let css_clip_rect = cx.css_clip_rect();
        if css_clip_rect.is_some_and(|rect| rect.is_zero_area()) {
            return;
        }
        if let Some(rect) = &css_clip_rect {
            layers::push_layer(scene, rect, 1.0, cx.transform, None, None);
        }

        // acrender: the outline is drawn last (below), over the background and content
        let outline_transform = cx.transform;
        if shown {
            cx.draw_outset_box_shadow(scene);
        }

        // clip-path clip ayer
        layers::maybe_with_layer(
            scene,
            clip_path_for_layer.as_ref(),
            1.0,
            cx.transform,
            None,
            None,
            |scene| {
                // If the element has a CSS `mask`, then push an isolation layer for the
                // masked content. The mask is applied when the layer is popped below.
                let mask_layer_pushed = cx.maybe_push_css_mask_layer(scene);
                // `cx.transform` is mutated to apply scroll offsets while drawing content.
                // Save it so that the mask can be drawn untransformed by scroll offsets.
                let unscrolled_transform = cx.transform;

                let filter = convert_filters(style, style.groups.filter()).map(Arc::new);
                let backdrop_filter =
                    convert_filters(style, style.groups.backdrop_filter()).map(Arc::new);

                // Adjust effect layer clip by filter expansion area
                //
                // Returns a rectangle centered at the origin representing how much the filter
                // expands the processing region in each direction. The rect coordinates are:
                // - x0: negative left expansion
                // - y0: negative top expansion
                // - x1: positive right expansion
                // - y1: positive bottom expansion
                let filter_expansion_area =
                    filter.as_ref().map(|f| f.expansion()).unwrap_or(Rect::ZERO);

                // acrender: the border box (the bounding box of its path)
                let mut effect_layer_clip = cx.frame.border_box;
                effect_layer_clip.x0 += filter_expansion_area.x0;
                effect_layer_clip.y0 += filter_expansion_area.y0;
                effect_layer_clip.x1 += filter_expansion_area.x1;
                effect_layer_clip.y1 += filter_expansion_area.y1;

                // Opacity/Filter layer if box has opacity or a filter.
                // Clipped to border-box as it needs to include the background and borders.
                let has_effect = has_opacity || filter.is_some() || backdrop_filter.is_some();
                // acrender: a backdrop filter's layer carries the element's corners and system glass
                let shape = backdrop_filter.is_some().then(|| cx.layer_shape());
                layers::maybe_with_shaped_layer(
                    scene,
                    has_effect.then_some(&effect_layer_clip),
                    opacity,
                    cx.transform,
                    filter,
                    backdrop_filter,
                    shape,
                    |scene| {
                        // acrender: the canvas already has this element's background
                        // acrender: the theme draws a native checkbox, radio or range box, and a
                        // native button's, field's or drop-down box's face and frame, not their
                        // background and border
                        let widget = cx.theme_draws_box();
                        let native_box = cx.native_box();
                        let themed = widget || native_box.is_some();
                        if shown && Some(node_id) != self.canvas_background && !themed {
                            cx.draw_background(scene);
                        }
                        if let Some(native_box) = native_box.filter(|_| shown) {
                            cx.draw_native_box(scene, native_box);
                        }
                        // acrender: as Chrome's theme painter, in the background phase (so under an
                        // inset shadow)
                        if shown && widget {
                            cx.draw_input(scene);
                        }
                        if shown {
                            cx.draw_inset_box_shadow(scene);
                        }
                        cx.draw_table_row_backgrounds(scene);
                        if shown {
                            cx.draw_table_borders(scene);
                        }
                        if shown && !themed {
                            cx.draw_border(scene);
                        }

                        // TODO: allow layers with opacity to be unclipped (overflow: visible)
                        let clip = should_clip.then(|| {
                            if is_text_input {
                                cx.frame.content_box_path()
                            } else {
                                cx.frame.padding_box_path()
                            }
                        });
                        // acrender: layers adopted from a containing block outside this element
                        // paint outside its overflow clip, in their place in the paint order; a
                        // stacking context paints its scrollbars among its layers
                        let own = OwnPaint {
                            clip: clip.as_ref(),
                            transform: cx.transform,
                            cull: clip_rect,
                        };

                        // Clip layer if box requires clipping. Opacity set to 1.0
                        layers::maybe_with_layer(
                            scene,
                            clip.as_ref(),
                            1.0, // opacity
                            cx.transform,
                            None,
                            None,
                            |scene| {
                                // Now that background has been drawn, offset pos and cx in order to draw our contents
                                // scrolled
                                let content_position = Point {
                                    x: content_position.x - node.scroll_offset().x,
                                    y: content_position.y - node.scroll_offset().y,
                                };

                                // acrender: scroll in the element's space (an ancestor's scale applies)
                                cx.transform = cx.transform.pre_translate(Vec2 {
                                    x: -node.scroll_offset().x * self.scale,
                                    y: -node.scroll_offset().y * self.scale,
                                });
                                cx.draw_negative_z_children(
                                    scene,
                                    cx.transform,
                                    child_clip_rect,
                                    own,
                                );
                                if shown {
                                    cx.draw_image(scene);
                                    cx.draw_canvas_picture(scene);
                                    #[cfg(feature = "svg")]
                                    cx.draw_svg(scene);
                                    cx.draw_sub_document(scene);
                                    if !widget {
                                        cx.draw_input(scene);
                                    }
                                    cx.draw_gauge(scene);
                                    cx.draw_select(scene);
                                    cx.draw_text_input_text(scene, content_position);
                                }
                                cx.draw_inline_layout(scene, content_position);
                                if shown {
                                    cx.draw_marker(scene, content_position);
                                }
                                cx.draw_children(scene, cx.transform, child_clip_rect, own);
                            },
                        );

                        // Overlay scrollbars, drawn unscrolled above the
                        // clipped content.
                        // acrender: unless a stacking context draws them after the layers this
                        // element contains: this element's own (`draw_layers`) or its nearest
                        // (`Node::hoisted_scrollbars`)
                        #[cfg(feature = "scrollbars")]
                        if node.stacking_context.is_none() && !node.hoisted_scrollbars.get() {
                            cx.draw_scrollbars(scene, unscrolled_transform);
                        }
                    },
                );

                // Apply the CSS `mask` (if any) to the content drawn above
                cx.transform = unscrolled_transform;
                cx.maybe_pop_css_mask_layer(scene, mask_layer_pushed);
            },
        );

        cx.transform = outline_transform;
        if shown {
            cx.draw_outline(scene);
        }

        if css_clip_rect.is_some() {
            scene.pop_layer();
        }
    }

    /// acrender: `transform` (in the space of the fragment being recorded, if any) to the screen:
    /// the fragment's placement on screen this frame maps it back, as culling needs
    pub(in crate::render) fn screen_transform(&self, transform: Affine) -> Affine {
        let placement = self
            .recording
            .borrow()
            .last()
            .map_or(Affine::IDENTITY, |b| b.placement);
        Affine::translate(Vec2 {
            x: -self.initial_x,
            y: -self.initial_y,
        }) * placement
            * transform
    }

    pub(in crate::render) fn render_node(
        &self,
        scene: &mut Scene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];

        match &node.data {
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                self.render_element(scene, node_id, parent_style_transform, clip_rect)
            }
            NodeData::Text(TextNodeData { .. }) => {
                // Text nodes should never be rendered directly
                // (they should always be rendered as part of an inline layout)
                // unreachable!()
            }
            NodeData::Document(_) => {}
            // NodeData::Doctype => {}
            NodeData::Comment { .. } => {} // NodeData::ProcessingInstruction { .. } => {}
        }
    }

    /// acrender: one line's piece of an inline element with edges (see blitz-dom `InlineEdge` and
    /// text.rs): its background and border, drawn like a block's with `frame` as the box (sides and
    /// corners cut where the element wraps already left out of it)
    pub(crate) fn draw_inline_fragment(
        &'dom self,
        scene: &mut impl PaintScene,
        node: &'dom Node,
        frame: CssBox,
        transform: Affine,
        text_clip: crate::text::TextClip<'dom>,
    ) {
        let Some(mut cx) = self.element_cx(node, Layout::new(), transform) else {
            return;
        };
        cx.frame = frame;
        cx.text_clip = Some(text_clip);
        cx.draw_background(scene);
        cx.draw_border(scene);
    }

    pub(in crate::render) fn element_cx(
        &'dom self,
        node: &'dom Node,
        layout: Layout,
        transform: Affine,
    ) -> Option<ElementCx<'dom, 'a>> {
        let style = node.style()?.clone();

        let scale = self.scale;

        // todo: maybe cache this so we don't need to constantly be figuring it out
        // It is quite a bit of math to calculate during render/traverse
        // Also! we can cache the bezpaths themselves, saving us a bunch of work
        // acrender: a fieldset with a rendered legend paints its box from the border through the
        // legend's middle, with a gap in the border behind the legend
        let (frame, legend_gap) = match self.dom.rendered_legend(node.id) {
            Some(legend) => fieldset_frame(&style, &layout, self.dom.get_node(legend), scale),
            None => (create_css_rect(&style, &layout, scale), None),
        };

        let element = node.element_data().unwrap();

        Some(ElementCx {
            context: self,
            frame,
            legend_gap,
            scale,
            style,
            node,
            element,
            transform,
            #[cfg(feature = "svg")]
            svg: match element.image_data() {
                Some(acdom::node::ImageData::Svg(svg)) => Some(svg),
                _ => None,
            },
            #[cfg(feature = "svg")]
            svg_simple: element.svg_simple(),
            text_input: element.text_input_data(),
            list_item: element.list_item_data.as_deref(),
            canvas: None,
            text_clip: None,
        })
    }
}
