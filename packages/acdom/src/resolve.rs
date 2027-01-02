//! Resolve style and layout

use crate::traits::node_id::NodeId;

use crate::layout::damage::RestyleDamage;
use debug_timer::debug_timer;
use kurbo::Rect;

use taffy::AvailableSpace;

use crate::{
    BaseDocument,
    layout::{
        LayoutPassState,
        construct::{
            ConstructionTask, ConstructionTaskData, ConstructionTaskResult,
            ConstructionTaskResultData, LayoutChildren, collect_layout_children,
        },
        damage::{ALL_DAMAGE, CONSTRUCT_BOX, CONSTRUCT_DESCENDENT, CONSTRUCT_FC, ONLY_RELAYOUT},
        inline::build_inline_layout_into,
    },
    node::NodeData,
};

impl BaseDocument {
    /// Restyle the tree and then relayout it
    pub fn resolve(&mut self, current_time_for_animations: f64) {
        self.resolve_unsettled(current_time_for_animations);
        self.settle_skipped_contents(current_time_for_animations); // acrender
    }

    /// acrender: the same, but the elements with `content-visibility: auto` that skip their contents
    /// stay the same ones, and new ones skip theirs: what a script that asks for a layout sees
    pub fn resolve_unsettled(&mut self, current_time_for_animations: f64) {
        if self.try_root_element().is_none() {
            #[cfg(feature = "tracing")]
            tracing::warn!("No DOM - not resolving");
            return;
        }

        // Process messages that have been sent to our message channel (e.g. loaded resource)
        self.handle_messages();
        self.settle_used_contents(); // acrender

        // While render-blocking resources (e.g. stylesheets linked from the `<head>`) are
        // still loading, don't resolve styles or layout (matching how browsers block
        // rendering). Resolving styles before the document's stylesheets have loaded would
        // give elements computed styles based on an incomplete cascade, and a later restyle
        // (once the stylesheet loads) would treat those as genuine "before-change styles",
        // spuriously starting CSS transitions from unstyled values. See issue #689.
        //
        // `handle_messages` above must still run so that loaded resources are ingested and
        // this state can clear.
        if self.has_pending_critical_resources() {
            return;
        }

        self.animation_clock = current_time_for_animations;
        self.resolve_scroll_animation();
        self.snap_rested_scrollers(); // acrender

        // Stamp scrollbars shown since the last resolve, and drop the entries
        // whose fade-out has finished (also sheds entries for removed nodes).
        {
            use crate::node::scrollbar::{FADE_DELAY, FADE_DURATION};
            let now = self.animation_clock;
            self.scrollbar_activity.retain(|_, last| {
                now - *last.get_or_insert(now) < (FADE_DELAY + FADE_DURATION).as_secs_f64()
            });
        }

        self.begin_styled_bars(); // acrender

        let root_node_id = self.root_element().id;
        debug_timer!(timer, feature = "log-phase-times");

        // Apply any device changes (viewport resize, zoom, color-scheme, etc)
        // accumulated since the last resolve as a single device rebuild.
        self.flush_pending_device_changes();
        self.flush_image_updates(); // acrender
        self.update_font_faces(); // acrender

        // acrender: what each scrolled box shows now, to keep it where it is
        self.pick_scroll_anchors();

        // acrender: whether layout ran, and the damage that reached the root
        let mut laid_out = false;
        let mut root_damage = RestyleDamage::empty();

        // acrender: what the slots of the shadow trees show (shadow.rs)
        self.update_slots();

        // acrender: what SVG animations animate has the values of this frame
        #[cfg(feature = "svg")]
        self.sample_svg_animations(current_time_for_animations);

        // acrender: audit acss's element table (with ACSS_AUDIT), then its housekeeping
        self.acss_before_restyle();
        timer.record_time("acss");

        // acrender: scroll-driven animations take this frame's scroll positions (scrolling asks for
        // a redraw) over the last layout, as scroll-animations-1 samples them
        self.acss_placed_timelines_changed();
        let states_were_behind = self.scroll_states.behind;
        self.take_scroll_states();

        // acrender: style and layout run again once when the new layout moved a timeline (a new
        // scroll-driven animation, a scroller or subject that changed size), so its animation is
        // not a frame late. A timeline the second layout moves again (an animation that changes
        // its own scroller or subject) waits for the next frame something else asks for: asking for
        // one here would loop for as long as the animation feeds back into its timeline
        for round in 0..2 {
            // acrender: acss restyles; its change list gives the boxes their styles and damage
            self.acss_restyle(current_time_for_animations);
            self.acss_take_damage();
            // acrender: a select that has base appearance now is made of other elements, which
            // need styles, and may have others in it; so are sliders and gauges with styled parts
            while self.attach_select_trees() | self.update_control_parts() {
                self.acss_restyle(current_time_for_animations);
                self.acss_take_damage();
            }
            self.update_styled_bars(); // acrender
            self.update_content_images(); // acrender
            self.update_font_rules(); // acrender
            self.resolve_generated();
            self.resolve_scroll_parts(); // acrender
            self.resolve_first_letters(); // acrender
            timer.record_time("style");

            // Non-incremental mode is "every node is damaged every frame": mark the
            // whole tree and let the same damage pipeline reconstruct and relayout
            // everything.
            if !self.incremental_layout {
                self.mark_all_damaged();
                timer.record_time("mark_all");
            }

            // Propagate damage flags (from mutation and restyles) up and down the tree
            let damage = self.propagate_damage_flags(root_node_id);
            root_damage |= damage;
            timer.record_time("damage");

            // Fix up tree for layout (insert anonymous blocks as necessary, etc)
            self.resolve_layout_children();
            #[cfg(debug_assertions)]
            self.assert_layout_parents_consistent();
            // acrender: the first line of text has a style of its own, which it is built again with
            if self.resolve_first_lines() {
                root_damage |= self.propagate_damage_flags(root_node_id);
                self.resolve_layout_children();
                // (the anonymous boxes of what is built again are others)
                let nodes = &self.nodes;
                (self.deferred_construction_nodes).retain(|task| nodes.contains_key(task.node_id));
                self.resolve_first_lines();
            }
            // acrender: and lines that end at an edge of their text are to be laid out again
            let trims_changed = self.resolve_text_box_trims();
            if trims_changed {
                root_damage |= self.propagate_damage_flags(root_node_id);
            }
            timer.record_time("construct");

            let deferred_tasks = !self.deferred_construction_nodes.is_empty();
            self.resolve_deferred_tasks();
            // Flush background/mask images from style to dedicated storage on the
            // nodes whose style changed (queued by the style traversal and by
            // pseudo-element box construction), fetching any not-yet-loaded images.
            self.flush_pending_style_images();
            timer.record_time("pconstruct");

            // Next we resolve layout with the data resolved by stlist
            // acrender: unless it would only replay the root's cached layout and round every node again
            if deferred_tasks || trims_changed || self.needs_layout(root_node_id, damage) {
                self.resolve_layout();
                laid_out = true;
                // acrender: acss re-evaluates container queries against the new sizes
                root_damage |= self.acss_settle_containers(root_node_id);
                // acrender: and a file input cuts a name that does not fit
                #[cfg(feature = "file-input")]
                if self.fit_file_names() {
                    root_damage |= self.propagate_damage_flags(root_node_id);
                    self.resolve_layout_children();
                    self.resolve_deferred_tasks();
                    self.resolve_layout();
                }
                // acrender: and the scrollbars that the page styles come where they are needed
                for _ in 0..crate::styled_bars::ROUNDS {
                    if !self.settle_styled_bars() {
                        break;
                    }
                    root_damage |= self.propagate_damage_flags(root_node_id);
                    self.resolve_layout_children();
                    self.resolve_deferred_tasks();
                    self.resolve_layout();
                    root_damage |= self.acss_settle_containers(root_node_id);
                }
            }
            timer.record_time("layout");
            if laid_out {
                self.layouts += 1; // acrender
                #[cfg(feature = "svg")]
                self.settle_svg_sizes(); // acrender
                let mut scrolled = self.follow_scroll_anchors(); // acrender
                // acrender: a box whose content shrank keeps no scroll offset beyond its new end
                scrolled |= self.clamp_scroll_offsets();
                if scrolled {
                    self.follow_anchors(); // acrender
                }
                self.nodes.bump_geometry_generation();
                self.auto_sized_images_laid_out();
                self.note_anchors_placed(); // acrender
            }
            // acrender: the faces the text laid out would be shown in are loaded; it is laid out again
            // where the font of one is at hand (a `data:` URL), so that it is not shown in another first
            let fonts_came = self.load_wanted_font_faces();
            if round > 0 && fonts_came {
                self.shell_provider.request_redraw();
            }
            // acrender: and where the new layout changed what `@container scroll-state()` asks
            let moved = round == 0 && (self.acss_timelines_changed() | self.take_scroll_states());
            if round > 0 || !(moved || fonts_came) {
                break;
            }
        }

        // Resolve transforms
        self.follow_offset_paths(); // acrender
        self.resolve_transforms(root_node_id);
        // acrender: what scrolls may end before the offset it has now
        if std::mem::take(&mut self.scrolled_areas_moved) {
            if self.clamp_scroll_offsets() {
                self.follow_anchors();
            }
            self.nodes.bump_geometry_generation();
        }
        self.follow_scroll_in_space(); // acrender
        self.scroll_to_initial_targets(); // acrender
        self.snap_after_layout(); // acrender
        self.note_late_scroll_states(states_were_behind); // acrender
        self.place_styled_bars(); // acrender
        timer.record_time("transform");

        // Build paint children / stacking contexts for damaged subtrees. Runs
        // after layout and transforms so that stacking-context roots created by
        // this frame's transforms are picked up, and before damage is cleared.
        self.build_paint_tree(root_node_id);
        timer.record_time("paint_tree");

        // Clear all damage and dirty flags, walking only subtrees which are
        // marked as (potentially) containing damage.
        let doc_node_id = self.root_node().id;
        self.clear_damage_and_dirty_flags(doc_node_id);
        timer.record_time("c_damage");

        // Re-resolve the hover node from the pointer position against the fresh
        // layout. This must run *after* the damage/dirty flags are cleared
        // above, so that the restyle hint and ancestor `dirty_descendants`
        // flags set by any resulting hover change survive into the next resolve
        // pass (the clearing loop would otherwise wipe them). Any resulting
        // restyle is picked up on the next resolve pass; a redraw is requested
        // if the hovered node actually changes.
        // acrender: only when something may have moved or changed what is hit: any damage (style,
        // transforms, removed nodes) or new geometry (layout, scroll)
        let generation = self.nodes.geometry_generation();
        if !root_damage.is_empty() || generation != self.hover_geometry_generation {
            self.hover_geometry_generation = generation;
            self.refresh_hover();
        }

        self.move_images(current_time_for_animations); // acrender

        let mut subdoc_is_animating = false;
        self.subdocs_wake_at = None;
        for &node_id in &self.sub_document_nodes {
            let node = &mut self.nodes[node_id];
            let size = node.final_layout().size;
            if let Some(mut sub_doc) = node.subdoc_mut().map(|doc| doc.inner_mut()) {
                // Set viewport
                // viewport_mut handles change detection. So we just unconditionally set the values;
                let mut sub_viewport = sub_doc.viewport_mut();
                sub_viewport.hidpi_scale = self.viewport.hidpi_scale;
                sub_viewport.zoom = self.viewport.zoom;
                sub_viewport.color_scheme = self.viewport.color_scheme;

                let viewport_scale = self.viewport.scale();
                sub_viewport.window_size = (
                    (size.width * viewport_scale).round() as u32,
                    (size.height * viewport_scale).round() as u32,
                );
                drop(sub_viewport);

                sub_doc.resolve(current_time_for_animations);

                subdoc_is_animating |= sub_doc.is_animating();
                let earliest = self.subdocs_wake_at.into_iter().chain(sub_doc.wakes_at());
                self.subdocs_wake_at = earliest.reduce(f64::min);
            }
        }
        self.subdoc_is_animating = subdoc_is_animating;
        timer.record_time("subdocs");

        timer.print_times(&format!("Resolve({}): ", self.id()));
    }

