use super::ElementCx;
use crate::color::{Color, contrast_ratio};
use crate::values;
use acde_scene::PaintScene;
use acdom::acss::properties::keywords::Appearance;
use acdom::local_name;
use acdom::node::{Gauge, GaugeRegion};
use kurbo::{Affine, BezPath, Cap, Circle, Join, Point, Rect, RoundedRect, Stroke};
use peniko::Fill;

impl ElementCx<'_, '_> {
    // acrender: checkboxes, radio buttons and range inputs are drawn in the text colour (stylo's servo build has no
    // `accent-color`)
    fn accent_color(&self, disabled: bool) -> Color {
        if disabled {
            return Color::from_rgba8(209, 209, 209, 255);
        }
        values::current_color(&self.style)
    }

    /// Whether the control draws its native widget: not `appearance: none` (read from acss;
    /// blitz-dom's `Node::has_native_appearance` reads Stylo)
    fn has_native_appearance(&self) -> bool {
        !matches!(self.style.groups.appearance(), Appearance::None)
    }

    pub(super) fn draw_input(&self, scene: &mut impl PaintScene) {
        if self.element.name.local != local_name!("input") {
            return;
        }
        if let Some([r, g, b]) = self.element.color_input_value() {
            let color = Color::from_rgb8(r, g, b);
            return draw_color_swatch(
                scene,
                self.frame.content_box,
                self.transform,
                color,
                self.scale,
            );
        }
        // acrender: `appearance: none` draws no widget, the element's own boxes show
        if !self.has_native_appearance() {
            return;
        }
        let disabled = self.node.attr(local_name!("disabled")).is_some();
        let accent_color = self.accent_color(disabled);
        // acrender: a range input is a track, its filled part and a thumb
        if let Some(fraction) = self.element.range_input_fraction() {
            let content = self.frame.content_box;
            draw_range(
                scene,
                fraction,
                content,
                self.transform,
                accent_color,
                self.scale,
            );
            return;
        }
        let Some(checked) = self.element.checkbox_input_checked() else {
            return;
        };

        let type_attr = self.node.attr(local_name!("type"));
        let border_color = if disabled {
            accent_color
        } else {
            values::current_color(&self.style)
        };
        let mark_color = if contrast_ratio(accent_color, Color::WHITE) < 3.0 {
            Color::from_rgb8(26, 26, 26)
        } else {
            Color::WHITE
        };

        // acrender: the widget fills its border box (Chrome's 13px theme box), a 16-unit square;
        // its edge is one CSS pixel
        let width = self.frame.border_box.width();
        let height = self.frame.border_box.height();
        let unit = width.min(height) / 16.0;
        let line = self.scale;
        let frame = self.frame.border_box.to_rounded_rect(2.0 * self.scale);

        match type_attr {
            Some(t) if t.eq_ignore_ascii_case("checkbox") => {
                let colors = [accent_color, mark_color, border_color];
                draw_checkbox(scene, checked, frame, self.transform, colors, unit, line);
            }
            Some(t) if t.eq_ignore_ascii_case("radio") => {
                let center = frame.center();
                let radius = 8.0 * unit;
                draw_radio_button(
                    scene,
                    checked,
                    center,
                    radius,
                    self.transform,
                    accent_color,
                    line,
                );
            }
            _ => {}
        }
    }

