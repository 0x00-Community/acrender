use std::cell::Ref;
use std::ops::Range;

use acde_scene::corner::LayerShape;
use acdom::node::{MissingImage, TextBrush, TextInputData, Upright};
use kurbo::{BezPath, Shape as _};

use crate::caret::{CaretLook, CaretShape};
use crate::render::element::glass::Backdrop;
use crate::render::mask::Masked;
use crate::text::ShownLines;

use crate::render::*;

/// acrender: has the pixels of the images in a canvas's `picture` be seen when it is drawn larger. Those
/// that it holds smaller than they are stay smooth: their pixels are not the canvas's
fn show_pixels(picture: &mut Scene) {
    for command in &mut picture.commands {
        let own = match command {
            acde_scene::RenderCommand::Fill(fill) => {
                fill.transform * fill.brush_transform.unwrap_or_default()
            }
            _ => continue,
        };
        if own.determinant().abs() < 1.0 - 1e-6 {
            continue;
        }
        if let Some(acde_scene::Paint::Image(image)) = command.brush_mut() {
            image.sampler.quality = peniko::ImageQuality::Low;
        }
    }
}

/// acrender: the part of a picture that a box shows as if it were all of it
#[derive(Clone, Copy)]
pub(in crate::render) struct ShownPart {
    origin: (f32, f32),
    size: taffy::Size<f32>,
}