    /// acrender: the styles of its elements alone, for a document that is never laid out itself (an SVG
    /// file whose elements others show)
    #[cfg(feature = "svg")]
    pub(crate) fn resolve_styles(&mut self) {
        self.flush_pending_device_changes();
        self.acss_restyle(0.0);
        self.acss_take_damage();
    }

    /// acrender: whether layout can change anything: something below the root needs relayout or
    /// reconstruction, the root's cached layout is gone, or the viewport changed. Otherwise taffy would
    /// return the root's cached layout and `round_layout` would walk the whole tree for the same result.
    fn needs_layout(&mut self, root_node_id: NodeId, root_damage: RestyleDamage) -> bool {
        let viewport = self.page_size();
        let needed = root_damage.intersects(ONLY_RELAYOUT | CONSTRUCT_BOX | CONSTRUCT_FC)
            || self.laid_out_viewport != Some(viewport)
            || self.nodes[root_node_id]
                .try_layout_data_mut()
                .is_none_or(|data| data.cache.is_empty());
        self.laid_out_viewport = Some(viewport);
        needed || self.rounding_behind || self.anchors_moved(root_damage)
    }

    /// The transforms, overflow and ink overflow (`Node::ink_overflow`) of the boxes with overflow
    /// damage, laid out again or of another box since they were worked out: the box's own area and
    /// its children's, in its parent's space (returned, the overflow first). A box laid out again
    /// is in one laid out again, up to the root
    fn resolve_transforms(&mut self, node_id: NodeId) -> (Rect, Rect) {
        if !self.nodes.contains_key(node_id) {
            return (Rect::ZERO, Rect::ZERO);
        }

        let scale = self.viewport.scale_f64();
        // acrender: the box as its transform and overflow depend on it (where it is does not)
        let laid_out = |node: &crate::Node| {
            let mut layout = *node.final_layout();
            layout.location = taffy::Point::ZERO;
            (layout, scale)
        };

        if !self.nodes[node_id]
            .damage()
            .map(|d| d.contains(RestyleDamage::RECALCULATE_OVERFLOW))
            .unwrap_or(false)
            && self.nodes[node_id].try_layout_data().is_none_or(|data| {
                !data.laid_out && data.overflow_of == laid_out(&self.nodes[node_id])
            })
            && !self.is_in_space(node_id, scale)
        {
            let node = &self.nodes[node_id];
            let own = [*node.scrollable_overflow(), *node.filtered_ink()];
            let [overflow, ink] = self.placed_areas(node_id, own, scale);
            return (overflow, ink);
        }

        let w = self.nodes[node_id].final_layout().size.width as f64 * scale;
        let h = self.nodes[node_id].final_layout().size.height as f64 * scale;
        let mut overflow = Rect::new(0.0, 0.0, w, h);
        let (mut ink, lines) = self.own_ink(node_id, overflow, scale);
        // acrender: a box in more than one column is where its parts are, its shadows around them
        if let Some(parts) = &self.nodes[node_id].layout_data().parts {
            let places = parts.iter().map(|part| {
                let place = part.place().map(f64::from);
                Rect::new(place.left, place.top, place.right, place.bottom).scale_from_origin(scale)
            });
            overflow = places.fold(Rect::ZERO, |all, place| all.union(place));
            let outsets = self.nodes[node_id].style();
            ink = ink.union(outsets.map_or(overflow, |style| {
                crate::layout::ink::box_outsets(style).grow(overflow, scale)
            }));
        }
        // acrender: the text of an inline root past its box (a long word) is in its overflow, as
        // its children's boxes are: hit testing looks for it there
        if let Some(lines) = lines {
            overflow = overflow.union(lines);
        }

        // acrender: (nothing is where what is left out would be)
        let is_left_out = self.nodes[node_id].leaves_contents_out();
        // acrender: the rows and row groups of a table that are layers hold their cells
        let is_table = self.nodes[node_id].flags.is_table_root();
        let mut parts = is_table.then(|| self.part_layers_of(node_id)).flatten();
        let layout_children = std::mem::take(self.nodes[node_id].layout_children.get_mut());

        if let Some(children) = layout_children.as_ref().filter(|_| !is_left_out) {
            for &child_id in children {
                // Out-of-flow children are laid out relative to their containing
                // block, not their DOM parent: they are visited (and their overflow
                // accounted for) via the containing block's hoisted list below.
                if self.nodes[child_id].is_out_of_flow() {
                    continue;
                }
                let (child_rect_in_self, child_ink) =
                    crate::with_stack(|| self.resolve_transforms(child_id));
                // acrender: what is cut off is no more to scroll to than it shows
                if self.is_suppressed(child_id) {
                    continue;
                }
                let areas = [child_rect_in_self, child_ink];
                if let Some(parts) = &mut parts
                    && parts.hold(&self.nodes, child_id, areas)
                {
                    continue;
                }
                overflow = overflow.union(child_rect_in_self);
                ink = ink.union(child_ink);
            }
        }
        let hoisted_children =
            std::mem::take(&mut *self.nodes[node_id].hoisted_children.borrow_mut());
        for &child_id in &hoisted_children {
            if is_left_out || !self.nodes.contains_key(child_id) {
                continue;
            }
            let (child_rect_in_self, child_ink) =
                crate::with_stack(|| self.resolve_transforms(child_id));
            let areas = [child_rect_in_self, child_ink];
            if let Some(parts) = &mut parts
                && parts.hold(&self.nodes, child_id, areas)
            {
                continue;
            }
            overflow = overflow.union(child_rect_in_self);
            ink = ink.union(child_ink);
        }
        *self.nodes[node_id].hoisted_children.borrow_mut() = hoisted_children;
        if is_table && let Some([around, painted]) = self.resolve_parts(node_id, parts, scale) {
            overflow = overflow.union(around);
            ink = ink.union(painted);
        }
        for pseudo in [self.nodes[node_id].before(), self.nodes[node_id].after()] {
            let Some(pseudo) = pseudo.filter(|_| !is_left_out) else {
                continue;
            };
            if self.nodes[pseudo].is_out_of_flow() {
                continue;
            }
            let (child_rect_in_self, child_ink) =
                crate::with_stack(|| self.resolve_transforms(pseudo));
            overflow = overflow.union(child_rect_in_self);
            ink = ink.union(child_ink);
        }

        // acrender: what a box clipping its overflow holds paints where the clip lets it (its own
        // shadows and outline around it)
        let node = &self.nodes[node_id];
        let ink = match node.overflow_clip_rect() {
            Some(clip) => {
                let border_box = Rect::new(0.0, 0.0, w, h);
                let own = node.style().map_or(border_box, |style| {
                    crate::layout::ink::box_outsets(style).grow(border_box, scale)
                });
                let shown = ink.union(overflow).intersect(clip.scale_from_origin(scale));
                match node.is_scroll_container() || shown.is_zero_area() {
                    true => own,
                    false => own.union(shown),
                }
            }
            None => ink.union(overflow),
        };
        *self.nodes[node_id].scrollable_overflow_mut() = overflow;
        *self.nodes[node_id].layout_children.get_mut() = layout_children;
        self.scrolled_areas_moved |= self.settle_scrolled_area(node_id, scale); // acrender
        let laid_out = laid_out(&self.nodes[node_id]);
        let data = self.nodes[node_id].layout_data_mut();
        data.ink_overflow = ink;
        data.overflow_of = laid_out;
        data.laid_out = false;
        let filtered = self.ink_through_filter(node_id, ink, scale);
        self.nodes[node_id].layout_data_mut().filtered_ink = filtered.map(Box::new);
        let ink = filtered.unwrap_or(ink);

        // (a <foreignObject> is placed by the drawing it is in)
        if !self.nodes[node_id].is_svg_foreign_object() {
            self.place_box(node_id, scale);
        }
        let [overflow, ink] = self.placed_areas(node_id, [overflow, ink], scale);
        (overflow, ink)
    }