    // acrender: a <progress> / <meter> is a bar half its content box high, centred and with round ends; the part up
    // to its position is filled (https://html.spec.whatwg.org/#the-progress-element-2,
    // https://html.spec.whatwg.org/#the-meter-element-2). Chrome's light colours: the progress value in its default
    // accent with a half-transparent grey edge over the whole bar, the meter value in its region's colour inside an
    // opaque grey edge. An indeterminate progress bar is its empty track (Chrome animates a moving segment)
    pub(super) fn draw_gauge(&self, scene: &mut impl PaintScene) {
        let Some(gauge) = self.element.gauge() else {
            return;
        };
        if !self.has_native_appearance() {
            return;
        }
        let (fraction, value, edge) = match gauge {
            Gauge::Progress(fraction) => (
                fraction,
                Color::from_rgb8(0, 117, 255),
                Color::from_rgba8(118, 118, 118, 128),
            ),
            Gauge::Meter(fraction, region) => {
                let value = match region {
                    GaugeRegion::Optimum => Color::from_rgb8(16, 124, 16),
                    GaugeRegion::Suboptimal => Color::from_rgb8(255, 185, 0),
                    GaugeRegion::EvenLessGood => Color::from_rgb8(216, 59, 1),
                };
                (Some(fraction), value, Color::from_rgb8(203, 203, 203))
            }
        };
        let content = self.frame.content_box;
        let height = content.height() / 2.0;
        if content.width() <= 0.0 || height <= 0.0 {
            return;
        }
        let top = content.center().y - height / 2.0;
        let bar = Rect::new(content.x0, top, content.x1, top + height);
        let radius = (height / 2.0).min(bar.width() / 2.0);
        let track = bar.to_rounded_rect(radius);
        scene.fill(
            Fill::NonZero,
            self.transform,
            Color::from_rgb8(239, 239, 239),
            None,
            &track,
        );
        if let Some(fraction) = fraction.filter(|fraction| *fraction > 0.0) {
            let done = Rect::new(
                bar.x0,
                bar.y0,
                bar.x0 + bar.width() * fraction.min(1.0),
                bar.y1,
            );
            scene.push_clip_layer(Fill::NonZero, self.transform, &track);
            scene.fill(Fill::NonZero, self.transform, value, None, &done);
            scene.pop_layer();
        }
        let line = self.scale.min(height / 2.0);
        let outline = bar
            .inset(-line / 2.0)
            .to_rounded_rect((radius - line / 2.0).max(0.0));
        scene.stroke(&Stroke::new(line), self.transform, edge, None, &outline);
    }
}

fn draw_color_swatch(
    scene: &mut impl PaintScene,
    content: kurbo::Rect,
    transform: Affine,
    color: Color,
    scale: f64,
) {
    let swatch = content.inset((-2.0 * scale, -4.0 * scale));
    if swatch.width() <= 0.0 || swatch.height() <= 0.0 {
        return;
    }
    scene.fill(Fill::NonZero, transform, color, None, &swatch);
    let edge = swatch.inset(-0.5 * scale);
    scene.stroke(
        &Stroke::new(scale),
        transform,
        Color::from_rgb8(0x77, 0x77, 0x77),
        None,
        &edge,
    );
}

fn draw_range(
    scene: &mut impl PaintScene,
    fraction: f64,
    content: kurbo::Rect,
    transform: Affine,
    accent: Color,
    scale: f64,
) {
    let radius = (8.0 * scale).min(content.height() / 2.0).max(1.0);
    let track = (4.0 * scale).min(content.height()).max(1.0);
    let cy = content.center().y;
    let left = content.x0 + radius;
    let right = (content.x1 - radius).max(left);
    let x = left + (right - left) * fraction.clamp(0.0, 1.0);
    let rail = RoundedRect::new(
        content.x0,
        cy - track / 2.0,
        content.x1,
        cy + track / 2.0,
        track / 2.0,
    );
    scene.fill(
        Fill::NonZero,
        transform,
        Color::from_rgba8(128, 128, 128, 90),
        None,
        &rail,
    );
    if x > content.x0 {
        let filled = RoundedRect::new(
            content.x0,
            cy - track / 2.0,
            x,
            cy + track / 2.0,
            track / 2.0,
        );
        scene.fill(Fill::NonZero, transform, accent, None, &filled);
    }
    let thumb = Circle::new(Point::new(x, cy), radius);
    scene.fill(Fill::NonZero, transform, accent, None, &thumb);
    let inner = Circle::new(Point::new(x, cy), (radius - 2.0 * scale).max(0.0));
    scene.fill(
        Fill::NonZero,
        transform,
        Color::from_rgba8(255, 255, 255, 255),
        None,
        &inner,
    );
}