impl ShownPart {
    /// How large all of the picture, as large as `natural`, is and where it starts, when the part
    /// is `size` large and starts at `at`
    fn whole(
        self,
        natural: taffy::Size<f32>,
        size: taffy::Size<f32>,
        at: (f32, f32),
    ) -> (taffy::Size<f32>, (f32, f32)) {
        let (x, y) = (size.width / self.size.width, size.height / self.size.height);
        let whole = taffy::Size {
            width: natural.width * x,
            height: natural.height * y,
        };
        (whole, (at.0 - self.origin.0 * x, at.1 - self.origin.1 * y))
    }
}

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
    pub(in crate::render) fn draw_scrollbars(&self, scene: &mut Scene, transform: Affine) {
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

        // acrender: a scroller with `visibility: hidden` shows no scrollbars (they are its own
        // painting), wherever they are drawn (here, after its layers or as a layer entry)
        if *self.style.groups.visibility() != Visibility::Visible {
            return;
        }

        if let Some(bars) = self.node.styled_bars() {
            self.context.draw_styled_bars(scene, bars, transform);
            return self.draw_resizer(scene, transform);
        }
        self.draw_resizer(scene, transform);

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
                    transform,
                    track_color.multiply_alpha(opacity),
                    None,
                    &track_rect,
                );
            }

            let this = ScrollbarRef {
                node_id,
                axis,
                part: None,
            };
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
                transform,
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
                    transform,
                    stroke_color.multiply_alpha(opacity),
                    None,
                    &stroke_rect.to_rounded_rect(radius - stroke_width / 2.0),
                );
            }
        }
    }

    /// acrender: the mark of `text-overflow` (when the box clips its overflow), with the marker
    /// shaped by layout.
    pub(in crate::render) fn ellipsis<'l>(
        &self,
        text_layout: &'l TextLayout,
    ) -> Option<crate::text::Ellipsis<'l>> {
        use acdom::acss::values::text::OverflowSide;
        let marker = text_layout.ellipsis.as_ref()?;
        // acrender: by its used overflow (the body whose overflow the viewport takes has no ellipsis
        // in Chrome 159)
        let turned = text_layout.line_space().is_turned();
        let overflow = self.node.used_overflow();
        let clips = if turned { overflow.y } else { overflow.x } != Overflow::Visible;
        // the box's content width before layout was rounded to device pixels: a box sized to its text can come out
        // a fraction of a pixel narrower than the text once rounded, which is no overflow (Chrome keeps layout in
        // fractional units and snaps only when painting)
        let u = self.node.unrounded_layout();
        let unrounded = match turned {
            true => text_layout.content_size.width,
            false => {
                u.size.width - u.border.left - u.border.right - u.padding.left - u.padding.right
            }
        };
        let unrounded = f64::from(unrounded) * self.scale;
        let content = self.frame.content_box;
        let content = if turned {
            content.height()
        } else {
            content.width()
        };
        let side = text_layout.overflow_at_end(&self.style);
        if !clips || matches!(side, None | Some(OverflowSide::Clip)) {
            return None;
        }
        Some(crate::text::Ellipsis {
            start: 0.0,
            rtl: text_layout.layout.is_rtl(),
            end: content.max(unrounded) as f32,
            marker,
        })
    }

    /// acrender: where the lines of `text` are, whose content box is at `pos`
    fn lines_at(&self, text: &acdom::node::TextLayout, pos: Point) -> Affine {
        let corner = Affine::translate(pos.to_vec2() * self.scale);
        self.transform * corner * text.line_space().transform(self.scale)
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

            let transform = self.lines_at(text_layout, pos);

            // Render inline element backgrounds (e.g. `<span style="background: ...">`)
            // behind the text and selection highlight.
            let late = crate::text::draw_inline_backgrounds(
                scene,
                &text_layout.layout,
                self.context,
                transform,
                self.node.id,
                None,
                crate::text::InlinePaint::Backgrounds,
            );

            // Render text selection highlight (if any) using cached selection ranges
            let selected = self.context.selections.get(self.node.id);
            let screen = self.screen();
            let past_text = selected.as_ref().map_or((0.0, 0.0), |s| s.past_text());
            let shown = ShownLines::of(Some(self.node), past_text, transform, self.scale, &screen);
            let mut behind = Vec::new();
            if let Some(selected) = &selected {
                let moves = crate::text::Moves::of_root(self.context.dom, self.node.id, self.scale);
                behind = crate::text::behind_selection(
                    text_layout,
                    self.node.id,
                    selected,
                    &moves,
                    &shown,
                );
                if !selected.is_painted_with_text() && late.is_empty() {
                    crate::text::draw_behind(scene, transform, &std::mem::take(&mut behind));
                }
            }

            // Render text
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            draw_text_context.selected =
                selected.and_then(|s| s.repainted(text_layout, behind, &shown));
            draw_text_context.late = late;
            crate::text::stroke_text(
                scene,
                text_layout.layout.lines(),
                self.context.dom,
                transform,
                self.scale,
                self.node.id,
                self.ellipsis(text_layout),
                Some(&text_layout.text),
                &mut draw_text_context,
                &self.screen(),
            );
        }
    }

    /// acrender: the outlines of the inline elements in this inline root's lines (those in its
    /// positioned spans are in their layers, `draw_span_layer`), drawn in the outline phase over
    /// all the inline content of the stacking context, as Chrome draws them; at the content box
    /// position `pos`, as [`draw_inline_layout`](Self::draw_inline_layout)
    pub(in crate::render) fn draw_inline_outlines(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(text_layout) = self
            .element
            .inline_layout_data
            .as_deref()
            .filter(|text| text.outlines && self.node.flags.is_inline_root())
            .filter(|_| !self.node.hides_contents())
        else {
            return;
        };
        let transform = self.lines_at(text_layout, pos);
        crate::text::draw_inline_backgrounds(
            scene,
            &text_layout.layout,
            self.context,
            transform,
            self.node.id,
            None,
            crate::text::InlinePaint::Outlines,
        );
    }

    /// acrender: the layer of the positioned inline span `span` in this inline root's lines (see
    /// `TextLayout::span_layers`): its edges and backgrounds, then its text and decorations, as
    /// [`draw_inline_layout`](Self::draw_inline_layout) draws the lines' own; the transform is at
    /// this box's border box, its scroll applied
    pub(in crate::render) fn draw_span_layer(&self, scene: &mut impl PaintScene, span: NodeId) {
        let Some(text_layout) = self.element.inline_layout_data.as_deref() else {
            return;
        };
        let transform = self.lines_at(text_layout, self.node.text_origin());
        let late = crate::text::draw_inline_backgrounds(
            scene,
            &text_layout.layout,
            self.context,
            transform,
            self.node.id,
            Some(span),
            crate::text::InlinePaint::Backgrounds,
        );
        let mut draw_text_context = self.context.draw_text_context.borrow_mut();
        draw_text_context.layer = Some(span);
        draw_text_context.late = late;
        let selected = self.context.selections.get(self.node.id);
        let screen = self.screen();
        let past_text = selected.as_ref().map_or((0.0, 0.0), |s| s.past_text());
        let shown = ShownLines::of(Some(self.node), past_text, transform, self.scale, &screen);
        draw_text_context.selected =
            selected.and_then(|s| s.repainted(text_layout, Vec::new(), &shown));
        crate::text::stroke_text(
            scene,
            text_layout.layout.lines(),
            self.context.dom,
            transform,
            self.scale,
            self.node.id,
            self.ellipsis(text_layout),
            Some(&text_layout.text),
            &mut draw_text_context,
            &self.screen(),
        );
        drop(draw_text_context);
        // acrender: then the outlines in it, over its content
        if text_layout.outlines {
            crate::text::draw_inline_backgrounds(
                scene,
                &text_layout.layout,
                self.context,
                transform,
                self.node.id,
                Some(span),
                crate::text::InlinePaint::Outlines,
            );
        }
    }

    /// acrender: draws the text of a text field; one wider than the room beside the field's button ends
    /// there
    pub(in crate::render) fn draw_text_field(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(input) = self.text_input else {
            return;
        };
        let content = self.frame.content_box;
        let space = self.node.field_space();
        let transform = self.transform * Affine::translate(pos.to_vec2() * self.scale);
        let (x, room) = self.node.text_field_box();
        let (x, room) = (f64::from(x) * self.scale, f64::from(room) * self.scale);
        let (length, height) = match space.is_turned() {
            true => (content.height(), content.width()),
            false => (content.width(), content.height()),
        };
        let texts = std::iter::once(&input.editor).chain(&input.placeholder);
        let mut texts = texts.filter_map(|text| text.try_layout());
        let is_beside = room < length - 0.01;
        let is_cut = is_beside && texts.any(|text| f64::from(text.full_width()) > room);
        if is_cut {
            // (past its lines on both sides, where the box ends)
            let shown = Rect::new(x, -height, x + room, height * 2.0);
            let lines = transform * space.transform(self.scale);
            scene.push_clip_layer(Fill::NonZero, lines, &shown);
        }
        self.draw_text_input_text(scene, transform);
        if is_cut {
            scene.pop_layer();
        }
    }

    /// What cuts the lines of this text field, or its placeholder's (`text-overflow`)
    fn mark_of_field(&self, placeholder: bool) -> Option<crate::text::Ellipsis<'_>> {
        let (marker, (start, end), rtl) = self.node.text_field_mark(placeholder)?;
        Some(crate::text::Ellipsis {
            start: (start * self.scale) as f32,
            rtl,
            end: (end * self.scale) as f32,
            marker,
        })
    }

    /// Draws the text of a text field whose content box `content` places
    fn draw_text_input_text(&self, scene: &mut impl PaintScene, content: Affine) {
        // Render the text in text inputs
        if let Some(input_data) = self.text_input {
            // acrender: with the text as far in as the alignment and the indent have it, and scrolled so that
            // the caret stays visible
            let layout = input_data.editor.try_layout().unwrap();
            let lines = self.node.field_space().transform(self.scale);
            let place = |start: f64, down: f64| {
                let shift = self.node.field_shift(start) * self.scale;
                let down = Affine::translate((0.0, down * self.scale));
                content * Affine::translate(shift) * lines * down
            };
            let transform = place(self.node.text_field_start(layout), 0.0);
            let moved_lines = |text: &parley::Layout<TextBrush>| -> Vec<f32> {
                let middle = |line: parley::Line<'_, TextBrush>| {
                    let metrics = line.metrics();
                    (metrics.block_min_coord + metrics.block_max_coord) / 2.0
                };
                let moved = |line| self.node.field_line_shift(text, middle(line));
                text.lines().map(moved).collect()
            };
            let own_moved = moved_lines(layout);

            let mut repainted = None;
            if self.node.is_focussed() {
                // Render selection/caret
                let selected = self
                    .context
                    .selections
                    .get(self.node.id)
                    .unwrap_or_default();
                let under =
                    |line: usize| f64::from(own_moved.get(line).copied().unwrap_or_default());
                let places = input_data.editor.selection_geometry();
                let color = selected.highlight(self.node.id);
                let pieces = places.iter().flat_map(|(rect, line)| {
                    Some(crate::selection::Behind {
                        line: *line,
                        node: self.node.id,
                        shift: kurbo::Vec2::ZERO,
                        rect: convert_rect(rect),
                        square: None,
                        color: color?,
                    })
                });
                let mut behind: Vec<_> = pieces.collect();
                if !selected.is_painted_with_text() {
                    let mut behind = std::mem::take(&mut behind);
                    for piece in &mut behind {
                        piece.rect = piece.rect + Vec2::new(0.0, under(piece.line));
                    }
                    crate::text::draw_behind(scene, transform, &behind);
                }
                let caret = input_data.caret_bar().and_then(|bar| {
                    let look = CaretLook::of(&self.style);
                    let middle = f64::midpoint(bar.y0, bar.y1) as f32;
                    let under = self.node.field_line_shift(layout, middle);
                    let transform = transform * Affine::translate((0.0, under.into()));
                    let (rect, on) =
                        self.field_caret(input_data, convert_rect(&bar), look, transform);
                    scene.fill(Fill::NonZero, transform, look.color, None, &rect);
                    on.filter(|_| look.text.is_some()).map(|on| (on, look))
                });
                let places = places.iter().map(|(rect, line)| (*line, rect.x0, rect.x1));
                repainted = selected.repainted_at(self.node.id, places, behind, caret);
            }

            // Render text
            let mut draw_text_context = self.context.draw_text_context.borrow_mut();
            // acrender: an empty input shows its placeholder, coloured by `::placeholder` (colour and opacity)
            let placeholder = input_data
                .placeholder
                .as_ref()
                .filter(|_| input_data.editor.raw_text().is_empty())
                .and_then(|p| Some((p.try_layout()?, p.raw_text())));
            if let Some((layout, placeholder_text)) = placeholder {
                let style = input_data.placeholder_style.as_ref();
                let color = values::current_color(style.map_or(&*self.style, |style| &**style));
                let opacity = style.as_ref().map_or(1.0, |s| s.groups.opacity().0);
                draw_text_context.color = Some(color.multiply_alpha(opacity));
                let (along, down) = self.node.placeholder_place(layout);
                draw_text_context.apart = Some(Upright::of_control(&self.style, placeholder_text));
                draw_text_context.moved_lines = moved_lines(layout);
                crate::text::stroke_text(
                    scene,
                    layout.lines(),
                    self.context.dom,
                    place(along, down),
                    self.scale,
                    self.node.id,
                    self.mark_of_field(true),
                    Some(placeholder_text),
                    &mut draw_text_context,
                    &self.screen(),
                );
                return;
            }
            draw_text_context.selected = repainted;
            let text = input_data.editor.raw_text();
            draw_text_context.apart = Some(Upright::of_control(&self.style, text));
            draw_text_context.moved_lines = own_moved;
            crate::text::stroke_text(
                scene,
                layout.lines(),
                self.context.dom,
                transform,
                self.scale,
                self.node.id,
                self.mark_of_field(false),
                Some(text),
                &mut draw_text_context,
                &self.screen(),
            );
        }
    }

    /// Where the caret of a text field is that looks like `look`, on the line from `on_line`'s top to its bottom at
    /// its left, and the character it is on: its line and from where to where it is. It is as high as the font
    fn field_caret(
        &self,
        input: &TextInputData,
        on_line: Rect,
        look: CaretLook,
        transform: Affine,
    ) -> (Rect, Option<(usize, f64, f64)>) {
        let thickness = self.scale.round().max(1.0);
        let focus = input.editor.raw_selection().focus();
        let layout = input.editor.try_layout();
        let is_before = focus.affinity() == parley::Affinity::Downstream;
        let is_bar = !matches!(look.shape, CaretShape::Block | CaretShape::Underscore);
        let character = layout.filter(|_| is_before && !is_bar);
        let character = character.and_then(|layout| {
            let cluster = acdom::node::character_at(layout, focus.index(), |_| true)?;
            let mut lines = layout.lines();
            let line = lines.position(|line| line.text_range().contains(&focus.index()))?;
            let x0 = f64::from(cluster.visual_offset()?);
            Some((line, x0, x0 + f64::from(cluster.advance())))
        });
        let middle = on_line.center().y as f32;
        let mut lines = layout.into_iter().flat_map(|layout| layout.lines());
        let line = lines.find(|line| {
            let metrics = line.metrics();
            (metrics.block_min_coord..metrics.block_max_coord).contains(&middle)
        });
        let (top, bottom) = line.map_or((on_line.y0, on_line.y1), |line| {
            let font = line.items().find_map(|item| match item {
                parley::PositionedLayoutItem::GlyphRun(run) => Some(run.span_metrics()),
                parley::PositionedLayoutItem::InlineBox(_) => None,
            });
            let font = font.or_else(|| layout?.root_span_metrics());
            let baseline = line.metrics().baseline;
            font.map_or((on_line.y0, on_line.y1), |font| {
                let (top, bottom) = (baseline - font.ascent, baseline + font.descent);
                (top.into(), bottom.into())
            })
        });
        let snap = |x0, x1| {
            let [x0, y0, x1, y1] = crate::text::snap_to_device(transform, [x0, top, x1, bottom]);
            Rect::new(x0, y0, x1, y1)
        };
        // (it is in the line, or in the field where that is wider)
        let line_end = layout.map_or(on_line.x0, |layout| {
            let (x, room) = self.node.text_field_box();
            let field = f64::from(x + room) - self.node.text_field_start(layout);
            (field * self.scale).max(layout.full_width().into())
        });
        let end = snap(line_end, line_end).x0 - thickness;
        let caret = snap(on_line.x0, on_line.x0);
        let bar = Rect::new(
            caret.x0.min(end),
            caret.y0,
            caret.x0.min(end) + thickness,
            caret.y1,
        );
        let across = character.map_or_else(
            || {
                let space = self.context.dom.zero_advance(self.node.id) * self.scale;
                let is_rtl = layout.is_some_and(|layout| layout.is_rtl());
                match is_rtl {
                    true => (caret.x0 - space, caret.x0),
                    false => (caret.x0, caret.x0 + space),
                }
            },
            |(_, x0, x1)| (x0, x1),
        );
        let across = snap(across.0, across.1);
        let place = look.place(bar, (across.x0, across.x1), thickness);
        (place, character.filter(|_| look.shape == CaretShape::Block))
    }

    pub(in crate::render) fn draw_marker(&self, scene: &mut impl PaintScene, pos: Point) {
        let Some(ListItemLayout {
            marker,
            position: ListItemLayoutPosition::Outside(layout, upright),
            node,
        }) = self.list_item
        else {
            return;
        };
        let Some(place) = self.node.outside_marker_transform(self.scale) else {
            return;
        };
        let content = self.transform * Affine::translate(pos.to_vec2() * self.scale);
        let transform = content * place;
        match marker {
            Marker::String(text) => {
                let mut draw_text_context = self.context.draw_text_context.borrow_mut();
                draw_text_context.apart = Some(upright.clone());
                crate::text::stroke_text(
                    scene,
                    layout.lines(),
                    self.context.dom,
                    transform,
                    self.scale,
                    self.node.id,
                    None,
                    Some(text),
                    &mut draw_text_context,
                    &self.screen(),
                );
            }
            // acrender: a symbol's box is its shape
            Marker::Symbol(symbol) => {
                let baseline = -f64::from(symbol.top());
                let at = Point::new(0.0, baseline);
                crate::marker::draw(scene, symbol, self.context.dom, *node, transform, at);
            }
            // acrender: the picture of the marker's own box
            Marker::Image { .. } => {
                let Some(node) = self.context.dom.get_node(*node) else {
                    return;
                };
                let layout = *node.final_layout();
                let Some(place) = self.node.outside_marker_place() else {
                    return;
                };
                let transform = content * Affine::translate(place.origin().to_vec2() * self.scale);
                let [x, y, ..] = crate::text::snap_to_device(transform, [0.0; 4]);
                let transform = transform.pre_translate(Vec2::new(x, y));
                if let Some(cx) = self.context.element_cx(node, layout, transform) {
                    cx.draw_image(scene);
                    cx.draw_drawn_image(scene);
                    #[cfg(feature = "svg")]
                    cx.draw_svg(scene);
                }
            }
        }
    }

    /// acrender: negative z-index descendants paint right after the stacking-context root's
    /// background and borders, below everything else the root draws itself (its replaced content,
    /// inline content and marker), not only below its children (CSS 2.1 Appendix E, step 3)
    pub(in crate::render) fn draw_negative_z_children(
        &self,
        scene: &mut Scene,
        parent_style_transform: Affine,
        clip_rect: Rect,
        own: OwnPaint,
    ) {
        self.draw_layers(scene, true, parent_style_transform, clip_rect, own);
    }

    /// acrender: the layers with z-index >= 0 (after the in-flow children's phases, `draw_flow`):
    /// positioned boxes and stacking contexts with z-index auto or 0 in tree order, then the
    /// positive z-index ones (CSS 2.1 Appendix E steps 8 and 9)
    pub(in crate::render) fn draw_children(
        &self,
        scene: &mut Scene,
        parent_style_transform: Affine,
        clip_rect: Rect,
        own: OwnPaint,
    ) {
        self.draw_layers(scene, false, parent_style_transform, clip_rect, own);
    }

    /// acrender: the layers of this stacking-context root with negative (or non-negative) z-index,
    /// in paint order, placed against `transform` (this element's, with its scroll applied), each
    /// inside the overflow clips between it and this root (`HoistedPaintChild::clips`).
    /// Consecutive layers under the same clips share their clip layers. A layer adopted from a
    /// containing block outside this element (`HoistedPaintChild::escapes_overflow_of`) leaves
    /// this element's own overflow clip (`own.clip`, inside which this is called) and culls
    /// against what is outside it. This element's overlay scrollbars follow the last layer it
    /// contains (the adopted ones may cover them), as a scroll container's scrollbar entry does
    /// for one that is not a stacking context. A layer entirely outside its clips or the cull
    /// rectangle is culled here, before it becomes a reference of the fragment being recorded (a
    /// row scrolled out of a scroller's view, which painted inside the scroller's fragment when it
    /// was not a layer).
    fn draw_layers(
        &self,
        scene: &mut Scene,
        negative: bool,
        transform: Affine,
        clip_rect: Rect,
        own: OwnPaint,
    ) {
        let Some(sc) = &self.node.stacking_context else {
            return;
        };
        let tree = self.node.tree();
        let entries = sc.layers(negative);
        let scrollbars_after = (!negative).then(|| {
            entries.iter().rposition(|child| {
                tree.get(child.node_id).is_some() && !child.escapes_overflow_of(tree, self.node.id)
            })
        });
        if scrollbars_after == Some(None) {
            self.draw_own_scrollbars(scene, own);
        }

        let layers = Layers {
            entries,
            transform,
            own,
            scrollbars_after: scrollbars_after.flatten(),
        };
        self.draw_entries(scene, &layers, (0..entries.len(), 0, 0), clip_rect);
    }

    /// acrender: the entries of `layers` in the range, in none of the first `inside` groups that begin
    /// at its first one (see `HoistedPaintChild::groups`), which are open, as are the first `clipped`
    /// of the clips of each
    fn draw_entries(
        &self,
        scene: &mut Scene,
        layers: &Layers<'_>,
        (range, inside, clipped): (Range<usize>, usize, usize),
        clip_rect: Rect,
    ) {
        let &Layers {
            entries,
            transform,
            own,
            ..
        } = layers;
        let tree = self.node.tree();
        let mut clips = LayerClips::default();
        let mut visible = clip_rect;
        let mut noted: Vec<NodeId> = Vec::new();
        let in_group = inside > 0;
        // (its scrollbars are above the groups)
        let shown = |scene: &mut Scene, entries: Range<usize>| {
            if !in_group && (layers.scrollbars_after).is_some_and(|last| entries.contains(&last)) {
                self.draw_own_scrollbars(scene, own);
            }
        };
        let mut index = range.start;
        while index < range.end {
            let child = &entries[index];
            let group = if index == range.start { inside } else { 0 };
            if let Some(&(span, len)) = child.groups.get(group) {
                clips.close(scene);
                visible = clip_rect;
                let end = (index + len as usize).min(range.end);
                let of = &entries[index..end];
                // what clips the whole group clips what its effects make of it
                let around = self.clips_around(span, of);
                for clip in around.iter().skip(clipped) {
                    visible =
                        visible.intersect(self.layer_clip_bounds(clip, transform, &mut noted));
                    clips.pushed += self.push_layer_clip(scene, clip, transform);
                }
                let cull = match self.context.scrollport_cull {
                    true => visible,
                    false => clip_rect,
                };
                let inner = (index..end, group + 1, around.len().max(clipped));
                acdom::with_stack(|| {
                    self.with_span_group(scene, (span, of), transform, cull, |scene, cull| {
                        self.draw_entries(scene, layers, inner, cull);
                    });
                });
                clips.close(scene);
                visible = clip_rect;
                shown(scene, index..end);
                index = end;
                continue;
            }
            if let Some(node) = tree.get(child.node_id) {
                let position = child.position(tree, self.node.id);
                let at = transform.pre_translate(kurbo::Vec2 {
                    x: position.x as f64 * self.scale,
                    y: position.y as f64 * self.scale,
                });
                match own.clip {
                    // (not out of an open group's layer, which is above this element's clip)
                    Some(shape) if !in_group && child.is_outside_clip_of(tree, self.node.id) => {
                        clips.close(scene);
                        visible = clip_rect;
                        if !self.layer_culled(node, at, own.cull) {
                            scene.pop_layer();
                            self.draw_layer(scene, child, node, at, own.cull);
                            layers::push_layer(scene, shape, 1.0, own.transform, None, None);
                        }
                    }
                    _ => {
                        let chain = child.clips(tree, self.node.id);
                        let chain =
                            Ref::map(chain, |chain| chain.get(clipped..).unwrap_or_default());
                        if *chain != *clips.chain {
                            clips.close(scene);
                            clips.chain.extend_from_slice(&chain);
                            visible = clip_rect;
                            for clip in chain.iter() {
                                visible = visible
                                    .intersect(self.layer_clip_bounds(clip, transform, &mut noted));
                            }
                        }
                        if !self.layer_culled(node, at, visible) {
                            if !std::mem::replace(&mut clips.is_open, true) {
                                for clip in chain.iter() {
                                    clips.pushed += self.push_layer_clip(scene, clip, transform);
                                }
                            }
                            drop(chain);
                            let cull = if self.context.scrollport_cull {
                                visible
                            } else {
                                clip_rect
                            };
                            self.draw_layer(scene, child, node, at, cull);
                        }
                    }
                }
            }
            if !in_group && layers.scrollbars_after == Some(index) {
                clips.close(scene);
                visible = clip_rect;
                shown(scene, index..index + 1);
            }
            index += 1;
        }
        clips.close(scene);
    }

    /// acrender: the clips around the inline span `span` that all of `entries`, what stacks in it, are
    /// cut by, outermost first
    fn clips_around(
        &self,
        span: NodeId,
        entries: &[acdom::HoistedPaintChild],
    ) -> Vec<acdom::LayerClip> {
        let tree = self.node.tree();
        let mut clips: Option<Vec<acdom::LayerClip>> = None;
        for entry in entries {
            let chain = entry.clips(tree, self.node.id);
            match &mut clips {
                Some(clips) => {
                    let same = clips.iter().zip(chain.iter()).take_while(|(a, b)| a == b);
                    let same = same.count();
                    clips.truncate(same);
                }
                None => clips = Some(chain.to_vec()),
            }
        }
        let mut clips = clips.unwrap_or_default();
        let around = |id: NodeId| {
            let up = |node: &NodeId| tree.get(*node).and_then(Node::containing_block);
            std::iter::successors(Some(span), up).any(|node| node == id)
        };
        let outer = clips.iter().take_while(|clip| around(clip.node_id)).count();
        clips.truncate(outer);
        clips
    }

    /// acrender: paints the group of the inline span `span` (`entries`, its entry and what stacks in
    /// it) with `paint`, which is given what of the screen it is for: with its opacity, blend mode,
    /// filters and backdrop filter, over the area the entries may paint (their ink: a span's
    /// lines grown by its glyphs, decorations, text shadows and the boxes its text is in, a box's
    /// ink overflow; see acdom `layout::ink`), placed against `transform` (this stacking-context
    /// root's, its scroll applied)
    fn with_span_group(
        &self,
        scene: &mut Scene,
        (span, entries): (NodeId, &[acdom::HoistedPaintChild]),
        transform: Affine,
        clip_rect: Rect,
        paint: impl FnOnce(&mut Scene, Rect),
    ) {
        let tree = self.node.tree();
        let scale = self.scale;
        let node = tree.get(span);
        let style = node.and_then(|node| node.style());
        let filter = style.and_then(|style| {
            let filter = style.groups.filter();
            convert_filters(style, filter, scale).map(Arc::new)
        });
        let blend = node.and_then(|node| node.blend_mode());
        let stored = self.context.dom.viewport().scale_f64();
        // acrender: a fragment being recorded depends on the ink it bounds the layer by
        if let Some(builder) = self.context.recording.borrow_mut().last_mut() {
            builder.inks.extend(entries.iter().filter_map(|entry| {
                match entry.inline_root {
                    Some(root) => tree
                        .get(root)
                        .map(|root| crate::cache::InkDep::of_span(root, entry.node_id)),
                    None => tree.get(entry.node_id).map(crate::cache::InkDep::of_box),
                }
            }));
        }
        let ink = entries
            .iter()
            .filter_map(|entry| entry.ink_area(tree, self.node.id, stored))
            .map(|a| Rect::new(a.left as f64, a.top as f64, a.right as f64, a.bottom as f64))
            .reduce(|a, b| a.union(b))
            .unwrap_or(Rect::ZERO)
            .scale_from_origin(scale);
        // the box of the span's effects, from the origin of `placed`
        let own = (entries.iter()).find(|e| e.node_id == span && e.inline_root.is_some());
        let bounds = node.and_then(|node| node.inline_bounds());
        let (placed, border_box) = match own.zip(bounds) {
            Some((entry, bounds)) => {
                let root = entry.position(tree, self.node.id);
                let from = bounds.origin().to_vec2() + Vec2::new(root.x.into(), root.y.into());
                let size = bounds.size() * scale;
                (transform.pre_translate(from * scale), size.to_rect())
            }
            None => (transform, Rect::ZERO),
        };
        let refers = |node: &&Node| own.is_some() && node.style().is_some();
        let (svg_effects, svg_backdrop) = (node.filter(refers)).map_or((None, None), |node| {
            let ink = transform.transform_rect_bbox(ink);
            self.context.svg_effects(node, placed, ink)
        });
        let layers::Ordered {
            clips: svg_clips,
            masks: svg_masks,
            filter: svg_effects,
        } = layers::ordered(svg_effects);
        // what the span is clipped by comes before how it blends, as for a box
        let mut own_cx = (node.filter(|_| own.is_some())).and_then(|node| {
            self.context
                .element_cx(node, taffy::Layout::new(), transform)
        });
        let clip_path = own_cx.as_ref().and_then(|cx| cx.clip_path_shape());
        let is_masked = own_cx.as_ref().is_some_and(|cx| cx.has_css_mask());
        let is_cut = clip_path.is_some() || svg_clips.is_some() || is_masked;
        let backdrop = style
            .filter(|_| own.is_some())
            .and_then(|style| convert_filters(style, style.groups.backdrop_filter(), scale))
            .map(|filter| Backdrop::Effects(Arc::new(filter)))
            .or(svg_backdrop.map(Backdrop::Svg));
        // (a group with none of these keeps what is in it from blending with what is not)
        let opacity = match style.map_or(1.0, |style| style.groups.opacity().0) {
            1.0 if filter.is_none() && blend.is_none() => ALMOST_OPAQUE,
            opacity => opacity,
        };
        let around = filter.as_ref().map_or(Rect::ZERO, |f| f.expansion());
        let reach = Reach::of(around, transform).and(
            svg_effects
                .as_ref()
                .map_or(Reach::default(), layers::reach_of),
        );
        let to_screen = self.context.screen_transform(Affine::IDENTITY);
        let clip_rect = reach.seen_in(clip_rect, to_screen);
        let ink = match backdrop.is_some() {
            true => ink.union((transform.inverse() * placed).transform_rect_bbox(border_box)),
            false => ink,
        };
        let device = Rect::new(
            ink.x0 + around.x0,
            ink.y0 + around.y0,
            ink.x1 + around.x1,
            ink.y1 + around.y1,
        );
        let device = match &svg_effects {
            Some(effects) => layers::area_with(effects, transform, device),
            None => device,
        };
        let (blend_around, blend) = match is_cut {
            true => (blend, BlendMode::default()),
            false => (None, blend.unwrap_or_default()),
        };
        let own_layers = match svg_effects.as_ref().is_some_and(layers::are_recorded) {
            true => 0,
            false => scene.commands.len(),
        };
        let reach_around = self
            .context
            .reach
            .replace(self.context.reach.get().and(reach));
        let masked = own.filter(|_| is_masked).map(|entry| Masked {
            elements: svg_masks.as_ref(),
            area: device.to_path(0.1),
            pieces: Some(self.mask_pieces_of(entry, transform)),
        });
        let rule = Fill::NonZero;
        if let Some(blend) = blend_around {
            scene.push_layer(rule, blend, 1.0, transform, &device, None, None);
        }
        layers::maybe_with_svg_effects(scene, svg_clips.as_ref(), |scene| {
            layers::maybe_clipped(scene, clip_path.as_ref(), placed, |scene| {
                let paint = |scene: &mut Scene| {
                    scene.push_layer(rule, blend, opacity, transform, &device, filter, None);
                    layers::maybe_with_svg_effects(scene, svg_effects.as_ref(), |scene| {
                        let Some(backdrop) = &backdrop else {
                            return paint(scene, clip_rect);
                        };
                        let own = layers::open_after(&scene.commands[own_layers..]);
                        let shape = LayerShape {
                            own,
                            ..LayerShape::default()
                        };
                        backdrop.draw(scene, placed, border_box.to_path(0.1), shape);
                        layers::push_backdrop_root(scene, Fill::NonZero, transform, &ink);
                        paint(scene, clip_rect);
                        scene.pop_layer();
                    });
                    scene.pop_layer();
                };
                match (&mut own_cx, &masked) {
                    (Some(cx), Some(_)) => {
                        cx.with_css_mask(scene, masked.as_ref(), |_, scene| paint(scene));
                    }
                    _ => paint(scene),
                }
            });
        });
        if blend_around.is_some() {
            scene.pop_layer();
        }
        self.context.reach.set(reach_around);
    }

    /// acrender: the pieces of the inline span of `entry` that its mask is painted on; `transform` is
    /// this stacking-context root's
    fn mask_pieces_of(
        &self,
        entry: &acdom::HoistedPaintChild,
        transform: Affine,
    ) -> Vec<crate::text::InlinePiece> {
        let doc = self.context.dom;
        let root = entry.inline_root.and_then(|root| doc.get_node(root));
        let Some((root, text)) =
            root.and_then(|root| Some((root, root.element_data()?.inline_layout_data.as_deref()?)))
        else {
            return Vec::new();
        };
        let at = entry.position(self.node.tree(), self.node.id);
        let origin = root.text_origin();
        let to_text = Vec2::new(f64::from(at.x) + origin.x, f64::from(at.y) + origin.y);
        let at = transform.pre_translate(to_text * self.scale);
        let at = at * text.line_space().transform(self.scale);
        crate::text::mask_pieces((&text.layout, at, root.id), self.context, entry.node_id)
    }

    /// acrender: this element's overlay scrollbars, unscrolled and outside its overflow clip (left
    /// and pushed again: `draw_layers` runs inside it)
    fn draw_own_scrollbars(&self, scene: &mut Scene, own: OwnPaint) {
        #[cfg(feature = "scrollbars")]
        {
            if let Some(shape) = own.clip {
                scene.pop_layer();
                self.draw_scrollbars(scene, own.transform);
                layers::push_layer(scene, shape, 1.0, own.transform, None, None);
            } else {
                self.draw_scrollbars(scene, own.transform);
            }
        }
        #[cfg(not(feature = "scrollbars"))]
        let _ = (scene, own);
    }

    /// acrender: one entry of `draw_layers`: the layer's box, or a scroll container's overlay
    /// scrollbars (unscrolled, at its border box; a fragment being recorded depends on their
    /// opacity through the container's dependency)
    fn draw_layer(
        &self,
        scene: &mut Scene,
        child: &acdom::HoistedPaintChild,
        node: &Node,
        at: Affine,
        cull: Rect,
    ) {
        // acrender: a positioned inline span draws its part of its inline root's lines, which the
        // fragment being recorded depends on as well as on the span
        if let Some(root) = child
            .inline_root
            .and_then(|id| self.context.dom.get_node(id))
        {
            if let Some(builder) = self.context.recording.borrow_mut().last_mut() {
                builder.visit(self.context.dom, root, None);
                builder.visit(self.context.dom, node, None);
            }
            if let Some(cx) = self.context.element_cx(root, *root.final_layout(), at) {
                cx.draw_span_layer(scene, child.node_id);
            }
            return;
        }
        if !child.scrollbars {
            self.render_node(scene, child.node_id, at, cull, Phase::All);
            return;
        }
        #[cfg(feature = "scrollbars")]
        {
            if let Some(builder) = self.context.recording.borrow_mut().last_mut() {
                builder.visit(self.context.dom, node, None);
            }
            let location = node.final_layout().location;
            let transform = at
                * Affine::translate(Vec2::new(location.x as f64, location.y as f64) * self.scale);
            if let Some(cx) = self
                .context
                .element_cx(node, *node.final_layout(), transform)
            {
                cx.draw_scrollbars(scene, transform);
            }
        }
        #[cfg(not(feature = "scrollbars"))]
        let _ = (scene, node, at, cull);
    }

    /// acrender: the screen bounds of the padding box of `clip.node_id` (what its overflow clip
    /// leaves visible); a fragment being recorded depends on that box (noted once per box)
    fn layer_clip_bounds(
        &self,
        clip: &acdom::LayerClip,
        transform: Affine,
        noted: &mut Vec<NodeId>,
    ) -> Rect {
        let dom = self.context.dom;
        let Some(node) = dom.get_node(clip.node_id) else {
            return Rect::ZERO;
        };
        if !noted.contains(&clip.node_id) {
            noted.push(clip.node_id);
            if let Some(builder) = self.context.recording.borrow_mut().last_mut() {
                builder.visit(dom, node, None);
            }
        }
        let layout = node.final_layout();
        let scale = self.scale;
        let padding_box = Rect::new(
            layout.border.left as f64 * scale,
            layout.border.top as f64 * scale,
            (layout.size.width - layout.border.right) as f64 * scale,
            (layout.size.height - layout.border.bottom) as f64 * scale,
        );
        let shown = match (clip.cut_to, clip.overflow) {
            (Some(cut), false) => cut.scale_from_origin(scale),
            (Some(cut), true) => cut.scale_from_origin(scale).intersect(padding_box),
            (None, _) => padding_box,
        };
        let at = transform.pre_translate(kurbo::Vec2 {
            x: clip.offset.x as f64 * scale,
            y: clip.offset.y as f64 * scale,
        });
        self.context.screen_transform(at).transform_rect_bbox(shown)
    }

    /// acrender: whether the layer `node`, placed with `transform` (its parent's, before its own
    /// location), lies entirely outside `visible` (screen space); a fragment being recorded notes
    /// it as culled with its ink overflow, as `render_element` notes a culled element
    fn layer_culled(&self, node: &Node, transform: Affine, visible: Rect) -> bool {
        // acrender: a positioned inline span has no box to cull by (it draws in its root's lines)
        if node.is_layered_inline() {
            return false;
        }
        // acrender: nor is a box in the space of another one where it is laid out: that one answers
        // for it
        if node.space_of_other().is_some() {
            return false;
        }
        let layout = node.final_layout();
        let scale = self.scale;
        let border_box = match node.space() {
            Some(_) => Rect::ZERO,
            None => Rect::new(
                0.0,
                0.0,
                layout.size.width as f64 * scale,
                layout.size.height as f64 * scale,
            ),
        };
        let overflow = match node.space() {
            Some(space) => space.ink().unwrap_or_default(),
            None => node.seen_ink(),
        };
        let local = transform
            * Affine::translate(
                Vec2::new(layout.location.x as f64, layout.location.y as f64) * scale,
            )
            * node.transform().as_deref().copied().unwrap_or_default();
        let bbox = self
            .context
            .screen_transform(local)
            .transform_rect_bbox(overflow.union(border_box));
        let culled = bbox.x1 < visible.x0
            || bbox.x0 > visible.x1
            || bbox.y1 < visible.y0
            || bbox.y0 > visible.y1;
        if culled && let Some(builder) = self.context.recording.borrow_mut().last_mut() {
            builder.visit(self.context.dom, node, None);
            builder.painted(Some(overflow), Rect::ZERO);
        }
        culled
    }

    /// acrender: clip to the padding box of `clip.node_id` (its corners included), as its own
    /// overflow clip does (render/element/tree.rs); `layer_clip_bounds` noted the box as a
    /// dependency. How many layers it pushed.
    fn push_layer_clip(
        &self,
        scene: &mut Scene,
        clip: &acdom::LayerClip,
        transform: Affine,
    ) -> usize {
        let dom = self.context.dom;
        let Some((node, style)) = dom
            .get_node(clip.node_id)
            .and_then(|node| Some((node, node.style()?)))
        else {
            return 0;
        };
        let frame = create_css_rect(style, node.final_layout(), self.scale);
        let at = transform.pre_translate(kurbo::Vec2 {
            x: clip.offset.x as f64 * self.scale,
            y: clip.offset.y as f64 * self.scale,
        });
        if let Some(cut) = clip.cut_to {
            let cut = cut.scale_from_origin(self.scale);
            layers::push_layer(scene, &cut, 1.0, at, None, None);
        }
        if clip.overflow {
            layers::push_layer(scene, &frame.padding_box_path(), 1.0, at, None, None);
        }
        usize::from(clip.cut_to.is_some()) + usize::from(clip.overflow)
    }

    /// acrender: what is in an inline `<svg>`, which is made for its content box, in CSS px. It is
    /// drawn relative to the element and appended, so that it is the same wherever a fragment of it is
    /// placed, but not with boxes of CSS in it: a fragment being recorded notes where in it they go.
    /// `clip_rect` is what they are culled against
    #[cfg(feature = "svg")]
    pub(in crate::render) fn draw_svg_items(&self, scene: &mut Scene, clip_rect: Rect) {
        let Some(inline) = self.svg.and_then(|svg| svg.as_inline()) else {
            return;
        };
        let inner = self.svg_tree_place();
        let boxes = SvgBoxes {
            cx: self,
            clip_rect,
        };
        if inline.tree.holds_boxes() {
            let at = self.transform * inner;
            crate::svg_tree::draw(scene, &inline.tree, at, Some(&boxes), &self.context.again);
            return;
        }
        let mut local = Scene::new();
        crate::svg_tree::draw(
            &mut local,
            &inline.tree,
            inner,
            Some(&boxes),
            &self.context.again,
        );
        scene.append_scene(local, self.transform);
    }

    /// acrender: from the CSS px of the content box to the element
    #[cfg(feature = "svg")]
    fn svg_tree_place(&self) -> Affine {
        let origin = self.frame.content_box.origin().to_vec2();
        Affine::translate(origin) * Affine::scale(self.scale)
    }

    /// acrender: whether what is in an inline `<svg>` stays in its padding box, so that clipping it to
    /// that changes nothing: most icons do, and a layer costs, and keeps what is in it from blending
    /// with what is behind the `<svg>`
    #[cfg(feature = "svg")]
    pub(in crate::render) fn svg_fits(&self) -> bool {
        let Some(inline) = self.svg.and_then(|svg| svg.as_inline()) else {
            return false;
        };
        let boxes = SvgBoxes {
            cx: self,
            clip_rect: Rect::ZERO,
        };
        let ink = crate::svg_tree::ink(&inline.tree, Some(&boxes));
        // a hair past it is rounding
        let hair = 1e-3 * self.scale;
        let room = self.frame.padding_box.inflate(hair, hair);
        ink.is_none_or(|ink| {
            let ink = self.svg_tree_place().transform_rect_bbox(ink);
            !self.frame.has_border_radius() && room.contains_rect(ink)
        })
    }

    /// acrender: how many device px a CSS px of an image it shows is
    pub(in crate::render) fn scale_of_images(&self) -> f64 {
        self.scale * f64::from(self.style.effective_zoom())
    }

    /// acrender: whether the images it shows are for a dark color scheme: its own, or what the system
    /// prefers when it says none (Chrome 159)
    #[cfg(feature = "svg")]
    pub(in crate::render) fn images_are_dark(&self) -> bool {
        let prefers =
            self.context.dom.viewport().color_scheme == acdom::traits::shell::ColorScheme::Dark;
        match self.style.groups.color_scheme() {
            acdom::acss::values::ui::ColorScheme::Normal => prefers,
            scheme => scheme.is_dark(prefers),
        }
    }

    /// acrender: an SVG image in the content box
    #[cfg(feature = "svg")]
    pub(in crate::render) fn draw_svg(&self, scene: &mut impl PaintScene) {
        let Some(svg) = self
            .svg
            .filter(|svg| svg.as_document().is_some() && self.shows_its_image())
        else {
            return;
        };
        let zoom = self.style.effective_zoom();
        let Some(layout) = self.context.dom.physical_unrounded_layout(self.node.id) else {
            return;
        };
        // the box in CSS px as laid out, for which the image is made, and in whole device px, which
        // it is stretched to: rounding does not change its ratio
        let edges = layout.border + layout.padding;
        let px = layout.size - edges.sum_axes();
        let content = self.frame.content_box;
        let device = taffy::Size {
            width: content.width() as f32,
            height: content.height() as f32,
        };
        if !(px.width > 0.0 && px.height > 0.0) {
            return;
        }
        let density = (self.element.shown_image()).map_or(1.0, |(_, density)| density as f32);
        let (width, height) = svg.dense_size_in((px.width / zoom, px.height / zoom), density);
        let natural = taffy::Size { width, height }.map(|side| side * zoom);
        let sized = svg.intrinsic_width().and(svg.intrinsic_height()).is_some();
        let part = sized.then(|| self.shown_part(natural, zoom)).flatten();
        let object = part.map_or(natural, |part| part.size);
        let fitted = compute_object_fit(px, object, *self.style.groups.object_fit());
        let size = taffy::Size {
            width: fitted.width * device.width / px.width,
            height: fitted.height * device.height / px.height,
        };
        let mut at = self.object_position(device, size);
        let (mut size, mut fitted) = (size, fitted);
        if let Some(part) = part {
            fitted = part.whole(natural, fitted, (0.0, 0.0)).0;
            let whole = taffy::Size {
                width: fitted.width * device.width / px.width,
                height: fitted.height * device.height / px.height,
            };
            at = part.whole(natural, size, at).1;
            size = whole;
        }
        let (x_offset, y_offset) = at;
        let shown = ShownSvg {
            size: (size.width, size.height),
            px: (fitted.width / zoom, fitted.height / zoom),
            dark: self.images_are_dark(),
            fitted: false,
        };
        let inner = Affine::translate(
            content.origin().to_vec2() + Vec2::new(x_offset.into(), y_offset.into()),
        );
        self.with_replaced_content_clip(scene, device, size, x_offset, y_offset, |scene| {
            let mut local = Scene::new();
            draw_svg_image(&mut local, svg, shown, inner, &self.context.again);
            scene.append_scene(local, self.transform);
        });
    }

    /// acrender: the part of a picture as large as `natural` that `object-view-box` has the box
    /// show, a CSS px of the picture being `px` of these
    pub(in crate::render) fn shown_part(
        &self,
        natural: taffy::Size<f32>,
        px: f32,
    ) -> Option<ShownPart> {
        let (width, height) = (natural.width / px, natural.height / px);
        let part = acdom::css_paths::object_view_box(&self.style, width.into(), height.into())?;
        Some(ShownPart {
            origin: (part.x0 as f32 * px, part.y0 as f32 * px),
            size: taffy::Size {
                width: part.width() as f32 * px,
                height: part.height() as f32 * px,
            },
        })
    }

    /// acrender: how large the picture that is as large as `natural` is drawn in a content box of
    /// `container` (device px), and where it starts in it, by `object-fit`, `object-position` and
    /// `object-view-box`; a CSS px of the picture is `px` of `natural`
    pub(in crate::render) fn place_of_object(
        &self,
        container: taffy::Size<f32>,
        natural: taffy::Size<f32>,
        px: f32,
    ) -> (taffy::Size<f32>, (f32, f32)) {
        let part = self.shown_part(natural, px);
        let object = part.map_or(natural, |part| part.size);
        let size = compute_object_fit(container, object, *self.style.groups.object_fit());
        let at = self.object_position(container, size);
        part.map_or((size, at), |part| part.whole(natural, size, at))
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
        // acrender: a hair past it is rounding, not worth a clip
        const HAIR: f32 = 0.01;
        let overflows = x_offset < -HAIR
            || y_offset < -HAIR
            || x_offset + paint_size.width > container_size.width + HAIR
            || y_offset + paint_size.height > container_size.height + HAIR;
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

    /// acrender: the icon of an `<img>` whose picture could not be had, and the frame around the place it
    /// keeps, as in Chrome; its text is its inline content
    pub(in crate::render) fn draw_missing_image(&self, scene: &mut impl PaintScene) {
        let Some(missing) = self.element.missing_image() else {
            return;
        };
        let text = matches!(missing, MissingImage::Text(_));
        // one without a source is a place a script fills later
        let asks = self.element.attr(local_name!("src")).is_some();
        let area = self.frame.content_box;
        let px = self.scale * f64::from(self.style.effective_zoom());
        if area.width() < px || area.height() < px {
            return;
        }
        // a place that has no room for the icon in its frame stays empty
        let is_place = !text && (!asks || acdom::has_both_sides(&self.style));
        let framed = is_place && (!asks || area.width().min(area.height()) > 17.5 * px);
        if (is_place || missing == MissingImage::Nothing) && !framed {
            return;
        }
        let inset = if framed { 2.0 * px } else { 0.0 };
        let side = MissingImage::ICON * px;
        let left = match *self.style.groups.direction() {
            Direction::Rtl => area.x1 - inset - side,
            _ => area.x0 + inset,
        };
        let clip = self.frame.content_box_path();
        scene.push_clip_layer(Fill::NonZero, self.transform, &clip);
        if framed {
            let line = kurbo::Stroke::new(px);
            let silver = Color::from_rgb8(0xc0, 0xc0, 0xc0);
            scene.stroke(&line, self.transform, silver, None, &area.inset(-px / 2.0));
        }
        let at = self
            .transform
            .pre_translate(Vec2::new(left, area.y0 + inset))
            .pre_scale(px * 16.0 / 14.0)
            .pre_translate(Vec2::new(-1.0, -1.0));
        if text || asks {
            draw_broken_picture(scene, at);
        }
        scene.pop_layer();
    }

    pub(in crate::render) fn draw_image(&self, scene: &mut impl PaintScene) {
        if let Some((acdom::node::ImageData::Raster(image), density)) = self.element.shown_image()
            && self.shows_its_image()
        {
            let image = image.oriented(&self.style);
            let width = self.frame.content_box.width() as u32;
            let height = self.frame.content_box.height() as u32;
            let x = self.frame.content_box.origin().x;
            let y = self.frame.content_box.origin().y;

            let quality = to_image_quality(*self.style.groups.image_rendering());

            let container_size = taffy::Size {
                width: width as f32,
                height: height as f32,
            };
            // acrender: in device px, as the box is
            let zoom = self.scale * f64::from(self.style.effective_zoom());
            let to_device = zoom / density;
            let object_size = taffy::Size {
                width: (f64::from(image.width) * to_device) as f32,
                height: (f64::from(image.height) * to_device) as f32,
            };
            let (paint_size, (x_offset, y_offset)) =
                self.place_of_object(container_size, object_size, zoom as f32);
            let x = x + x_offset as f64;
            let y = y + y_offset as f64;

            let x_scale = f64::from(paint_size.width) / f64::from(image.width);
            let y_scale = f64::from(paint_size.height) / f64::from(image.height);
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

    /// acrender: whether the picture it was given to show is what it shows: a `<video>` has a poster
    fn shows_its_image(&self) -> bool {
        let id = self.node.id;
        !self
            .node
            .data
            .is_element_with_tag_name(&local_name!("video"))
            || self.context.dom.shows_poster(id)
    }

    /// acrender: a 2D canvas: its picture (in bitmap pixels, `width` x `height` attributes) fitted into the
    /// content box like an image, in a layer of its own (clearRect / destination-* only touch the canvas);
    /// a <video>'s, an <iframe>'s and an <embed>'s picture the same way
    pub(in crate::render) fn draw_canvas_picture(&self, scene: &mut impl PaintScene) {
        let video = self
            .node
            .data
            .is_element_with_tag_name(&local_name!("video"));
        // acrender: an <embed> that shows a document (the PDF viewer), and an <object> while it shows one, have a
        // picture as an <iframe> does
        let iframe = self.node.element_data().is_some_and(|e| {
            e.name.local == local_name!("iframe")
                || e.name.local == local_name!("embed")
                || (e.name.local == local_name!("object") && e.shows_document)
        });
        if !video
            && !iframe
            && !self
                .node
                .data
                .is_element_with_tag_name(&local_name!("canvas"))
        {
            return;
        }
        let dom = &self.context.dom;
        if video && (dom.shows_poster(self.node.id) || dom.waits_for_poster(self.node.id)) {
            return;
        }
        let Some(picture) = self.context.dom.canvas_picture(self.node.id) else {
            return;
        };
        let attr = |name, default: f32| {
            self.node
                .attr(name)
                .and_then(acdom::parse_non_negative_integer)
                .map_or(default, |v| v as f32)
        };
        // acrender: (the frame's boxes are in device pixels, so at scale 2 the picture of a document
        // that is all over its box is half the box's numbers)
        let content = taffy::Size {
            width: (self.frame.content_box.width() / self.scale) as f32,
            height: (self.frame.content_box.height() / self.scale) as f32,
        };
        let place = iframe.then(|| dom.place_of_frame(self.node.id)).flatten();
        // acrender: a <video>'s picture is its current frame, in the frame's pixels
        let object_size = match self.context.dom.video_size(self.node.id) {
            Some((width, height)) if video => taffy::Size { width, height },
            _ if video => return,
            // acrender: an <iframe>'s picture is its document, in CSS pixels
            _ if iframe => taffy::Size {
                width: place.map_or(content.width, |place| place.width() as f32),
                height: place.map_or(content.height, |place| place.height() as f32),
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
        // acrender: object-fit and object-position do not move an <iframe>'s document: Chrome draws it
        // over the whole content box whatever they say
        let (paint_size, (x_offset, y_offset)) = if let Some(place) = place {
            let scale = self.scale as f32;
            let at = (place.x0 as f32 * scale, place.y0 as f32 * scale);
            (object_size.map(|side| side * scale), at)
        } else if iframe {
            (container_size, (0.0, 0.0))
        } else {
            // (a pixel of it is a CSS px)
            let px = self.scale_of_images() as f32;
            self.place_of_object(container_size, object_size.map(|side| side * px), px)
        };
        let x = self.frame.content_box.origin().x + x_offset as f64;
        let y = self.frame.content_box.origin().y + y_offset as f64;
        let (across, down) = (
            f64::from(paint_size.width / object_size.width),
            f64::from(paint_size.height / object_size.height),
        );
        let transform = self
            .transform
            .pre_translate(Vec2 { x, y })
            .pre_scale_non_uniform(across, down);
        let bitmap = Rect::new(
            0.0,
            0.0,
            object_size.width.into(),
            object_size.height.into(),
        );
        let mut picture = (**picture).clone();
        let quality = to_image_quality(*self.style.groups.image_rendering());
        if quality == peniko::ImageQuality::Low && !iframe && across.max(down) > 1.0 {
            show_pixels(&mut picture);
        }
        self.with_replaced_content_clip(
            scene,
            container_size,
            paint_size,
            x_offset,
            y_offset,
            |scene| {
                scene.push_layer(
                    Fill::NonZero,
                    peniko::Mix::Normal,
                    1.0,
                    transform,
                    &bitmap,
                    None,
                    None,
                );
                scene.append_scene(picture, transform);
                scene.pop_layer();
            },
        );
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

            #[cfg_attr(not(feature = "svg"), expect(unused_mut))]
            let mut painter =
                DocumentPainter::new(&sub_doc, scale, width, height, initial_x, initial_y);
            #[cfg(feature = "svg")]
            {
                painter.again = self.context.again.clone();
            }
            painter.paint_scene(scene);
        }
    }
}

/// acrender: what `draw_layers` paints: the entries of a stacking context, placed against
/// `transform`, of which the one at `scrollbars_after` is the last below its scrollbars
struct Layers<'s> {
    entries: &'s [acdom::HoistedPaintChild],
    transform: Affine,
    own: OwnPaint<'s>,
    scrollbars_after: Option<usize>,
}

/// acrender: the clip layers `draw_layers` has pushed for the current run of layers (the overflow
/// clips they share)
#[derive(Default)]
struct LayerClips {
    /// The clips of the last entry, painted or culled
    chain: Vec<acdom::LayerClip>,
    /// Whether their layers are open (an entry that is culled opens none)
    is_open: bool,
    pushed: usize,
}

impl LayerClips {
    fn close(&mut self, scene: &mut Scene) {
        for _ in 0..self.pushed {
            scene.pop_layer();
        }
        self.pushed = 0;
        self.is_open = false;
        self.chain.clear();
    }
}

/// acrender: a torn picture, 16 by 16: a sheet with a folded corner, a hill under a sky, and the tear
fn draw_broken_picture(scene: &mut impl PaintScene, at: Affine) {
    let mut fill = |svg: &str, color: Color| {
        if let Ok(path) = BezPath::from_svg(svg) {
            scene.fill(Fill::EvenOdd, at, color, None, &path);
        }
    };
    let rgb = Color::from_rgb8;
    fill("M1 1H11.5L15 4.5V9.2L8.2 15H1Z", rgb(0xc9, 0xdb, 0xf7));
    fill(
        "M2 14V12.6C3.4 9.6 6.6 8.8 9.4 11L10.6 12L8.2 14Z",
        rgb(0x5a, 0xa8, 0x3c),
    );
    fill(
        "M3.4 6.6A1.4 1.4 0 0 1 4.6 4.6A1.9 1.9 0 0 1 8 4.9A1.1 1.1 0 0 1 8.2 7H3.8Z",
        rgb(0xff, 0xff, 0xff),
    );
    fill("M11 1.4V5H14.6Z", rgb(0xff, 0xff, 0xff));
    fill(
        "M1 1H11.5L15 4.5V9.2L14 10V5.5H10.5V2H2V14H9.4L8.2 15H1Z M11.5 2.4V4.5H13.6Z M15 11.6V15H11Z",
        rgb(0x9a, 0x9a, 0x9a),
    );
}