    /// `ink` (device px, `scale` of a CSS px) as the `filter` of the box `node_id` spreads it, when it does
    pub(crate) fn ink_through_filter(
        &self,
        node_id: NodeId,
        ink: Rect,
        scale: f64,
    ) -> Option<Rect> {
        use crate::layout::ink::{filter_outsets, refers_to_filter};
        let style = self.nodes[node_id].style()?;
        let groups = &style.groups;
        if groups.filter().0.is_empty() {
            return None;
        }
        let zoom = f64::from(style.effective_zoom());
        let spread = match refers_to_filter(groups) {
            #[cfg(feature = "svg")]
            true => {
                let region = self.svg_effects(node_id)?.filter?.region;
                ink.union(region.scale_from_origin(scale * zoom))
            }
            #[cfg(not(feature = "svg"))]
            true => ink,
            false => filter_outsets(groups, zoom).grow(ink, scale),
        };
        (spread != ink).then_some(spread)
    }

    /// acrender: the ink of what the box `node_id` paints itself (see `layout::ink`): its border
    /// box `border_box` (device px, `scale` of a CSS px) grown by its shadows and outline, and its
    /// lines' ink when it is an inline root; it works out the ink of its positioned spans' layers
    /// too (`SpanLayers::ink`), as a shadow or outline changes them without a layout. With it, what
    /// its lines take (`TextInk::extent`), in the same space
    fn own_ink(&mut self, node_id: NodeId, border_box: Rect, scale: f64) -> (Rect, Option<Rect>) {
        // (the ink of the span layers is worked out again into the room it took)
        let layers = self.nodes[node_id]
            .element_data_mut()
            .and_then(|e| e.inline_layout_data.as_deref_mut())
            .map(|text| std::mem::take(&mut text.span_layers.ink))
            .unwrap_or_default();
        let node = &self.nodes[node_id];
        let mut ink = node.style().map_or(border_box, |style| {
            crate::layout::ink::box_outsets(style).grow(border_box, scale)
        });
        if let Some(area) = self.ink_of_gap_rules(node) {
            let area = Rect::new(
                area.left.into(),
                area.top.into(),
                area.right.into(),
                area.bottom.into(),
            );
            ink = ink.union(area.scale_from_origin(scale));
        }
        if let Some(area) = self.ink_of_picture(node) {
            ink = ink.union(area.scale_from_origin(scale));
        }
        if self.transition_holder().is_some() {
            let content = node.final_layout();
            let content = Rect::new(
                f64::from(content.border.left + content.padding.left),
                f64::from(content.border.top + content.padding.top),
                f64::from(content.size.width - content.border.right - content.padding.right),
                f64::from(content.size.height - content.border.bottom - content.padding.bottom),
            );
            let picture = self.ink_of_transition(node, content.scale_from_origin(scale));
            ink = picture.map_or(ink, |picture| ink.union(picture));
        }
        if let Some(area) = node.outside_marker_area() {
            let em = f64::from(node.style().map_or(0.0, |style| style.font_size()));
            let area = Rect::new(
                f64::from(area.left) - em,
                f64::from(area.top) - em,
                f64::from(area.right) + em,
                f64::from(area.bottom) + em,
            );
            ink = ink.union(area.scale_from_origin(scale));
        }
        let Some(text) = node
            .element_data()
            .and_then(|e| e.inline_layout_data.as_deref())
        else {
            return (ink, None);
        };
        let l = node.final_layout();
        let space = text.line_space();
        let basis = match space.is_turned() {
            true => text.content_size.width,
            false => {
                l.size.width - l.padding.left - l.padding.right - l.border.left - l.border.right
            }
        };
        let ink_of_lines = crate::layout::ink::text_ink(&self.nodes, node_id, text, basis, layers);
        // (from the content box, as they are in it)
        let corner = text.content_corner();
        let content = kurbo::Vec2::new(corner.x.into(), corner.y.into());
        let placed =
            |lines: Rect| (space.kurbo_rect_to_box(lines) + content).scale_from_origin(scale);
        if let Some(lines) = ink_of_lines.lines {
            ink = ink.union(placed(lines));
        }
        let extent = ink_of_lines.extent.map(placed);
        #[cfg(feature = "svg")]
        for &(span, _) in &text.span_layers.spans {
            ink = ink.union(self.span_filter_region(span, scale).unwrap_or(ink));
        }
        if let Some(text) = self.nodes[node_id]
            .element_data_mut()
            .and_then(|e| e.inline_layout_data.as_deref_mut())
        {
            text.span_layers.ink = ink_of_lines.layers;
            text.outlines = ink_of_lines.outlines;
            text.ink_past_line = ink_of_lines.past_line;
        }
        (ink, extent)
    }