fn draw_checkbox(
    scene: &mut impl PaintScene,
    checked: bool,
    frame: RoundedRect,
    transform: Affine,
    [accent_color, mark_color, border_color]: [Color; 3],
    unit: f64,
    line: f64,
) {
    if checked {
        scene.fill(Fill::NonZero, transform, accent_color, None, &frame);
        // acrender: Chrome's tick, in the box's 16 units
        let mut path = BezPath::new();
        path.move_to((3.5, 8.0));
        path.line_to((6.5, 11.0));
        path.line_to((12.5, 4.5));
        let origin = frame.rect().origin().to_vec2();
        path.apply_affine(Affine::scale(unit).then_translate(origin));

        let style = Stroke {
            width: 2.25 * unit,
            join: Join::Round,
            miter_limit: 10.0,
            start_cap: Cap::Round,
            end_cap: Cap::Round,
            dash_pattern: Default::default(),
            dash_offset: 0.0,
        };

        scene.stroke(&style, transform, mark_color, None, &path);
    } else {
        scene.fill(Fill::NonZero, transform, Color::WHITE, None, &frame);
        let edge = frame
            .rect()
            .inset(-line / 2.0)
            .to_rounded_rect((frame.radii().top_left - line / 2.0).max(0.0));
        scene.stroke(&Stroke::new(line), transform, border_color, None, &edge);
    }
}

fn draw_radio_button(
    scene: &mut impl PaintScene,
    checked: bool,
    center: Point,
    radius: f64,
    transform: Affine,
    accent_color: Color,
    line: f64,
) {
    let outer_ring = Circle::new(center, radius);
    if checked {
        let gap = Circle::new(center, radius * 0.75);
        let inner_circle = Circle::new(center, radius * 0.5);
        scene.fill(Fill::NonZero, transform, accent_color, None, &outer_ring);
        scene.fill(Fill::NonZero, transform, Color::WHITE, None, &gap);
        scene.fill(Fill::NonZero, transform, accent_color, None, &inner_circle);
    } else {
        const GRAY: Color = color::palette::css::GRAY;
        let face = Circle::new(center, (radius - line).max(0.0));
        scene.fill(Fill::NonZero, transform, GRAY, None, &outer_ring);
        scene.fill(Fill::NonZero, transform, Color::WHITE, None, &face);
    }
}

/// acrender: list box rows and the popup's highlighted row (Chromium's selection colours)
const SELECTED_FOCUSED: Color = Color::from_rgb8(25, 103, 210);
const SELECTED_UNFOCUSED: Color = Color::from_rgb8(206, 206, 206);
const DISABLED_TEXT: Color = Color::from_rgb8(109, 109, 109);
const PICKER_EDGE: Color = Color::from_rgba8(0, 0, 0, 46);
const PICKER_SHADOW: Color = Color::from_rgba8(0, 0, 0, 64);

impl ElementCx<'_, '_> {
    /// acrender: a `<select>`: a drop-down box's first selected option and arrow, or a list box's
    /// rows (see blitz-dom `layout::select`)
    pub(super) fn draw_select(&self, scene: &mut impl PaintScene) {
        let Some(select) = self.element.select_data() else {
            return;
        };
        let color = values::current_color(&self.style);
        let content = self.frame.content_box;
        let doc = self.context.dom;
        let mut text = self.context.draw_text_context.borrow_mut();
        if select.list_box {
            let row = select.row_height as f64 * self.scale;
            if row <= 0.0 {
                return;
            }
            let scroll = self.node.scroll_offset().y * self.scale;
            let first = (scroll / row).floor().max(0.0) as usize;
            let last = ((scroll + self.frame.padding_box.height()) / row).ceil() as usize;
            let focused = self.node.is_focussed();
            let indent = select.indent() as f64 * self.scale;
            for (i, item) in select.items.iter().enumerate().take(last + 1).skip(first) {
                let y = content.y0 + i as f64 * row;
                let mut fg = if item.disabled { DISABLED_TEXT } else { color };
                if item.selected {
                    let band = kurbo::Rect::new(
                        self.frame.padding_box.x0,
                        y,
                        self.frame.padding_box.x1,
                        y + row,
                    );
                    scene.fill(
                        Fill::NonZero,
                        self.transform,
                        if focused {
                            SELECTED_FOCUSED
                        } else {
                            SELECTED_UNFOCUSED
                        },
                        None,
                        &band,
                    );
                    if focused {
                        fg = Color::WHITE;
                    }
                }
                let x = content.x0
                    + select.inset.start as f64 * self.scale
                    + if item.grouped { indent } else { 0.0 };
                let y = y + (row - item.layout.height() as f64) / 2.0;
                text.color = Some(fg);
                crate::text::stroke_text(
                    scene,
                    item.layout.lines(),
                    doc,
                    self.transform * Affine::translate((x, y)),
                    self.scale,
                    self.node.id,
                    None,
                    None,
                    &mut text,
                );
            }
            text.color = None;
            return;
        }
        let arrow = select.arrow_width() as f64 * self.scale;
        let start = content.x0 + select.inset.start as f64 * self.scale;
        if let Some(item) = select.shown.and_then(|i| select.items.get(i)) {
            let label = kurbo::Rect::new(
                start.min(content.x1),
                content.y0,
                (content.x1 - arrow).max(start.min(content.x1)),
                content.y1,
            );
            scene.push_clip_layer(Fill::NonZero, self.transform, &label);
            let y = content.y0 + (content.height() - item.layout.height() as f64) / 2.0;
            text.color = Some(color);
            crate::text::stroke_text(
                scene,
                item.layout.lines(),
                doc,
                self.transform * Affine::translate((start, y)),
                self.scale,
                self.node.id,
                None,
                None,
                &mut text,
            );
            text.color = None;
            scene.pop_layer();
        }
        // acrender: without a native appearance there is no arrow (nor room for one), as in Chrome
        if arrow <= 0.0 {
            return;
        }
        let size = select.font_size as f64 * 0.28 * self.scale;
        let center = Point::new(
            content.x1 - arrow / 2.0,
            content.y0 + content.height() / 2.0,
        );
        let mut chevron = BezPath::new();
        chevron.move_to((center.x - size, center.y - size / 2.0));
        chevron.line_to((center.x, center.y + size / 2.0));
        chevron.line_to((center.x + size, center.y - size / 2.0));
        let stroke = Stroke {
            width: 1.5 * self.scale,
            join: Join::Round,
            start_cap: Cap::Round,
            end_cap: Cap::Round,
            ..Stroke::default()
        };
        scene.stroke(&stroke, self.transform, color, None, &chevron);
    }
}

