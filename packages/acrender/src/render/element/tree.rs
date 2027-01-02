use crate::filters::Reach;
use crate::render::element::glass::Backdrop;
use crate::render::mask::Masked;
use crate::render::*;
use acde_scene::corner::LayerShape;
use acdom::acss::ComputedStyle;
use acdom::acss::properties::keywords::OutlineStyle;
use acdom::acss::values::background::VisualBox;
use acdom::acss::values::ui::{ViewTransitionName, WillChange};
use acdom::node::{FlowPhase, OverflowClip};
use kurbo::Shape as _;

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
    /// acrender: see `layers::SvgEffects` and `layers::SvgBackdrop`; `transform` places the border box
    /// of `node`, whose picture covers `ink` of the canvas. What it refers to is not among what a cached fragment depends on, so it is recorded
    /// every time
    #[cfg(feature = "svg")]
    pub(in crate::render) fn svg_effects(
        &self,
        node: &Node,
        transform: Affine,
        ink: Rect,
    ) -> (Option<layers::SvgEffects>, Option<layers::SvgBackdrop>) {
        if self.dom.refers_to_svg(node.id)
            && let Some(builder) = self.recording.borrow_mut().last_mut()
        {
            builder.volatile = true;
        }
        let Some(mut effects) = self.dom.svg_effects(node.id) else {
            return (None, None);
        };
        let zoom = node.style().map_or(1.0, |s| f64::from(s.effective_zoom()));
        let at = transform * Affine::scale(self.scale * zoom);
        let backdrop = effects.backdrop.take();
        let of_box =
            effects.filter.is_some() || !effects.clips.is_empty() || !effects.masks.is_empty();
        (
            of_box.then(|| (effects, at, ink, self.again.clone())),
            backdrop.map(|filter| (filter, at, self.again.clone())),
        )
    }

    #[cfg(not(feature = "svg"))]
    #[allow(clippy::unused_self, reason = "the same method with SVG")]
    pub(in crate::render) fn svg_effects(
        &self,
        _: &Node,
        _: Affine,
        _: Rect,
    ) -> (Option<layers::SvgEffects>, Option<layers::SvgBackdrop>) {
        (None, None)
    }

    pub(in crate::render) fn render_element(
        &self,
        scene: &mut Scene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
    ) {
        let phase = Phase::All;
        acdom::with_stack(|| {
            self.render_phase(scene, node_id, parent_style_transform, clip_rect, phase);
        });
    }

    /// acrender: what [`render_element`](Self::render_element) paints of the element in `phase`
    /// (see [`Phase`]). Painted whole, a box that paints no layer of its own paints its phases one
    /// after another (while recording its own fragment, as slices of it).
    pub(in crate::render) fn render_phase(
        &self,
        scene: &mut Scene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
        phase: Phase,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];
        let flow_parent = self.flow_parent.take();
        let split = phase == Phase::All && node.style().is_some_and(|s| paints_in_phases(node, s));

        // acrender: while recording a fragment, a boundary child becomes a reference (it gets its own
        // fragment) and every other element is noted as one this fragment depends on (once, in
        // its first phase)
        let recording = self.recording.borrow().last().map(|b| b.node);
        let pinned = self.pinned.contains(&node_id);
        // acrender: painting the page whole enters a boundary where a fragment being recorded
        // references it (see `with_used_clip`, which only asks inside a clip it opened)
        if recording.is_none()
            && (pinned || (self.open_clips.get() > 0 && PaintCache::is_boundary(node)))
        {
            self.entered.set(self.entered.get() + 1);
        }
        if recording.is_none() && (pinned || self.shown.contains(&node_id)) {
            return;
        }
        if let Some(root) = recording
            && root != node_id
            && (PaintCache::is_boundary(node) || pinned)
        {
            self.entered.set(self.entered.get() + 1);
            {
                let mut recording = self.recording.borrow_mut();
                let builder = recording.last_mut().expect("recording");
                let r = Ref {
                    at: scene.commands.len(),
                    node: node_id,
                    transform: parent_style_transform,
                    phase,
                    slice: builder.slice,
                    flow: flow_parent.and_then(|parent| {
                        let parent = self.dom.get_node(parent)?;
                        Some((parent.id, node.painted_whole_in(parent)))
                    }),
                    reach: self.reach.get(),
                    shows: crate::cache::Shows::Child,
                };
                builder.refs.push(r);
            }
            return;
        }
        // acrender: nothing to paint in this phase: no floats and no outlines in a box without in-flow
        // children but its own outline (and its scrollbars, painted with the outlines)
        if matches!(phase, Phase::Float | Phase::Outline)
            && node
                .paint_children
                .borrow()
                .as_ref()
                .is_none_or(|children| children.is_empty())
            && (phase == Phase::Float
                || !has_inline_outlines(node)
                    && !node.is_scroll_container()
                    && node
                        .style()
                        .is_none_or(|style| *style.groups.outline_style() == OutlineStyle::None))
        {
            return;
        }
        if recording.is_some() && !split && matches!(phase, Phase::All | Phase::Background) {
            let selection = self.selections.get(node_id);
            self.recording
                .borrow_mut()
                .last_mut()
                .expect("recording")
                .visit(self.dom, node, selection);
        }
        if split {
            for phase in Phase::EACH {
                if recording == Some(node_id)
                    && let Some(builder) = self.recording.borrow_mut().last_mut()
                {
                    builder.begin_slice(phase, scene.commands.len());
                }
                self.render_phase(scene, node_id, parent_style_transform, clip_rect, phase);
            }
            return;
        }
        let first = matches!(phase, Phase::All | Phase::Background);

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
        let shown = *style.groups.visibility() == Visibility::Visible
            && !node.is_hidden_empty_cell()
            && !node.is_in_collapsed_track();

        // acrender: the opacity, filter, clip-path and mask of a <foreignObject> are those of its
        // item of the <svg>'s tree (`crate::svg_tree`)
        let in_svg_tree = self.dom.is_in_svg_tree(node);
        // acrender: those of the root element are on the canvas as well (`canvas_effects`)
        let effects_apply = !in_svg_tree && !self.has_canvas_effects(node_id);
        let opacity = match effects_apply {
            false => 1.0,
            true => style.groups.opacity().0,
        };
        if opacity == 0.0 {
            return;
        }
        let blend = effects_apply.then(|| node.blend_mode()).flatten();

        let is_sub_doc = node
            .element_data()
            .and_then(|el| el.sub_doc_data())
            .is_some();
        let is_text_input = node
            .element_data()
            .and_then(|el| el.text_input_data())
            .is_some();
        // acrender: by its used overflow: the element whose overflow the viewport takes (the
        // root element, or the body) clips nothing itself, the window clips the viewport
        let all_of = |from| OverflowClip {
            from,
            margin: 0.0,
            cuts: taffy::Point { x: true, y: true },
        };
        let clip = match (is_text_input, is_sub_doc) {
            // (the text of one that is scrolled shows in the padding; see `clip_of_parts` for one line)
            (true, _) => Some(all_of(VisualBox::PaddingBox)),
            (false, true) => Some(all_of(VisualBox::ContentBox)),
            (false, false) => node.overflow_clip(),
        };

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
        // acrender: what is drawn there is text
        let content_position = node.text_origin();
        let content_box_size = kurbo::Size {
            width: (size.width as f64 - scaled_pb.left - scaled_pb.right) * self.scale,
            height: (size.height as f64 - scaled_pb.top - scaled_pb.bottom) * self.scale,
        };

        // Don't render things that are out of view
        // acrender: by what the box and what is in it may paint (acdom `layout::ink`): text past
        // its box, its shadows and its outline (upstream culled by the scrollable overflow, which
        // has none of them: a box left of the viewport lost the text and shadow that reach into it)
        let overflow = node.seen_ink();
        let place = parent_style_transform * Affine::translate(box_position);
        // acrender: a box in space is recorded in its own plane, which is put where it is seen as a
        // whole (`flatten`)
        if recording.is_none()
            && let Some(space) = node.space()
        {
            if space.root == node_id {
                self.paint_in_space(scene, node, place);
            }
            return;
        }
        let transform = place * node.transform().as_deref().copied().unwrap_or_default();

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
        if first && let Some(b) = self.recording.borrow_mut().last_mut() {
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
        if clip.is_some() && clip_area < 0.01 && overflow_area < 0.01 {
            return;
        }

        // Apply CSS transform property (where transforms are 2d)

        let Some(mut cx) = self.element_cx(node, *node.final_layout(), transform) else {
            return;
        };

        // (what is in the clip whole needs none)
        let clip = clip.filter(|clip| !cx.fits_in(clip));

        // If this element clips its overflow it establishes a scrollport: narrow the clip
        // rectangle passed to descendants to the visible (clipped) region so that content
        // scrolled out of view is culled rather than drawn and clipped away. The box used
        // here matches the clip applied to the content below.
        // acrender: cached and reference painting cull against the viewport only (a fragment is reused
        // wherever it lands, not just inside the scrollport it was recorded in)
        let scrollport = clip
            .filter(|_| self.scrollport_cull)
            .map(|clip| screen_transform.transform_rect_bbox(cx.bounds_of_clip(&clip)));
        let narrowed = |rect: Rect| scrollport.map_or(rect, |port| rect.intersect(port));
        let child_clip_rect = narrowed(clip_rect);

        // acrender: one phase of a box that paints no layer of its own (see `Phase`): its overflow
        // clip and scroll apply to what its descendants paint in the phase, and around its own
        // content (a box without children has nothing else to clip)
        if phase != Phase::All {
            if phase == Phase::Background {
                if shown {
                    cx.part_by_part(scene, |cx, scene| cx.draw_outset_box_shadow(scene));
                }
                cx.part_by_part(scene, |cx, scene| cx.draw_own_background(scene, shown));
            }
            let has_children = node
                .paint_children
                .borrow()
                .as_ref()
                .is_some_and(|children| !children.is_empty());
            let unscrolled_transform = cx.transform;
            if phase == Phase::Foreground
                || has_children
                || (phase == Phase::Background && acdom::draws_gap_rules(&cx.style) != [false; 2])
                || (phase == Phase::Outline && has_inline_outlines(node))
            {
                let clip = clip.map(|clip| cx.clip_of_parts(&clip));
                if clip.is_some() {
                    cx.draw_flow_children(scene, clip_rect, phase, Of::LeftOut);
                }
                let of = Of::flow(clip.is_some());
                let at = cx.transform;
                self.with_used_clip(scene, clip.as_ref(), at, |scene| {
                    cx.transform = cx.transform.pre_translate(Vec2 {
                        x: -node.scroll_offset().x * self.scale,
                        y: -node.scroll_offset().y * self.scale,
                    });
                    if phase == Phase::Background {
                        cx.draw_gap_rules(scene);
                    }
                    if phase == Phase::Foreground {
                        cx.draw_own_content(scene, shown, content_position, child_clip_rect);
                    }
                    cx.draw_flow(scene, child_clip_rect, phase, of);
                    if phase == Phase::Outline {
                        cx.draw_inline_outlines(scene, content_position);
                    }
                });
            }
            // acrender: its overlay scrollbars, above all it contains (unless its stacking context
            // draws them after the layers it contains, `Node::hoisted_scrollbars`)
            #[cfg(feature = "scrollbars")]
            if phase == Phase::Outline && !node.hoisted_scrollbars.get() {
                cx.draw_scrollbars(scene, unscrolled_transform);
            }
            // acrender: its own outline after its descendants' (Chrome draws a box's outline over
            // those of the boxes in it), at its unscrolled transform
            if phase == Phase::Outline && shown {
                cx.transform = unscrolled_transform;
                cx.round_each_part(scene, |cx, scene| cx.draw_outline(scene));
            }
            return;
        }

        // Compute clip-path (if any) and wrap all rendering in a clip layer
        // acrender: the root element's cuts the canvas (`canvas_clip`)
        let clip_path = (!in_svg_tree && !self.has_canvas_effects(node_id))
            .then(|| cx.clip_path_shape())
            .flatten();
        let clip_path_for_layer =
            clip_path.map(|(rule, path)| (rule, cx.placed_by_each_part(path)));
        // acrender: a shape that encloses nothing leaves nothing to see
        if matches!(&clip_path_for_layer, Some((_, path)) if path.is_empty()) {
            return;
        }

        // CSS 2 `clip` property (absolutely positioned elements only). Applies to the whole of
        // the element's rendering (including outlines and shadows), so it is the outermost layer.
        let css_clip_rect = cx.css_clip_rect();
        if css_clip_rect.is_some_and(|rect| rect.is_zero_area()) {
            return;
        }

        let filter = match effects_apply {
            false => None,
            true => convert_filters(style, style.groups.filter(), self.scale).map(Arc::new),
        };
        let (svg_effects, svg_backdrop) = match in_svg_tree {
            true => (None, None),
            false => {
                let ink = cx.transform.transform_rect_bbox(node.layer_ink());
                self.svg_effects(node, cx.transform, ink)
            }
        };
        let layers::Ordered {
            clips: svg_clips,
            masks: svg_masks,
            filter: svg_filter,
        } = layers::ordered(svg_effects);
        // acrender: there is nothing behind the root element for its backdrop filter, and in a view
        // transition the element's group has it
        let is_root = (self.dom.try_root_element()).is_some_and(|root| root.id == node_id);
        let backdrop = match is_root || self.shown.contains(&node_id) {
            true => None,
            false => convert_filters(style, style.groups.backdrop_filter(), self.scale)
                .map(|filter| Backdrop::Effects(Arc::new(filter)))
                .or(svg_backdrop.map(Backdrop::Svg)),
        };
        let backdrop = backdrop.map(|filter| {
            let mut shape = cx.layer_shape();
            if matches!(filter, Backdrop::Svg(_)) {
                (shape.glass, shape.group) = (None, None);
            }
            (filter, shape)
        });
        // acrender: the box's shadows and outline are in its effect layer, faded and filtered with
        // what it holds and clipped by its clip-path and mask, as in Chrome; the layer covers the
        // box's ink overflow. System glass is drawn by the compositor, over the shadow of the box
        // and under its layer.
        let is_glass = (backdrop.as_ref()).is_some_and(|(_, shape)| shape.glass.is_some());
        // acrender: what is in the box sees no further through its own backdrop filters than the box
        let is_named = node.is_shown_in_transition()
            || *style.groups.view_transition_name() != ViewTransitionName::None;
        let is_named = is_named && node.parent != Some(self.dom.root_node().id);
        let backdrop_root = backdrop.is_some() || is_named || will_filter_its_backdrop(style);
        // Adjust effect layer clip by filter expansion area
        //
        // Returns a rectangle centered at the origin representing how much the filter
        // expands the processing region in each direction. The rect coordinates are:
        // - x0: negative left expansion
        // - y0: negative top expansion
        // - x1: positive right expansion
        // - y1: positive bottom expansion
        let filter_expansion_area = filter.as_ref().map(|f| f.expansion()).unwrap_or(Rect::ZERO);
        // acrender: what is in the box shows through its filters where it is not itself
        let reach = Reach::of(filter_expansion_area, cx.transform).and(
            svg_filter
                .as_ref()
                .map_or(Reach::default(), layers::reach_of),
        );
        let clip_rect = reach.seen_in(clip_rect, self.screen_transform(Affine::IDENTITY));
        let child_clip_rect = narrowed(clip_rect);
        let reach_around = self.reach.replace(self.reach.get().and(reach));
        let expanded = |mut area: Rect| {
            area.x0 += filter_expansion_area.x0;
            area.y0 += filter_expansion_area.y0;
            area.x1 += filter_expansion_area.x1;
            area.y1 += filter_expansion_area.y1;
            area
        };
        let with_filter = |area: Rect, at: Affine| match &svg_filter {
            Some(filter) => layers::area_with(filter, at, area),
            None => area,
        };
        // acrender: what the box is clipped and masked by comes before how it blends (Compositing 1
        // §3.2): around those in a layer of its own, or else with the opacity and the filters
        // (that of what is in an `<svg>` is in its tree)
        let is_masked = !in_svg_tree && cx.has_css_mask();
        let around = css_clip_rect.is_some()
            || clip_path_for_layer.is_some()
            || svg_clips.is_some()
            || is_masked;
        let masked = is_masked.then(|| {
            let past_box = cx.masks_past_box(svg_masks.as_ref());
            if past_box && let Some(builder) = self.recording.borrow_mut().last_mut() {
                builder.inks.push(crate::cache::InkDep::of_box(node));
            }
            Masked {
                area: match past_box {
                    true => with_filter(expanded(node.layer_ink()), cx.transform).to_path(0.1),
                    false => cx.border_of_parts(),
                },
                elements: svg_masks.as_ref(),
                pieces: None,
            }
        });
        let (blend_around, blend) = match around {
            true => (blend, None),
            false => (None, blend),
        };
        // acrender: the layers from here on are the box's own, behind which its backdrop is
        let own_layers = match svg_filter.as_ref().is_some_and(layers::are_recorded) {
            true => 0,
            false => scene.commands.len(),
        };
        if let Some(blend) = blend_around {
            if let Some(builder) = self.recording.borrow_mut().last_mut() {
                builder.inks.push(crate::cache::InkDep::of_box(node));
            }
            let ink = layers::past_edges(node.layer_ink());
            let area = with_filter(expanded(ink), cx.transform);
            scene.push_layer(Fill::NonZero, blend, 1.0, cx.transform, &area, None, None);
        }
        if let Some(rect) = &css_clip_rect {
            layers::push_layer(scene, rect, 1.0, cx.transform, None, None);
        }
        if shown && is_glass {
            cx.part_by_part(scene, |cx, scene| cx.draw_outset_box_shadow(scene));
        }

        layers::maybe_with_svg_effects(scene, svg_clips.as_ref(), |scene| {
            // clip-path clip ayer
            layers::maybe_clipped(scene, clip_path_for_layer.as_ref(), cx.transform, |scene| {
                // If the element has a CSS `mask`, its content goes into an isolation layer,
                // to which the mask is applied after it
                cx.with_css_mask(scene, masked.as_ref(), |cx, scene| {
                    // `cx.transform` is mutated to apply scroll offsets while drawing content.
                    // Save it so that what comes after can be drawn untransformed by scroll offsets.
                    let unscrolled_transform = cx.transform;

                    // acrender: the box's ink overflow, and what it has behind it
                    let ink = match backdrop.is_some() {
                        true => node.layer_ink().union(cx.bounds()),
                        false => node.layer_ink(),
                    };
                    let ink = layers::past_edges(ink);
                    let effect_layer_clip = with_filter(expanded(ink), cx.transform);

                    // Opacity/Filter layer if box has opacity or a filter.
                    let has_effect = opacity < 1.0 || filter.is_some() || blend.is_some();
                    // acrender: or if something in it blends with no more than what is in it (the root
                    // element's with the canvas, see `isolates_canvas`)
                    let isolates = !has_effect && !is_root && node.has_blended_layers();
                    let (has_effect, layer_opacity) = match isolates {
                        true => (true, ALMOST_OPAQUE),
                        false => (has_effect, opacity),
                    };
                    // acrender: a fragment being recorded depends on the ink it bounds the layer by
                    if (has_effect || backdrop_root)
                        && let Some(builder) = self.recording.borrow_mut().last_mut()
                    {
                        builder.inks.push(crate::cache::InkDep::of_box(node));
                    }
                    let draw_backdrop = |cx: &ElementCx<'_, '_>, scene: &mut Scene| {
                        if let Some((filter, shape)) = &backdrop {
                            let own = layers::open_after(&scene.commands[own_layers..]);
                            cx.draw_backdrop(scene, filter, LayerShape { own, ..*shape });
                        }
                    };
                    if is_glass {
                        draw_backdrop(cx, scene);
                    }
                    layers::maybe_with_blended_layer(
                        scene,
                        has_effect.then_some(&effect_layer_clip),
                        (blend.unwrap_or_default(), layer_opacity),
                        cx.transform,
                        filter,
                        // the filter comes first, whose picture is faded, clipped and masked
                        |scene| {
                            layers::maybe_with_svg_effects(scene, svg_filter.as_ref(), |scene| {
                                if !is_glass {
                                    draw_backdrop(cx, scene);
                                }
                                if backdrop_root {
                                    layers::push_backdrop_root(
                                        scene,
                                        Fill::NonZero,
                                        cx.transform,
                                        &ink,
                                    );
                                }
                                if shown && !is_glass {
                                    cx.part_by_part(scene, |cx, scene| {
                                        cx.draw_outset_box_shadow(scene)
                                    });
                                }
                                cx.part_by_part(scene, |cx, scene| {
                                    cx.draw_own_background(scene, shown)
                                });

                                let clip = clip.map(|clip| cx.clip_of_parts(&clip));
                                // acrender: layers adopted from a containing block outside this element
                                // paint outside its overflow clip, in their place in the paint order; a
                                // stacking context paints its scrollbars among its layers
                                let own = OwnPaint {
                                    clip: clip.as_ref(),
                                    transform: cx.transform,
                                    cull: clip_rect,
                                };

                                // acrender: a table's captions and a fieldset's legend are not among what it clips
                                if clip.is_some() && node.may_leave_out_of_clip() {
                                    for phase in Phase::EACH {
                                        cx.draw_flow_children(scene, clip_rect, phase, Of::LeftOut);
                                    }
                                }
                                let of = Of::flow(clip.is_some());
                                // acrender: the outline of a stacking context is under what is
                                // positioned in it and has no negative `z-index`, as in Blink
                                // (`PaintLayerPainter::Paint`), and outside what its clip cuts
                                let has_outline =
                                    shown && *cx.style.groups.outline_style() != OutlineStyle::None;
                                let layers_over = has_outline
                                    && (node.stacking_context.as_ref())
                                        .is_some_and(|sc| !sc.layers(false).is_empty());

                                // Clip layer if box requires clipping. Opacity set to 1.0
                                layers::maybe_with_layer(
                                    scene,
                                    clip.as_ref(),
                                    1.0, // opacity
                                    cx.transform,
                                    None,
                                    None,
                                    |scene| {
                                        // Now that background has been drawn, scroll cx in order to draw our
                                        // contents scrolled.
                                        // acrender: scroll in the element's space (an ancestor's scale applies);
                                        // `content_position` stays unscrolled, as the content drawn at it is
                                        // placed by `cx.transform` (its lines moved by twice the scroll)
                                        cx.transform = cx.transform.pre_translate(Vec2 {
                                            x: -node.scroll_offset().x * self.scale,
                                            y: -node.scroll_offset().y * self.scale,
                                        });
                                        cx.draw_gap_rules(scene);
                                        cx.draw_negative_z_children(
                                            scene,
                                            cx.transform,
                                            child_clip_rect,
                                            own,
                                        );
                                        cx.draw_flow(scene, child_clip_rect, Phase::Background, of);
                                        cx.draw_flow(scene, child_clip_rect, Phase::Float, of);
                                        cx.draw_own_content(
                                            scene,
                                            shown,
                                            content_position,
                                            child_clip_rect,
                                        );
                                        cx.draw_flow(scene, child_clip_rect, Phase::Foreground, of);
                                        cx.draw_flow(scene, child_clip_rect, Phase::Outline, of);
                                        cx.draw_inline_outlines(scene, content_position);
                                        if !layers_over {
                                            cx.draw_children(
                                                scene,
                                                cx.transform,
                                                child_clip_rect,
                                                own,
                                            );
                                        }
                                    },
                                );
                                if layers_over {
                                    let scrolled = cx.transform;
                                    cx.transform = unscrolled_transform;
                                    cx.round_each_part(scene, |cx, scene| cx.draw_outline(scene));
                                    layers::maybe_with_layer(
                                        scene,
                                        clip.as_ref(),
                                        1.0,
                                        unscrolled_transform,
                                        None,
                                        None,
                                        |scene| {
                                            cx.transform = scrolled;
                                            cx.draw_children(scene, scrolled, child_clip_rect, own);
                                        },
                                    );
                                }

                                // Overlay scrollbars, drawn unscrolled above the
                                // clipped content.
                                // acrender: unless a stacking context draws them after the layers this
                                // element contains: this element's own (`draw_layers`) or its nearest
                                // (`Node::hoisted_scrollbars`)
                                #[cfg(feature = "scrollbars")]
                                if node.stacking_context.is_none() && !node.hoisted_scrollbars.get()
                                {
                                    cx.draw_scrollbars(scene, unscrolled_transform);
                                }
                                // acrender: last, over the content and scrollbars, unscrolled
                                if has_outline && !layers_over {
                                    cx.transform = unscrolled_transform;
                                    cx.round_each_part(scene, |cx, scene| cx.draw_outline(scene));
                                }
                                if backdrop_root {
                                    scene.pop_layer();
                                }
                            })
                        },
                    );
                });
            });
        });

        if css_clip_rect.is_some() {
            scene.pop_layer();
        }
        if blend_around.is_some() {
            scene.pop_layer();
        }
        self.reach.set(reach_around);
    }

    /// acrender: paints `paint` inside the clip `shape` (at `transform`), leaving the clip out when
    /// `paint` paints nothing: a box that clips its overflow clips each phase of its descendants,
    /// and in most phases they paint nothing. A boundary entered inside counts as painting (a
    /// fragment being recorded references it there), so recording a fragment and painting the
    /// page whole leave the same clips.
    pub(in crate::render) fn with_used_clip(
        &self,
        scene: &mut Scene,
        shape: Option<&kurbo::BezPath>,
        transform: Affine,
        paint: impl FnOnce(&mut Scene),
    ) {
        let Some(shape) = shape else {
            paint(scene);
            return;
        };
        let (mark, entered) = (scene.commands.len(), self.entered.get());
        layers::push_layer(scene, shape, 1.0, transform, None, None);
        self.open_clips.set(self.open_clips.get() + 1);
        paint(scene);
        self.open_clips.set(self.open_clips.get() - 1);
        if scene.commands.len() == mark + 1 && self.entered.get() == entered {
            scene.commands.truncate(mark);
        } else {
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

    /// acrender: what shows of a float that a box around it cuts off (see acdom `layout::clamp`), from
    /// its border box. A fragment being recorded depends on it
    fn cut_of(&self, node: &Node) -> Option<kurbo::BezPath> {
        let cut = node.cut_to()?.scale_from_origin(self.scale);
        let recording = self.recording.borrow().last().map(|builder| builder.node);
        if recording.is_some_and(|root| root != node.id)
            && let Some(builder) = self.recording.borrow_mut().last_mut()
        {
            builder.visit(self.dom, node, None);
        }
        Some(cut.to_path(0.1))
    }

    pub(in crate::render) fn render_node(
        &self,
        scene: &mut Scene,
        node_id: NodeId,
        parent_style_transform: Affine,
        clip_rect: Rect,
        phase: Phase,
    ) {
        let node = &self.dom.as_ref().tree()[node_id];

        match &node.data {
            NodeData::Element(_) | NodeData::AnonymousBlock(_) => {
                let cut = self.cut_of(node);
                let layout = node.final_layout();
                let at = Vec2::new(layout.location.x.into(), layout.location.y.into());
                let at = parent_style_transform.pre_translate(at * self.scale);
                self.with_used_clip(scene, cut.as_ref(), at, |scene| {
                    acdom::with_stack(|| {
                        self.render_phase(scene, node_id, parent_style_transform, clip_rect, phase);
                    });
                });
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

    /// acrender: one line's piece of an inline element (see blitz-dom `InlineEdge` and text.rs):
    /// its outset box shadows, background, inset box shadows and border, or its outline, drawn
    /// like a block's with `frame` as the box (sides and corners cut where the element wraps
    /// already left out of it); a piece cut where the element wraps draws its shadows with the
    /// box grown past the cut, inside a clip there (`grown`)
    pub(crate) fn draw_inline_fragment(
        &'dom self,
        scene: &mut impl PaintScene,
        node: &'dom Node,
        piece: crate::text::InlinePiece,
        text_clip: crate::text::TextClip<'dom>,
        (what, style): (crate::text::InlinePaint, Option<&Arc<ComputedStyle>>),
    ) {
        let Some(mut cx) = self.element_cx(node, Layout::new(), piece.transform) else {
            return;
        };
        if let Some(style) = style {
            cx.style = style.clone();
        }
        let whole = piece.grown;
        cx.frame = piece.frame;
        cx.strip = piece.strip;
        cx.text_clip = Some(text_clip);
        // the shadows of the whole box, cut where the piece is
        fn shadows(
            cx: &mut ElementCx<'_, '_>,
            scene: &mut impl PaintScene,
            whole: Option<&(CssBox, Rect)>,
            inset: bool,
        ) {
            if !cx
                .style
                .groups
                .box_shadow()
                .0
                .iter()
                .any(|s| s.inset == inset)
            {
                return;
            }
            let piece = whole.map(|(grown, clip)| {
                layers::push_layer(scene, clip, 1.0, cx.transform, None, None);
                std::mem::replace(&mut cx.frame, grown.clone())
            });
            match inset {
                true => cx.draw_inset_box_shadow(scene),
                false => cx.draw_outset_box_shadow(scene),
            }
            if let Some(piece) = piece {
                scene.pop_layer();
                cx.frame = piece;
            }
        }
        match what {
            crate::text::InlinePaint::Backgrounds => {
                shadows(&mut cx, scene, whole.as_ref(), false);
                cx.draw_background(scene);
                shadows(&mut cx, scene, whole.as_ref(), true);
                cx.draw_border(scene);
            }
            // (they are painted apart: `draw_inline_outline`, `draw_span_masks`)
            crate::text::InlinePaint::Outlines | crate::text::InlinePaint::Masks => {}
        }
    }

    /// acrender: the outline of the inline element `node` round its
    /// pieces of the lines (border boxes, device px, placed by `transform`): its corner radii are
    /// of its first piece, as Blink's are of its first outline rect
    pub(crate) fn draw_inline_outline(
        &'dom self,
        scene: &mut impl PaintScene,
        node: &'dom Node,
        transform: Affine,
        pieces: &[Rect],
    ) {
        let Some(cx) = self.element_cx(node, Layout::new(), transform) else {
            return;
        };
        let Some(first) = pieces.first() else {
            return;
        };
        let g = &cx.style.groups;
        let zoom = cx.style.effective_zoom();
        let (w, h) = (first.width() / cx.scale, first.height() / cx.scale);
        let radius = |r: &acdom::acss::values::decoration::ComputedCorner| {
            kurbo::Vec2::new(
                values::resolve(&r.horizontal, w as f32, zoom) as f64 * cx.scale,
                values::resolve(&r.vertical, h as f32, zoom) as f64 * cx.scale,
            )
        };
        let radii = crate::kurbo_css::NonUniformRoundedRectRadii {
            top_left: radius(g.border_top_left_radius()),
            top_right: radius(g.border_top_right_radius()),
            bottom_right: radius(g.border_bottom_right_radius()),
            bottom_left: radius(g.border_bottom_left_radius()),
        };
        cx.draw_outline_of_pieces(scene, pieces, &radii);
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
        let (mut frame, legend_gap) = match self.dom.legend_place(node.id) {
            Some((legend, at)) => {
                let legend = self.dom.get_node(legend).map(|legend| (legend, at));
                fieldset_frame(&style, &layout, legend, scale)
            }
            None => {
                let captions = self.dom.table_captions(node.id);
                (table_frame(&style, &layout, captions, scale), None)
            }
        };

        // acrender: `border-radius` does not apply to the rows of a table and their groups
        if node.is_row_or_group() {
            frame.border_radii = Default::default();
        }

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
            svg: match element.shown_image() {
                Some((acdom::node::ImageData::Svg(svg), _)) => Some(svg),
                _ => None,
            },
            text_input: element.text_input_data(),
            list_item: element.list_item_data.as_deref(),
            canvas: None,
            text_clip: None,
            positioning_area: None,
            strip: None,
        })
    }
}

/// acrender: whether an inline element in `node`'s lines draws an outline (in the outline phase)
fn has_inline_outlines(node: &Node) -> bool {
    node.element_data()
        .and_then(|e| e.inline_layout_data.as_deref())
        .is_some_and(|text| text.outlines && !node.hides_contents())
}

/// acrender: whether `node` paints in its stacking context's phases (see [`Phase`]) rather than
/// whole: it paints no layer of its own (it is not a stacking-context root and has no `clip`,
/// which only a positioned box takes)
fn paints_in_phases(node: &Node, style: &ComputedStyle) -> bool {
    use acdom::acss::properties::keywords::Position;
    use acdom::acss::values::effects::ClipOf;
    node.stacking_context.is_none()
        && !(matches!(style.position(), Position::Absolute | Position::Fixed)
            && matches!(style.groups.clip(), ClipOf::Rect(_)))
}

/// acrender: which of the in-flow children of a box are painted: a table that clips its overflow
/// paints its captions outside the clip, and a fieldset its legend
#[derive(Clone, Copy, PartialEq)]
enum Of {
    All,
    LeftOut,
    Clipped,
}

impl Of {
    /// Inside the overflow clip of a box, or without one
    fn flow(clips: bool) -> Self {
        match clips {
            true => Of::Clipped,
            false => Of::All,
        }
    }
}

impl ElementCx<'_, '_> {
    /// acrender: the shadows, background and border of a box that is nothing else
    #[cfg(feature = "scrollbars")]
    pub(in crate::render) fn draw_own_box(&self, scene: &mut Scene) {
        let shown = *self.style.groups.visibility() == Visibility::Visible;
        if shown {
            self.draw_outset_box_shadow(scene);
        }
        self.draw_own_background(scene, shown);
    }

    /// acrender: the box's own background and borders (and those of a table's rows and columns
    /// behind its cells): CSS 2.1 Appendix E steps 1 and 4
    fn draw_own_background(&self, scene: &mut Scene, shown: bool) {
        // a row or a row group of a table that is a layer
        if self.node.is_row_or_group() {
            if shown {
                self.draw_own_cells(scene);
                self.draw_inset_box_shadow(scene);
            }
            return self.draw_table_parts(scene);
        }
        // no line holds a piece of it that they could be seen on
        if self.node.is_split_and_empty() {
            return;
        }
        // acrender: the canvas already has this element's background
        // acrender: the theme draws a native checkbox, radio or range box, and a
        // native button's, field's or drop-down box's face and frame, not their
        // background and border
        let widget = self.theme_draws_box();
        let native_box = self.native_box();
        let themed = widget || native_box.is_some();
        if shown && Some(self.node.id) != self.canvas_background && !themed {
            self.draw_background(scene);
        }
        if let Some(native_box) = native_box.filter(|_| shown) {
            self.draw_native_box(scene, native_box);
        }
        // acrender: as Chrome's theme painter, in the background phase (so under an
        // inset shadow)
        if shown && widget {
            self.draw_input(scene);
        }
        if shown {
            self.draw_inset_box_shadow(scene);
        }
        if self.node.flags.is_table_root() {
            self.draw_table_parts(scene);
        }
        if shown {
            self.draw_table_borders(scene);
        }
        if shown && !themed {
            self.draw_border(scene);
        }
    }

    /// acrender: what the box paints of its own over its descendants' backgrounds and floats: its
    /// replaced content, form control content, inline content and list marker (step 7), at its
    /// scrolled transform
    fn draw_own_content(
        &self,
        scene: &mut Scene,
        shown: bool,
        content_position: Point,
        #[cfg_attr(not(feature = "svg"), allow(unused_variables))] clip_rect: Rect,
    ) {
        // acrender: `content-visibility: hidden` leaves the box itself
        if self.node.hides_contents() {
            return;
        }
        // acrender: what is in the tree of an <svg> has a `visibility` of its own
        #[cfg(feature = "svg")]
        self.draw_svg_items(scene, clip_rect);
        if shown {
            self.draw_image(scene);
            self.draw_drawn_image(scene);
            self.draw_missing_image(scene);
            self.draw_canvas_picture(scene);
            self.draw_transition_picture(scene);
            #[cfg(feature = "svg")]
            self.draw_svg(scene);
            self.draw_sub_document(scene);
            if !self.theme_draws_box() {
                self.draw_input(scene);
            }
            self.draw_gauge(scene);
            self.draw_select(scene);
            self.draw_text_field(scene, content_position);
        }
        // the marker comes before the lines in the tree
        if shown {
            self.draw_marker(scene, content_position);
        }
        self.draw_inline_layout(scene, content_position);
        if shown {
            self.draw_math(scene);
        }
    }

    /// acrender: the in-flow children in `phase` of the walk over this box's stacking context, in
    /// paint order (blocks, then floats), at this box's scrolled transform: each that paints in
    /// phases paints that phase, each painted whole (`Node::painted_whole_in`) in its own phase only
    fn draw_flow(&self, scene: &mut Scene, clip_rect: Rect, phase: Phase, of: Of) {
        self.draw_flow_children(scene, clip_rect, phase, of);
        // the outlines of the rows of a table, over those of its cells
        if phase == Phase::Outline {
            self.draw_part_outlines(scene);
        }
    }

    fn draw_flow_children(&self, scene: &mut Scene, clip_rect: Rect, phase: Phase, of: Of) {
        if of == Of::LeftOut && !self.node.may_leave_out_of_clip() {
            return;
        }
        // acrender: the boxes in the tree of an <svg> are painted with its shapes
        #[cfg(feature = "svg")]
        if self.svg.is_some_and(|svg| svg.as_inline().is_some()) {
            return;
        }
        let Some(children) = &*self.node.paint_children.borrow() else {
            return;
        };
        let tree = self.node.tree();
        for child_id in children {
            let Some(child) = tree.get(*child_id) else {
                continue;
            };
            if of != Of::All && child.is_unclipped_by(self.node) != (of == Of::LeftOut) {
                continue;
            }
            let whole = match self.context.pinned.contains(child_id) {
                true => Some(Phase::Foreground),
                false => child.painted_whole_in(self.node).map(|phase| match phase {
                    FlowPhase::Backgrounds => Phase::Background,
                    FlowPhase::Floats => Phase::Float,
                    FlowPhase::InlineContent => Phase::Foreground,
                }),
            };
            let paint = match whole {
                Some(own) if own == phase => Phase::All,
                Some(_) => continue,
                None => phase,
            };
            self.context.flow_parent.set(Some(self.node.id));
            self.render_node(scene, *child_id, self.transform, clip_rect, paint);
            self.context.flow_parent.set(None);
        }
    }
}

/// Whether `will-change` names a property that keeps the backdrop filters in the box to what is in
/// it (Filter Effects 2, "Backdrop Root")
fn will_filter_its_backdrop(style: &ComputedStyle) -> bool {
    let WillChange::Features(features) = style.groups.will_change() else {
        return false;
    };
    const ROOTS: [&str; 7] = [
        "filter",
        "opacity",
        "mask",
        "mask-image",
        "clip-path",
        "backdrop-filter",
        "mix-blend-mode",
    ];
    features
        .iter()
        .any(|name| ROOTS.iter().any(|root| name.eq_ignore_ascii_case(root)))
}