    /// Where the `<filter>` that the inline element `span` refers to can paint, in its inline root
    #[cfg(feature = "svg")]
    fn span_filter_region(&self, span: NodeId, scale: f64) -> Option<Rect> {
        let node = self.nodes.get(span)?;
        let style = node
            .style()
            .filter(|style| crate::layout::ink::refers_to_filter(&style.groups))?;
        let origin = node.inline_bounds()?.origin().to_vec2();
        let region = self.svg_effects(span)?.filter?.region;
        let placed = region.scale_from_origin(f64::from(style.effective_zoom())) + origin;
        Some(placed.scale_from_origin(scale))
    }

    /// Ensure that the layout_children field is populated for all nodes
    pub fn resolve_layout_children(&mut self) {
        resolve_layout_children_recursive(self, self.root_node().id);

        fn resolve_layout_children_recursive(doc: &mut BaseDocument, node_id: NodeId) {
            // Anonymous blocks and pseudo-elements can be removed from the slab
            // between render passes. Bail out rather than panicking on a stale key.
            if doc.nodes.get(node_id).is_none() {
                return;
            }

            let mut damage = doc.nodes[node_id].damage().unwrap_or(ALL_DAMAGE);
            let _flags = doc.nodes[node_id].flags;

            if damage.intersects(CONSTRUCT_FC | CONSTRUCT_BOX) {
                //} || flags.contains(NodeFlags::IS_INLINE_ROOT) {

                // Deallocate the anonymous blocks created for this node in the
                // previous construction round. They live only in the slab, so
                // reconstructing without freeing them would leak a slab entry per
                // anonymous block per reconstruction.
                let old_anonymous_blocks = std::mem::take(&mut doc.nodes[node_id].anonymous_blocks);
                for anon_id in old_anonymous_blocks {
                    doc.deallocate_anonymous_block(anon_id);
                }

                // (another box may have the first line)
                doc.first_lines_changed();

                let mut collected = LayoutChildren::default();
                collect_layout_children(doc, node_id, &mut collected);
                let mut layout_children = collected.children;
                doc.collect_top_layer(node_id, &mut layout_children);
                doc.nodes[node_id].anonymous_blocks = collected.anonymous_blocks;

                // Recurse into newly collected layout children
                for child_id in layout_children.iter().copied() {
                    let child = &mut doc.nodes[child_id];
                    // acrender: the boxes in a row were made with its table, which may be gone
                    // (those in a cell are its own)
                    if child.layout_parent.get() != Some(node_id)
                        && child.display_style().is_some_and(|display| {
                            let inside = display.inside();
                            inside.is_table_part() && inside != crate::DisplayInside::TableCell
                        })
                    {
                        child.insert_damage(CONSTRUCT_BOX);
                        child.clear_layout_cache();
                    }
                    crate::with_stack(|| resolve_layout_children_recursive(doc, child_id));
                    doc.nodes[child_id].layout_parent.set(Some(node_id));
                    doc.nodes[child_id]
                        .remove_damage(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                }

                *doc.nodes[node_id].layout_children.borrow_mut() = Some(layout_children.clone());
                // *doc.nodes[node_id].paint_children.borrow_mut() = Some(layout_children);

                damage.remove(CONSTRUCT_DESCENDENT | CONSTRUCT_FC | CONSTRUCT_BOX);
                // damage.insert(RestyleDamage::RELAYOUT | RestyleDamage::REPAINT);
            } else if damage.contains(CONSTRUCT_DESCENDENT)
                || matches!(doc.nodes[node_id].data, NodeData::Document(_))
            {
                // acrender: only into subtrees with construction damage (it reaches every ancestor as
                // CONSTRUCT_BOX, or CONSTRUCT_DESCENDENT past a container re-sorting its children or an
                // inline `<svg>`; the document node gets no damage, see propagate_damage_flags); upstream
                // walked the whole tree every resolve
                let layout_children = doc.nodes[node_id].layout_children.borrow_mut().take();
                if let Some(mut layout_children) = layout_children {
                    // Anonymous blocks and pseudo-elements can be removed from the
                    // slab between render passes; drop stale IDs (acrender: skipping them left
                    // them for taffy, which indexes every layout child).
                    layout_children.retain(|child_id| doc.nodes.contains_key(*child_id));
                    for child_id in layout_children.iter().copied() {
                        crate::with_stack(|| resolve_layout_children_recursive(doc, child_id));
                        doc.nodes[child_id].layout_parent.set(Some(node_id));
                    }

                    *doc.nodes[node_id].layout_children.borrow_mut() = Some(layout_children);
                }

                // damage.remove(CONSTRUCT_DESCENDENT);
                // damage.insert(RestyleDamage::RELAYOUT | RestyleDamage::REPAINT);
            }

            doc.nodes[node_id].set_damage(damage);
        }
    }

    /// Every layout child must point back at its container via
    /// `layout_parent`, which `propagate_damage_flags` relies on to reach
    /// anonymous boxes.
    ///
    /// acrender: every one there is, from the document down. An element that is no longer displayed
    /// keeps the boxes it had until it is again, and they may have gone elsewhere
    #[cfg(debug_assertions)]
    fn assert_layout_parents_consistent(&self) {
        let mut parents = vec![self.root_node().id];
        while let Some(parent_id) = parents.pop() {
            let Some(children) = self.nodes[parent_id].layout_children.borrow().clone() else {
                continue;
            };
            parents.extend(children.iter().copied());
            for child_id in children {
                let Some(child) = self.nodes.get(child_id) else {
                    panic!("layout child {child_id:?} of {parent_id:?} is not in the slab");
                };
                debug_assert_eq!(
                    child.layout_parent.get(),
                    Some(parent_id),
                    "layout_parent of {child_id:?} does not point at its layout container {parent_id:?}"
                );
            }
        }
    }

    pub fn resolve_deferred_tasks(&mut self) {
        self.build_uncovered_text(); // acrender
        let mut deferred_construction_nodes = std::mem::take(&mut self.deferred_construction_nodes);

        // Deduplicate deferred tasks by node_id to avoid redundant work
        deferred_construction_nodes.sort_unstable_by_key(|task| task.node_id);
        deferred_construction_nodes.dedup_by_key(|task| task.node_id);
        // acrender: text far off the screen is not built
        let left_out =
            deferred_construction_nodes.extract_if(.., |task| self.is_left_out(task.node_id));
        for task in left_out.collect::<Vec<_>>() {
            self.leave_text_out(task);
        }

        // acrender: sequential (the parallel-construct feature is gone), one font context lock
        let mut font_ctx = self.font_ctx.lock().unwrap();
        let results: Vec<ConstructionTaskResult> = deferred_construction_nodes
            .into_iter()
            .map(|task: ConstructionTask| match task.data {
                ConstructionTaskData::InlineLayout(mut layout) => {
                    layout.content_widths = None;
                    layout.hyphens = Default::default(); // acrender: those of other lines
                    build_inline_layout_into(
                        &self.nodes,
                        &mut self.layout_ctx,
                        &mut font_ctx,
                        &mut layout,
                        self.viewport.scale(),
                        task.node_id,
                    );

                    // If layout doesn't contain any inline boxes, then it is safe to populate the content_widths
                    // cache during this parallelized stage.
                    // if layout.layout.inline_boxes().is_empty() {
                    //     layout.content_widths();
                    // }

                    ConstructionTaskResult {
                        node_id: task.node_id,
                        data: ConstructionTaskResultData::InlineLayout(layout),
                    }
                }
            })
            .collect();
        drop(font_ctx);

        for result in results {
            match result.data {
                ConstructionTaskResultData::InlineLayout(layout) => {
                    self.nodes[result.node_id].clear_layout_cache();
                    self.nodes[result.node_id]
                        .element_data_mut()
                        .unwrap()
                        .inline_layout_data = Some(layout);
                }
            }
        }

        self.deferred_construction_nodes.clear();
    }

    /// Walk the nodes now that they're properly styled and transfer their styles to the taffy style system
    ///
    /// TODO: update taffy to use an associated type instead of slab key
    /// TODO: update taffy to support traited styles so we don't even need to rely on taffy for storage
    pub fn resolve_layout(&mut self) {
        // acrender: how often it may run again for the boxes that anchors move: once is enough
        // unless what one of them takes moves its anchor
        const ROUNDS: usize = 4;
        let only_scrolled = self.only_scrolled();
        if !only_scrolled {
            self.lay_out_page();
        }
        for _ in 0..ROUNDS {
            self.layout_pass_begins();
            let moved = LayoutPassState::new(self).move_anchored_boxes(only_scrolled);
            self.layout_pass = None;
            if !moved {
                return;
            }
            self.lay_out_page();
        }
        log::debug!("anchored boxes still move after {ROUNDS} layouts");
    }

    /// acrender: what the boxes are stays as it is until `layout_pass` is none again
    fn layout_pass_begins(&mut self) {
        self.layout_passes += 1;
        self.layout_pass = std::num::NonZeroU32::new(self.layout_passes.0);
    }

    fn lay_out_page(&mut self) {
        let (width, height) = self.page_size();
        if self.laid_out_page != (width, height) {
            self.laid_out_page = (width, height);
            for node in std::mem::take(&mut self.sized_by_page) {
                let mut next = Some(node);
                while let Some(node) = next.and_then(|id| self.nodes.get_mut(id)) {
                    node.clear_layout_cache();
                    next = node.layout_parent.get();
                }
            }
        }

        let available_space = taffy::Size {
            width: AvailableSpace::Definite(width),
            height: AvailableSpace::Definite(height),
        };

        let root_element_id = crate::taffy_node_id(self.root_element().id);

        // println!("\n\nRESOLVE LAYOUT\n===========\n");

        self.acss_layout_begins();
        self.rounding_behind = false;
        self.lift_sticky_offsets();
        self.layout_pass_begins();
        let mut state = LayoutPassState::new(self);
        #[cfg(feature = "writing-mode")]
        let available_space = {
            state.layout_wm = state.layout_wm_of(crate::dom_node_id(root_element_id));
            if state.layout_wm.is_vertical() {
                available_space.transpose()
            } else {
                available_space
            }
        };
        let page = taffy::Size {
            width: available_space.width.into_option().unwrap_or(0.0),
            height: available_space.height.into_option().unwrap_or(0.0),
        };
        state.find_quirks(root_element_id, page.height);
        state.size_root(root_element_id, page);
        taffy::compute_root_layout(&mut state, root_element_id, available_space);
        if state.fill_body(root_element_id, page.height) {
            state.size_root(root_element_id, page);
            taffy::compute_root_layout(&mut state, root_element_id, available_space);
        }
        state.add_absolute_boxes_to_root_overflow(root_element_id);
        state.round_layout(root_element_id);
        self.layout_pass = None;
        self.order_sticky_nodes();
        self.update_sticky_offsets();
        self.cut_floats();

        // println!("\n\n");
        // taffy::print_tree(self, root_node_id)
    }
}