/// acrender: an open drop-down box's list of options, drawn on top of the page (see blitz-dom
/// `SelectPicker`)
pub(crate) fn draw_picker(
    scene: &mut impl PaintScene,
    doc: &acdom::BaseDocument,
    picker: &acdom::node::SelectPicker,
    scale: f64,
) {
    let Some(node) = doc.get_node(picker.select) else {
        return;
    };
    let (Some(select), Some(style)) = (
        node.element_data().and_then(|e| e.select_data()),
        node.style(),
    ) else {
        return;
    };
    let color = values::current_color(style);
    let rect = kurbo::Rect::new(
        picker.rect.x0 * scale,
        picker.rect.y0 * scale,
        picker.rect.x1 * scale,
        picker.rect.y1 * scale,
    );
    let radius = 6.0 * scale;
    let shape = rect.to_rounded_rect(radius);
    scene.draw_box_shadow(
        Affine::translate((0.0, 3.0 * scale)),
        rect,
        PICKER_SHADOW,
        radius,
        8.0 * scale,
    );
    scene.fill(Fill::NonZero, Affine::IDENTITY, Color::WHITE, None, &shape);
    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &shape);
    let row = picker.row_height * scale;
    let top = rect.y0 + picker.padding * scale - picker.scroll * scale;
    let indent = select.indent() as f64 * scale;
    let pad = 10.0 * scale;
    let mut text = crate::text::DrawTextContext::default();
    for (i, item) in select.items.iter().enumerate() {
        let y = top + i as f64 * row;
        if y + row < rect.y0 || y > rect.y1 {
            continue;
        }
        let active = picker.active == Some(i) && !item.disabled;
        if active {
            let band = kurbo::Rect::new(rect.x0 + 4.0 * scale, y, rect.x1 - 4.0 * scale, y + row)
                .to_rounded_rect(4.0 * scale);
            scene.fill(
                Fill::NonZero,
                Affine::IDENTITY,
                SELECTED_FOCUSED,
                None,
                &band,
            );
        }
        text.color = Some(if active {
            Color::WHITE
        } else if item.disabled {
            DISABLED_TEXT
        } else {
            color
        });
        let x = rect.x0 + pad + if item.grouped { indent } else { 0.0 };
        let y = y + (row - item.layout.height() as f64) / 2.0;
        crate::text::stroke_text(
            scene,
            item.layout.lines(),
            doc,
            Affine::translate((x, y)),
            scale,
            node.id,
            None,
            None,
            &mut text,
        );
    }
    scene.pop_layer();
    scene.stroke(
        &Stroke::new(scale),
        Affine::IDENTITY,
        PICKER_EDGE,
        None,
        &shape,
    );
}
