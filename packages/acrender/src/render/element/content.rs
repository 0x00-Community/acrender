use crate::render::*;

impl ElementCx<'_, '_> {
    /// Paint overlay scrollbar thumbs for scroll containers: `overflow:
    /// scroll`, or `auto` when the content overflows (never `hidden`/`clip`,
    /// which scroll only programmatically). Thumbs appear on scroll and fade
    /// out after a delay ([`BaseDocument::scrollbar_opacity`]); never-scrolled
    /// containers paint nothing, keeping thumbs out of static reftest
    /// screenshots.
    ///
    /// Geometry comes from [`Node::scrollbar_thumb`], shared with the
    /// thumb-drag hit testing in blitz-dom.
    #[cfg(feature = "scrollbars")]
    pub(in crate::render) fn draw_scrollbars(&self, scene: &mut impl PaintScene) {
        // css-scrollbars-1 scrollbar-color: author thumb/track colors
        use acdom::node::ScrollbarRef;
        use taffy::AbsoluteAxis;
        // acrender: read here from acss (blitz-dom's `Node::scrollbar_color` reads Stylo)
        use acdom::acss::values::effects::ScrollbarColorOf;
        let (custom_thumb, custom_track) = match self.style.groups.scrollbar_color() {
            ScrollbarColorOf::Auto => (None, None),
            ScrollbarColorOf::Colors(thumb, track) => (
                Some(values::color(&self.style, thumb)),
                Some(values::color(&self.style, track)),
            ),
        };

        let drag_target = self.context.scrollbar_drag_target;
        let hovered_thumb = self.context.hovered_scrollbar;

        // scrollbar-color doesn't affect overlay visibility: persistence is
        // UA policy, not author styling.
        let node_id = self.node.id;
        let opacity = self.context.dom.scrollbar_opacity(node_id);
        if opacity == 0.0 {
            return;
        }

        // Default thumb palette for the used color scheme; thumbs paint as
        // fill plus a thin contrast stroke so they read over same-colored
        // content.
        let dark_scheme =
            self.context.dom.viewport().color_scheme == acdom::traits::shell::ColorScheme::Dark;
        let (thumb_rest, thumb_hover, thumb_active, stroke_color) = if dark_scheme {
            (
                Color::from_rgba8(214, 214, 214, 178),
                Color::from_rgba8(190, 190, 190, 222),
                Color::from_rgba8(172, 172, 172, 255),
                Color::from_rgba8(0, 0, 0, 102),
            )
        } else {
            (
                Color::from_rgba8(128, 128, 128, 178),
                Color::from_rgba8(152, 152, 152, 222),
                Color::from_rgba8(170, 170, 170, 255),
                Color::from_rgba8(255, 255, 255, 102),
            )
        };

        // Chromium's hovered/pressed scrollbar contrast ratios.
        const HOVER_CONTRAST: f32 = 1.8;
        const ACTIVE_CONTRAST: f32 = 1.3;

        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !self.node.wants_scrollbar(axis) {
                continue;
            }
            let Some(thumb) = self.node.scrollbar_thumb(axis) else {
                continue;
            };

            let rect = thumb.scale_from_origin(self.scale);

            // Track (only when the author specified a track color)
            if let Some(track_color) = custom_track {
                let padding_box = self.frame.padding_box;
                let track_rect = match axis {
                    AbsoluteAxis::Horizontal => {
                        Rect::new(padding_box.x0, rect.y0, padding_box.x1, rect.y1)
                    }
                    AbsoluteAxis::Vertical => {
                        Rect::new(rect.x0, padding_box.y0, rect.x1, padding_box.y1)
                    }
                };
                scene.fill(
                    Fill::NonZero,
                    self.transform,
                    track_color.multiply_alpha(opacity),
                    None,
                    &track_rect,
                );
            }

            let this = ScrollbarRef { node_id, axis };
            let is_active = drag_target == Some(this);
            let is_hovered = hovered_thumb == Some(this);
            let color = match custom_thumb {
                Some(base) if is_active => crate::color::blend_for_contrast(base, ACTIVE_CONTRAST),
                Some(base) if is_hovered => crate::color::blend_for_contrast(base, HOVER_CONTRAST),
                Some(base) => base,
                None if is_active => thumb_active,
                None if is_hovered => thumb_hover,
                None => thumb_rest,
            };
            let radius = match axis {
                AbsoluteAxis::Horizontal => rect.height() / 2.0,
                AbsoluteAxis::Vertical => rect.width() / 2.0,
            };
            scene.fill(
                Fill::NonZero,
                self.transform,
                color.multiply_alpha(opacity),
                None,
                &rect.to_rounded_rect(radius),
            );
            // Contrast stroke, default thumbs only: an author-specified
            // scrollbar-color is rendered exactly as given.
            if custom_thumb.is_none() {
                let stroke_width = self.scale;
                let stroke_rect = rect.inset(-stroke_width / 2.0);
                scene.stroke(
                    &Stroke::new(stroke_width),
                    self.transform,
                    stroke_color.multiply_alpha(opacity),
                    None,
                    &stroke_rect.to_rounded_rect(radius - stroke_width / 2.0),
                );
            }
        }
    }

    /// acrender: "…" for `text-overflow: ellipsis` (when the box clips its overflow) and
    /// `-webkit-line-clamp`, with the marker shaped by layout.
    pub(in crate::render) fn ellipsis<'l>(&self, text_layout: &'l TextLayout) -> Option<crate::text::Ellipsis<'l>> {
        use acdom::acss::values::text::OverflowSide;
        let marker = text_layout.ellipsis.as_ref()?;
        let groups = &self.style.groups;
        let clips = *groups.overflow_x() != Overflow::Visible;
        // the box's content width before layout was rounded to device pixels: a box sized to its text can come out
        // a fraction of a pixel narrower than the text once rounded, which is no overflow (Chrome keeps layout in
        // fractional units and snaps only when painting)
        let u = self.node.unrounded_layout();
        let unrounded = (u.size.width - u.border.left - u.border.right - u.padding.left - u.padding.right) as f64 * self.scale;
        Some(crate::text::Ellipsis {
            end: self.frame.content_box.width().max(unrounded) as f32,
            marker,
            // the end side's value (one value is the end side's, two are left then right)
            overflow: clips
                && matches!(groups.text_overflow().0.last(), Some(OverflowSide::Ellipsis)),
            clamp_line: text_layout.clamp.map(|n| n - 1),
            align: {
                let rtl = *groups.direction() == Direction::Rtl;
                match *groups.text_align() {
                    TextAlign::Center | TextAlign::WebkitCenter | TextAlign::MozCenterOrInherit => {
                        0.5
                    }
                    TextAlign::Right | TextAlign::WebkitRight => 1.0,
                    TextAlign::End => (!rtl).into(),
                    TextAlign::Start | TextAlign::MatchParent => rtl.into(),
                    TextAlign::Left
                    | TextAlign::WebkitLeft
                    | TextAlign::Justify
                    | TextAlign::JustifyAll => 0.0,
                }
            },
        })
    }

    pub(in crate::render) fn draw_inline_layout(&self, scene: &mut impl PaintScene, pos: Point) {
        if self.node.flags.is_inline_root() {
            let text_layout = self.element
                .inline_layout_data
                .as_ref()
                .unwrap_or_else(|| {
                    panic!(
                        "Tried to render node marked as inline root that does not have an inline layout: {:?}",
                        self.node
                    );
                });

            let pos = Point {
                x: pos.x,
                y: pos.y + text_layout.block_offset as f64,
            };
            let transform =
                self.transform * Affine::translate((pos.x * self.scale, pos.y * self.scale));

            // Render inline element backgrounds (e.g. `<span style="background: ...">`)
            // behind the text and selection highlight.
            crate::text::draw_inline_backgrounds(
                scene,
                &text_layout.layout,
                self.context,
                transform,
                self.node.id,
            );

            // Render text selection highlight (if any) using cached selection ranges
            if let Some(&(sel_start, sel_end)) = self.context.selection_ranges.get(&self.node.id) {
                crate::text::draw_text_selection(
                    scene,
                    &text_layout.layout,
                    transform,
                    sel_start,
                    sel_end,
                );
            }

            // Render text
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            crate::text::stroke_text(
                scene,
                text_layout.layout.lines(),
                self.context.dom,
                transform,
                self.scale,
                self.node.id,
                self.ellipsis(text_layout),
                &mut draw_text_context,
            );
        }
    }

    pub(in crate::render) fn draw_text_input_text(&self, scene: &mut impl PaintScene, pos: Point) {
        // Render the text in text inputs
        if let Some(input_data) = self.text_input {
            // For single-line inputs, add an offset to vertically center the text input layout
            // within the content box of it's node.
            let y_offset = self.node.text_input_v_centering_offset(self.scale);
            let pos = Point {
                x: pos.x,
                y: pos.y + y_offset,
            };

            // Apply the scroll offset (stored in CSS pixels, scaled here to device pixels) so
            // that the caret stays visible. Single-line inputs scroll horizontally; multi-line
            // inputs scroll vertically.
            let scroll_offset = input_data.scroll_offset as f64 * self.scale;
            let (scroll_x, scroll_y) = if input_data.is_multiline {
                (0.0, scroll_offset)
            } else {
                (scroll_offset, 0.0)
            };

            let transform = self.transform
                * Affine::translate((pos.x * self.scale - scroll_x, pos.y * self.scale - scroll_y));

            if self.node.is_focussed() {
                // Render selection/caret
                for (rect, _line_idx) in input_data.editor.selection_geometry().iter() {
                    scene.fill(
                        Fill::NonZero,
                        transform,
                        SELECTION_COLOR,
                        None,
                        &convert_rect(rect),
                    );
                }
                if let Some(cursor) = input_data.editor.cursor_geometry(1.5) {
                    let caret_color = match &self.style.groups.caret_color().caret {
                        AutoOr::Auto => values::current_color(&self.style),
                        AutoOr::Color(caret_color) => values::color(&self.style, caret_color),
                    };

                    scene.fill(
                        Fill::NonZero,
                        transform,
                        caret_color,
                        None,
                        &convert_rect(&cursor),
                    );
                };
            }

            // Render text
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            // acrender: an empty input shows its placeholder, coloured by `::placeholder` (colour and opacity)
            let placeholder = input_data
                .placeholder
                .as_ref()
                .filter(|_| input_data.editor.raw_text().is_empty())
                .and_then(|p| p.try_layout());
            if let Some(layout) = placeholder {
                let style = self.context.dom.placeholder_style(self.node.id);
                let color = values::current_color(style.as_deref().unwrap_or(&self.style));
                let opacity = style.as_ref().map_or(1.0, |s| s.groups.opacity().0);
                draw_text_context.color = Some(color.multiply_alpha(opacity));
                crate::text::stroke_text(
                    scene,
                    layout.lines(),
                    self.context.dom,
                    transform,
                    self.scale,
                    self.node.id,
                    None,
                    &mut draw_text_context,
                );
                return;
            }
            crate::text::stroke_text(
                scene,
                input_data.editor.try_layout().unwrap().lines(),
                self.context.dom,
                transform,
                self.scale,
                self.node.id,
                None,
                &mut draw_text_context,
            );
        }
    }

    pub(in crate::render) fn draw_marker(&self, scene: &mut impl PaintScene, pos: Point) {
        if let Some(ListItemLayout {
            marker,
            position: ListItemLayoutPosition::Outside(layout),
        }) = self.list_item
        {
            // Right align and pad the bullet when rendering outside
            let x_padding = match marker {
                Marker::Char(_) => 8.0,
                Marker::String(_) => 0.0,
            };
            // Outside markers are placed outside the list item's border box
            // (`pos` is the origin of its content box)
            let item_layout = self.node.final_layout();
            let x_offset = -(layout.full_width() / layout.scale()
                + x_padding
                + item_layout.padding.left
                + item_layout.border.left);

            // Align the marker with the baseline of the first line of text in the list item
            let y_offset = if let Some((text_layout, first_text_line)) = &self
                .element
                .inline_layout_data
                .as_ref()
                .and_then(|text_layout| Some((text_layout, text_layout.layout.lines().next()?)))
            {
                (first_text_line.metrics().baseline
                    - layout.lines().next().unwrap().metrics().baseline)
                    / layout.scale()
                    + text_layout.block_offset
            } else {
                0.0
            };

            let pos = Point {
                x: pos.x + x_offset as f64,
                y: pos.y + y_offset as f64,
            };

            let transform =
                self.transform * Affine::translate((pos.x * self.scale, pos.y * self.scale));

            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            crate::text::stroke_text(
                scene,
                layout.lines(),
                self.context.dom,
                transform,
                self.scale,
                self.node.id,
                None,
                &mut draw_text_context,
            );
        }
    }

    /// acrender: the hoisted children adopted from a containing block outside this stacking-context
    /// root (`HoistedPaintChild::escapes_overflow_of`): drawn by the caller outside this element's
    /// overflow clip, the negative ones under its content and the positive ones above it (and above
    /// its scrollbars). `scrolled_transform` is this element's transform with its scroll applied,
    /// which their positions are measured against.
    pub(in crate::render) fn draw_escaping_hoisted(
        &self,
        scene: &mut Scene,
        scrolled_transform: Affine,
        clip_rect: Rect,
        negative: bool,
    ) {
        let Some(hoisted) = &self.node.stacking_context else {
            return;
        };
        let tree = self.node.tree();
        let children: Vec<_> = if negative {
            hoisted.neg_z_hoisted_children().collect()
        } else {
            hoisted.pos_z_hoisted_children().collect()
        };
        for hoisted_child in children {
            if !hoisted_child.escapes_overflow_of(tree, self.node.id) {
                continue;
            }
            let position = hoisted_child.position(tree, self.node.id);
            let pos = kurbo::Vec2 {
                x: position.x as f64 * self.scale,
                y: position.y as f64 * self.scale,
            };
            self.render_node(scene, hoisted_child.node_id, scrolled_transform.pre_translate(pos), clip_rect);
        }
    }

    /// acrender: negative z-index descendants paint right after the stacking-context root's
    /// background and borders, below everything else the root draws itself (its replaced content,
    /// inline content and marker), not only below its children (CSS 2.1 Appendix E, step 3)
    pub(in crate::render) fn draw_negative_z_children(&self, scene: &mut Scene, parent_style_transform: Affine, clip_rect: Rect) {
        if let Some(hoisted) = &self.node.stacking_context {
            for hoisted_child in hoisted.neg_z_hoisted_children() {
                if hoisted_child.escapes_overflow_of(self.node.tree(), self.node.id) {
                    continue;
                }
                let position = hoisted_child.position(self.node.tree(), self.node.id);
                let pos = kurbo::Vec2 {
                    x: position.x as f64 * self.scale,
                    y: position.y as f64 * self.scale,
                };
                self.render_node(
                    scene,
                    hoisted_child.node_id,
                    parent_style_transform.pre_translate(pos),
                    clip_rect,
                );
            }
        }
    }

    pub(in crate::render) fn draw_children(&self, scene: &mut Scene, parent_style_transform: Affine, clip_rect: Rect) {
        // Regular children
        if let Some(children) = &*self.node.paint_children.borrow() {
            for child_id in children {
                // Fixed-position children of the root element are positioned against
                // the viewport and do not scroll with it, so cancel out the viewport
                // scroll (applied in `paint_scene`). A fixed box contained by a
                // transformed ancestor scrolls with it like any out-of-flow box.
                let child = &self.context.dom.as_ref().tree()[*child_id];
                let fixed = child.style().is_some_and(|s| s.position() == Position::Fixed);
                let child_transform = if fixed
                    && Some(self.node.id) == self.context.root_element_id
                {
                    let scroll = self.context.dom.as_ref().viewport_scroll();
                    parent_style_transform.pre_translate(kurbo::Vec2 {
                        x: scroll.x * self.scale,
                        y: scroll.y * self.scale,
                    })
                } else {
                    parent_style_transform
                };
                self.render_node(scene, *child_id, child_transform, clip_rect);
            }
        }

        // Positive z_index hoisted nodes
        if let Some(hoisted) = &self.node.stacking_context {
            for hoisted_child in hoisted.pos_z_hoisted_children() {
                if hoisted_child.escapes_overflow_of(self.node.tree(), self.node.id) {
                    continue;
                }
                let position = hoisted_child.position(self.node.tree(), self.node.id);
                let pos = kurbo::Vec2 {
                    x: position.x as f64 * self.scale,
                    y: position.y as f64 * self.scale,
                };
                self.render_node(
                    scene,
                    hoisted_child.node_id,
                    parent_style_transform.pre_translate(pos),
                    clip_rect,
                );
            }
        }
    }

    #[cfg(feature = "svg")]
    pub(in crate::render) fn draw_svg(&self, scene: &mut impl PaintScene) {
        use acdom::acss::values::ui::ObjectFit;

        let Some(svg) = self.svg else {
            return;
        };

        // acrender: an inline <svg> without a viewBox is not fitted to its box: its user units are CSS px from the
        // content
        // box origin (its overflow clips it, see default.css)
        if self.element.name.local == local_name!("svg") && svg.intrinsic_dimensions.view_box.is_none() {
            let origin = self.frame.content_box.origin();
            let inner = Affine::translate(Vec2 { x: origin.x, y: origin.y }) * Affine::scale(self.scale);
            match self.svg_simple {
                Some(simple) => draw_simple_svg(scene, simple, self.transform * inner),
                None => draw_svg_tree(scene, &svg.tree, self.transform, inner),
            }
            return;
        }

        let width = self.frame.content_box.width() as f32;
        let height = self.frame.content_box.height() as f32;
        let svg_size = svg.tree.size();

        let x = self.frame.content_box.origin().x;
        let y = self.frame.content_box.origin().y;

        // An SVG with an aspect ratio but no natural size is sized by the default sizing
        // algorithm, which for `none` and `scale-down` contains it within the content box.
        let object_fit = match *self.style.groups.object_fit() {
            ObjectFit::None | ObjectFit::ScaleDown { .. }
                if svg.intrinsic_width().is_none()
                    && svg.intrinsic_height().is_none()
                    && svg.viewbox_aspect_ratio().is_some() =>
            {
                ObjectFit::Contain
            }
            object_fit => object_fit,
        };
        // Apply object-fit algorithm
        let container_size = taffy::Size { width, height };
        let object_size = taffy::Size {
            width: svg_size.width(),
            height: svg_size.height(),
        };
        let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

        // Compute object-position
        let (x_offset, y_offset) = self.object_position(container_size, paint_size);
        let x = x + x_offset as f64;
        let y = y + y_offset as f64;

        let viewport = svg_viewport_affine(svg, paint_size.width, paint_size.height);
        // acrender: content box offset in the element's space (upstream translates in screen space,
        // ignoring an ancestor's scale / rotation)
        let inner = Affine::translate(Vec2 { x, y }) * viewport;

        self.with_replaced_content_clip(
            scene,
            container_size,
            paint_size,
            x_offset,
            y_offset,
            |scene| {
                // acrender: simple SVGs carry their own drawing commands (no usvg tree)
                match self.svg_simple {
                    Some(simple) => draw_simple_svg(scene, simple, self.transform * inner),
                    None => draw_svg_tree(scene, &svg.tree, self.transform, inner),
                }
            },
        );
    }

    /// The offset (device px) of replaced content of `paint_size` in a content box of
    /// `container_size` (device px) by `object-position`
    pub(in crate::render) fn object_position(
        &self,
        container_size: taffy::Size<f32>,
        paint_size: taffy::Size<f32>,
    ) -> (f32, f32) {
        let ComputedPositionPair { x, y } = self.style.groups.object_position();
        let scale = self.scale as f32;
        let along = |p, free: f32| values::resolve_position(&self.style, p, free / scale) * scale;
        (
            along(x, container_size.width - paint_size.width),
            along(y, container_size.height - paint_size.height),
        )
    }

    /// Clip replaced content to the content box when its object-fit/object-position
    /// rect overflows it.
    pub(in crate::render) fn with_replaced_content_clip<S: PaintScene>(
        &self,
        scene: &mut S,
        container_size: taffy::Size<f32>,
        paint_size: taffy::Size<f32>,
        x_offset: f32,
        y_offset: f32,
        paint: impl FnOnce(&mut S),
    ) {
        let overflows = x_offset < 0.0
            || y_offset < 0.0
            || x_offset + paint_size.width > container_size.width
            || y_offset + paint_size.height > container_size.height;
        layers::maybe_with_layer(
            scene,
            overflows.then(|| self.frame.content_box_path()).as_ref(),
            1.0,
            self.transform,
            None,
            None,
            paint,
        );
    }

    pub(in crate::render) fn draw_image(&self, scene: &mut impl PaintScene) {
        if let Some(image) = self.element.raster_image_data() {
            let width = self.frame.content_box.width() as u32;
            let height = self.frame.content_box.height() as u32;
            let x = self.frame.content_box.origin().x;
            let y = self.frame.content_box.origin().y;

            let object_fit = *self.style.groups.object_fit();
            let quality = to_image_quality(*self.style.groups.image_rendering());

            // Apply object-fit algorithm
            let container_size = taffy::Size {
                width: width as f32,
                height: height as f32,
            };
            let object_size = taffy::Size {
                width: image.width as f32,
                height: image.height as f32,
            };
            let paint_size = compute_object_fit(container_size, Some(object_size), object_fit);

            // Compute object-position
            let (x_offset, y_offset) = self.object_position(container_size, paint_size);
            let x = x + x_offset as f64;
            let y = y + y_offset as f64;

            let x_scale = paint_size.width as f64 / object_size.width as f64;
            let y_scale = paint_size.height as f64 / object_size.height as f64;
            let transform = self
                .transform
                .pre_translate(Vec2 { x, y })
                .pre_scale_non_uniform(x_scale, y_scale);

            self.with_replaced_content_clip(
                scene,
                container_size,
                paint_size,
                x_offset,
                y_offset,
                |scene| {
                    scene.draw_image(to_peniko_image(image, quality).as_ref(), transform);
                },
            );
        }
    }

    /// acrender: a 2D canvas: its picture (in bitmap pixels, `width` x `height` attributes) fitted into the
    /// content box like an image, in a layer of its own (clearRect / destination-* only touch the canvas);
    /// a <video>'s and an <iframe>'s picture the same way
    pub(in crate::render) fn draw_canvas_picture(&self, scene: &mut impl PaintScene) {
        let video = self.node.data.is_element_with_tag_name(&local_name!("video"));
        let iframe = self.node.data.is_element_with_tag_name(&local_name!("iframe"));
        if !video && !iframe && !self.node.data.is_element_with_tag_name(&local_name!("canvas")) {
            return;
        }
        let Some(picture) = self.context.dom.canvas_picture(self.node.id) else {
            return;
        };
        let attr = |name, default: f32| {
            self.node
                .attr(name)
                .and_then(|v| v.trim().parse::<u32>().ok())
                .map_or(default, |v| v as f32)
        };
        // acrender: a <video>'s picture is its current frame, in the frame's pixels
        let object_size = match self.context.dom.video_size(self.node.id) {
            Some((width, height)) if video => taffy::Size { width, height },
            _ if video => return,
            // acrender: an <iframe>'s picture is its document, in CSS pixels, as big as the content box
            _ if iframe => taffy::Size {
                width: self.frame.content_box.width() as f32,
                height: self.frame.content_box.height() as f32,
            },
            _ => taffy::Size {
                width: attr(local_name!("width"), 300.0),
                height: attr(local_name!("height"), 150.0),
            },
        };
        if object_size.width <= 0.0 || object_size.height <= 0.0 {
            return;
        }
        let container_size = taffy::Size {
            width: self.frame.content_box.width() as f32,
            height: self.frame.content_box.height() as f32,
        };
        let paint_size = compute_object_fit(
            container_size,
            Some(object_size),
            *self.style.groups.object_fit(),
        );
        let (x_offset, y_offset) = self.object_position(container_size, paint_size);
        let x = self.frame.content_box.origin().x + x_offset as f64;
        let y = self.frame.content_box.origin().y + y_offset as f64;
        let transform = self
            .transform
            .pre_translate(Vec2 { x, y })
            .pre_scale_non_uniform(
                paint_size.width as f64 / object_size.width as f64,
                paint_size.height as f64 / object_size.height as f64,
            );
        let bitmap = Rect::new(
            0.0,
            0.0,
            object_size.width.into(),
            object_size.height.into(),
        );
        scene.push_layer(
            Fill::NonZero,
            peniko::Mix::Normal,
            1.0,
            transform,
            &bitmap,
            None,
            None,
        );
        scene.append_scene((**picture).clone(), transform);
        scene.pop_layer();
    }

    pub(in crate::render) fn draw_sub_document(&self, scene: &mut Scene) {
        if let Some(sub_doc) = self.element.sub_doc_data().map(|doc| doc.inner()) {
            let scale = self.scale;
            let width = self.frame.content_box.width() as u32;
            let height = self.frame.content_box.height() as u32;

            // TODO: Support arbitrary transforms of subdocuments
            let translation = self.transform.translation();
            let initial_x = translation.x + self.frame.content_box.origin().x;
            let initial_y = translation.y + self.frame.content_box.origin().y;
            // let transform = self.transform.then_translate(Vec2 { x, y });

            let painter =
                DocumentPainter::new(&sub_doc, scale, width, height, initial_x, initial_y);
            painter.paint_scene(scene);
        }
    }
}
