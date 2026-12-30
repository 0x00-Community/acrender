use super::ElementCx;
use crate::color::{Color, contrast_ratio};
use crate::values;
use acde_scene::PaintScene;
use acdom::acss::properties::keywords::{Appearance, Direction};
use acdom::acss::values::outline::AutoOr;
use acdom::node::{Gauge, GaugeRegion, SelectItem, Upright};
use acdom::traits::shell::ColorScheme;
use acdom::{local_name, ns};
use kurbo::{Affine, BezPath, Cap, Circle, Join, Point, Rect, Stroke};
use peniko::Fill;

/// acrender: the colours Chrome 159 draws checkboxes, radio buttons and range inputs in, for one
/// colour scheme: its default accent, the edge and face around it, the range's track, and the
/// disabled states (measured over white and black backgrounds, so the translucent ones keep their
/// alpha)
struct Palette {
    accent: Color,
    edge: Color,
    face: Color,
    track: Color,
    track_edge: Color,
    disabled_accent: Color,
    disabled_edge: Color,
    disabled_face: Color,
    disabled_mark: Color,
    disabled_track: Color,
    disabled_track_edge: Color,
    disabled_thumb: Color,
    /// a progress bar's or meter's track, the edges round them
    gauge_track: Color,
    progress_edge: Color,
    meter_edge: Color,
    /// a meter's value in its optimum, suboptimal and even less good regions
    meter_values: [Color; 3],
}

const LIGHT: Palette = Palette {
    accent: Color::from_rgb8(0, 117, 255),
    edge: Color::from_rgb8(118, 118, 118),
    face: Color::WHITE,
    track: Color::from_rgb8(239, 239, 239),
    track_edge: Color::from_rgba8(118, 118, 118, 128),
    disabled_accent: Color::from_rgba8(196, 196, 196, 198),
    disabled_edge: Color::from_rgba8(196, 196, 196, 198),
    disabled_face: Color::from_rgba8(245, 245, 245, 174),
    disabled_mark: Color::from_rgba8(235, 235, 235, 232),
    disabled_track: Color::from_rgba8(239, 239, 239, 77),
    disabled_track_edge: Color::from_rgba8(118, 118, 118, 77),
    disabled_thumb: Color::from_rgb8(203, 203, 203),
    gauge_track: Color::from_rgb8(239, 239, 239),
    progress_edge: Color::from_rgba8(118, 118, 118, 128),
    meter_edge: Color::from_rgb8(203, 203, 203),
    meter_values: [
        Color::from_rgb8(16, 124, 16),
        Color::from_rgb8(255, 185, 0),
        Color::from_rgb8(216, 59, 1),
    ],
};

/// acrender: `color-scheme: dark` (all opaque)
const DARK: Palette = Palette {
    accent: Color::from_rgb8(153, 200, 255),
    edge: Color::from_rgb8(133, 133, 133),
    face: Color::from_rgb8(59, 59, 59),
    track: Color::from_rgb8(59, 59, 59),
    track_edge: Color::from_rgb8(133, 133, 133),
    disabled_accent: Color::from_rgb8(117, 117, 117),
    disabled_edge: Color::from_rgb8(98, 98, 98),
    disabled_face: Color::from_rgb8(59, 59, 59),
    disabled_mark: Color::from_rgb8(59, 59, 59),
    disabled_track: Color::from_rgb8(54, 54, 54),
    disabled_track_edge: Color::from_rgb8(98, 98, 98),
    disabled_thumb: Color::from_rgb8(117, 117, 117),
    gauge_track: Color::from_rgb8(59, 59, 59),
    progress_edge: Color::from_rgb8(133, 133, 133),
    meter_edge: Color::from_rgb8(133, 133, 133),
    meter_values: [
        Color::from_rgb8(116, 179, 116),
        Color::from_rgb8(242, 200, 18),
        Color::from_rgb8(233, 143, 109),
    ],
};

/// acrender: a page's accent takes the colours round it from the other scheme when it has less
/// contrast than this with the face of its own
const LEAST_CONTRAST: f32 = 3.0;

/// acrender: what a translucent accent is seen on, in a light and in a dark scheme
const CANVAS: [Color; 2] = [Color::WHITE, Color::from_rgb8(18, 18, 18)];

/// The palette an accent is drawn with: that of the scheme (`dark`) unless only the other one lets
/// it be seen
fn palette_for(accent: Option<Color>, dark: bool) -> &'static Palette {
    let seen = |palette: &Palette| {
        accent.is_none_or(|accent| contrast_ratio(accent, palette.face) >= LEAST_CONTRAST)
    };
    let (own, other) = if dark {
        (&DARK, &LIGHT)
    } else {
        (&LIGHT, &DARK)
    };
    if !seen(own) && seen(other) {
        other
    } else {
        own
    }
}

/// acrender: the colours a checkbox, radio button or range input is drawn in
#[derive(Clone, Copy)]
struct ControlColors {
    /// a checked box, a checked radio's ring and dot
    accent: Color,
    /// an unchecked control's edge
    edge: Color,
    face: Color,
    /// the tick
    mark: Color,
    track: Color,
    track_edge: Color,
    /// a range's filled part and thumb
    thumb: Color,
}

impl ControlColors {
    /// The colours of a control in `palette` with the accent `accent` (the palette's own when
    /// `None`), enabled or not
    fn new(palette: &Palette, accent: Option<Color>, disabled: bool) -> Self {
        if disabled {
            return Self {
                accent: palette.disabled_accent,
                edge: palette.disabled_edge,
                face: palette.disabled_face,
                mark: palette.disabled_mark,
                track: palette.disabled_track,
                track_edge: palette.disabled_track_edge,
                thumb: palette.disabled_thumb,
            };
        }
        let accent = accent.unwrap_or(palette.accent);
        Self {
            accent,
            edge: palette.edge,
            face: palette.face,
            mark: palette.face,
            track: palette.track,
            track_edge: palette.track_edge,
            thumb: accent,
        }
    }
}

/// acrender: a control whose box Chrome's theme draws (`ElementCx::native_box`)
#[derive(Clone, Copy, PartialEq, Eq)]
enum NativeKind {
    Button,
    ColorWell,
    TextField,
    TextArea,
    MenuList,
}

/// acrender: a native control's face and frame colours
#[derive(Clone, Copy)]
pub(super) struct NativeBox {
    face: Color,
    frame: Color,
}

/// acrender: the face and frame Chrome's theme draws one kind of native control with in one colour
/// scheme
#[derive(Clone, Copy)]
struct ThemeBox {
    drawn: NativeBox,
    disabled: NativeBox,
}

const fn native(face: Color, frame: Color) -> NativeBox {
    NativeBox { face, frame }
}

const fn grey(v: u8) -> Color {
    Color::from_rgb8(v, v, v)
}

const fn grey_a(v: u8, a: u8) -> Color {
    Color::from_rgba8(v, v, v, a)
}

/// acrender: the colours Chrome 159's theme draws (measured over white and black backgrounds), by
/// scheme (light, dark) and `NativeKind`. A disabled drop-down box keeps
/// its enabled background and draws a disabled field's face (the UA sheet's 70% opacity fades it)
const THEME_BOXES: [[ThemeBox; 5]; 2] = {
    let light_button = ThemeBox {
        drawn: native(grey(239), grey(118)),
        disabled: native(grey_a(217, 113), grey_a(118, 77)),
    };
    let light_field = ThemeBox {
        drawn: native(Color::WHITE, grey(118)),
        disabled: native(grey_a(245, 174), grey_a(118, 77)),
    };
    let dark_button = ThemeBox {
        drawn: native(grey(107), grey(107)),
        disabled: native(grey(54), grey(54)),
    };
    let dark_field = ThemeBox {
        drawn: native(grey(59), grey(133)),
        disabled: native(grey(59), grey(98)),
    };
    [
        [
            light_button,
            light_button,
            light_field,
            light_field,
            light_field,
        ],
        [dark_button, dark_button, dark_field, dark_field, dark_field],
    ]
};

impl ElementCx<'_, '_> {
    /// The page's `accent-color`, or the host's accent when it sets one (the same colour
    /// `AccentColor` takes); otherwise the controls take their palette's
    fn accent(&self) -> Option<Color> {
        if let AutoOr::Color(color) = self.style.groups.accent_color() {
            let canvas = CANVAS[usize::from(self.dark_scheme())];
            let color = values::color(&self.style, color);
            return Some(over(color, canvas));
        }
        let [r, g, b] = self.context.dom.viewport().accent?;
        Some(Color::from_rgb8(r, g, b))
    }

    /// The colours of a control that has the accent, enabled or not
    fn accented(&self, disabled: bool) -> ControlColors {
        let accent = self.accent();
        let palette = match disabled {
            true => self.palette(),
            false => palette_for(accent, self.dark_scheme()),
        };
        ControlColors::new(palette, accent, disabled)
    }

    /// Whether the control's used colour scheme is dark: its `color-scheme` allows dark and the
    /// page prefers it, or allows only dark
    pub(super) fn dark_scheme(&self) -> bool {
        let prefers_dark = self.context.dom.viewport().color_scheme == ColorScheme::Dark;
        self.style.groups.color_scheme().is_dark(prefers_dark)
    }

    /// Chrome's palette for the control's used colour scheme
    fn palette(&self) -> &'static Palette {
        match self.dark_scheme() {
            true => &DARK,
            false => &LIGHT,
        }
    }

    /// Whether the control draws its native widget: not `appearance: none` (read from acss;
    /// blitz-dom's `Node::has_native_appearance` reads Stylo)
    fn has_native_appearance(&self) -> bool {
        !matches!(self.style.groups.appearance(), Appearance::None)
    }

    /// Whether the theme draws this box: a checkbox, radio button or range input with its native
    /// appearance. As in Chrome, whose theme painter then skips them, its background and border are
    /// not drawn (its shadows and outline are)
    pub(super) fn theme_draws_box(&self) -> bool {
        self.has_native_appearance()
            && ((self.element.name.local == local_name!("input")
                && (self.element.checkbox_input_checked().is_some()
                    || self.element.range_input_fraction().is_some()))
                || self.node.slider_of_thumb().is_some()
                || self.node.field_of_button().is_some())
    }

    /// acrender: the face and frame Chrome's theme draws a native button, colour well, text field
    /// or drop-down box in; `None` when it is no such control or the page styled it. Like Chrome
    /// (`LayoutTheme::IsControlStyled`, and its theme painter's fallback for rounded or image
    /// backgrounds), any background or border property the page declares, also with the UA sheet's
    /// value, rounded corners, or a text field's box shadow leave the CSS boxes
    pub(super) fn native_box(&self) -> Option<NativeBox> {
        use acdom::acss::values::image::ImageOf;
        if !self.has_native_appearance() || self.element.name.ns != ns!(html) {
            return None;
        }
        let name = &self.element.name.local;
        let input_type = self.element.attr(local_name!("type"));
        let is_type = |kinds: &[&str]| {
            input_type.is_some_and(|t| kinds.iter().any(|k| t.eq_ignore_ascii_case(k)))
        };
        // acrender: a file input's button is a box of its own, disabled with the input
        let file_button_of = self.node.file_button_of();
        let scroll_button_disabled = self.context.dom.is_scroll_button_disabled(self.node.id);
        let is_plain_button = *self.style.groups.appearance() == Appearance::MenulistButton;
        let kind = if file_button_of.is_some()
            || scroll_button_disabled.is_some()
            || *name == local_name!("button")
            || (*name == local_name!("input") && is_type(&["button", "submit", "reset"]))
        {
            NativeKind::Button
        } else if *name == local_name!("input") && is_type(&["color"]) {
            NativeKind::ColorWell
        } else if *name == local_name!("input")
            && !is_type(&["checkbox", "radio", "range", "file", "image", "hidden"])
        {
            NativeKind::TextField
        } else if *name == local_name!("textarea") {
            NativeKind::TextArea
        } else if self
            .element
            .select_data()
            .is_some_and(|s| s.drawn && !s.list_box && !is_plain_button)
        {
            NativeKind::MenuList
        } else {
            return None;
        };
        // acrender: as `:disabled` matches, so the theme's colours follow the UA sheet's
        let disabled = scroll_button_disabled.unwrap_or_else(|| {
            let control = file_button_of.unwrap_or(self.node);
            control
                .element_state()
                .contains(acdom::ElementState::DISABLED)
        });
        let theme = THEME_BOXES[usize::from(self.dark_scheme())][kind as usize];
        let drawn = match disabled {
            true => theme.disabled,
            false => theme.drawn,
        };
        let g = &self.style.groups;
        let styled = self.style.has_author_background()
            || self.style.has_author_border()
            || (g.background_image().0.iter()).any(|image| !matches!(image, ImageOf::None))
            || self.frame.border_radii.average() > 0.0
            || (kind == NativeKind::TextField && !g.box_shadow().0.is_empty());
        (!styled).then_some(drawn)
    }

    /// acrender: draw a native control's box as Chrome's theme does: the border box less half a 1px
    /// line, with 2px corners, filled with its face and stroked with a 1px frame (outside the
    /// frame's rounded corners the box is not painted)
    pub(super) fn draw_native_box(&self, scene: &mut impl PaintScene, native: NativeBox) {
        let line = self.scale * f64::from(self.style.effective_zoom());
        let shape = (self.frame.border_box.inset(-line / 2.0)).to_rounded_rect(2.0 * line);
        scene.fill(Fill::NonZero, self.transform, native.face, None, &shape);
        let stroke = Stroke::new(line);
        scene.stroke(&stroke, self.transform, native.frame, None, &shape);
    }

    pub(super) fn draw_input(&self, scene: &mut impl PaintScene) {
        if let Some(slider) = self.node.slider_of_thumb() {
            if self.has_native_appearance() {
                let disabled = (slider.element_state()).contains(acdom::ElementState::DISABLED);
                let colors = self.accented(disabled);
                let turn = turn_of(slider.bar_direction().0);
                let content = turn.transform_rect_bbox(self.frame.border_box);
                draw_thumb(scene, content, self.transform * turn, colors);
            }
            return;
        }
        if let Some((field, spins)) = self.node.field_of_button() {
            if self.has_native_appearance() {
                self.draw_field_button(scene, field, spins);
            }
            return;
        }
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
        // acrender: as `:disabled` matches, so the theme's colours follow the UA sheet's
        let disabled = self
            .node
            .element_state()
            .contains(acdom::ElementState::DISABLED);
        let checked = self.element.checkbox_input_checked();
        // (only what has the accent takes the palette that goes with it)
        let colors = match checked {
            Some(false) => ControlColors::new(self.palette(), None, disabled),
            _ => self.accented(disabled),
        };
        // acrender: a range input is a track, its filled part and a thumb
        if let Some(fraction) = self.element.range_input_fraction() {
            let (border_box, content) = (self.frame.border_box, self.frame.content_box);
            let transform = self.transform;
            let (is_vertical, from_end) = self.node.bar_direction();
            let turn = turn_of(is_vertical);
            let turned = |rect: Rect| turn.transform_rect_bbox(rect);
            let slider = self.context.dom.slider(self.node.id);
            let thumb = match &slider {
                Some(slider) => {
                    let thumb = slider.thumb.scale_from_origin(self.scale);
                    thumb + border_box.origin().to_vec2()
                }
                None => {
                    let fraction = if from_end { 1.0 - fraction } else { fraction };
                    turned(native_thumb(turned(content), fraction, self.scale))
                }
            };
            let along = transform * turn;
            draw_track(
                scene,
                turned(thumb),
                from_end,
                turned(border_box),
                along,
                colors,
                self.scale,
            );
            if slider.is_none() {
                draw_thumb(scene, turned(thumb), along, colors);
            }
            return;
        }
        let Some(checked) = checked else {
            return;
        };
        // acrender: as Chrome, the widget is the largest square centred in the border box, which is as many
        // pixels large wherever between them it is
        let layout = self.node.unrounded_layout();
        let side = |size: f32| (f64::from(size) * self.scale).round();
        let size = (side(layout.size.width), side(layout.size.height));
        let border_box = Rect::from_origin_size(self.frame.border_box.origin(), size);
        let size = border_box.width().min(border_box.height());
        let square = Rect::from_center_size(border_box.center(), (size, size));
        match self.node.attr(local_name!("type")) {
            Some(t) if t.eq_ignore_ascii_case("checkbox") => {
                draw_checkbox(scene, checked, square, self.transform, colors, self.scale);
            }
            Some(t) if t.eq_ignore_ascii_case("radio") => {
                draw_radio_button(scene, checked, square, self.transform, colors, self.scale);
            }
            _ => {}
        }
    }

    // acrender: a <progress> / <meter> is a bar half its content box high, centred and with round ends; the part up
    // to its position is filled (https://html.spec.whatwg.org/#the-progress-element-2,
    // https://html.spec.whatwg.org/#the-meter-element-2). Chrome's light colours: the progress value in its default
    // accent with a half-transparent grey edge over the whole bar, the meter value in its region's colour inside an
    // opaque grey edge. In a progress bar without a value a fifth of it moves there and back. Chrome
    // places a meter's bar, and its value's end inside the 1px edge, on whole device pixels of the page (each edge
    // rounded half up); a progress bar stays where it falls. From right to left both fill from the right;
    // in vertical text they go down the page, or up
    pub(super) fn draw_gauge(&self, scene: &mut impl PaintScene) {
        let Some(gauge) = self.element.gauge() else {
            return;
        };
        if self.node.shows_parts() {
            return;
        }
        if !self.has_native_appearance() {
            return;
        }
        let mut palette = self.palette();
        let (fraction, value, edge) = match gauge {
            Gauge::Progress(fraction) => {
                let accent = self.accent();
                palette = palette_for(accent, self.dark_scheme());
                let value = accent.unwrap_or(palette.accent);
                (fraction, value, palette.progress_edge)
            }
            Gauge::Meter(fraction, region) => {
                let [optimum, suboptimal, even_less_good] = palette.meter_values;
                let value = match region {
                    GaugeRegion::Optimum => optimum,
                    GaugeRegion::Suboptimal => suboptimal,
                    GaugeRegion::EvenLessGood => even_less_good,
                };
                (Some(fraction), value, palette.meter_edge)
            }
        };
        let meter = matches!(gauge, Gauge::Meter(..));
        let (is_vertical, from_end) = self.node.bar_direction();
        let turn = turn_of(is_vertical);
        let transform = self.transform * turn;
        let content = turn.transform_rect_bbox(self.frame.content_box);
        let height = content.height() / 2.0;
        if content.width() <= 0.0 || height <= 0.0 {
            return;
        }
        let top = content.center().y - height / 2.0;
        let mut bar = Rect::new(content.x0, top, content.x1, top + height);
        if meter {
            bar = Rect::new(
                snap_to_device_px(transform, bar.x0, 0),
                snap_to_device_px(transform, bar.y0, 1),
                snap_to_device_px(transform, bar.x1, 0),
                snap_to_device_px(transform, bar.y1, 1),
            );
            if bar.width() <= 0.0 || bar.height() <= 0.0 {
                return;
            }
        }
        let height = bar.height();
        let radius = (height / 2.0).min(bar.width() / 2.0);
        let track = bar.to_rounded_rect(radius);
        scene.fill(Fill::NonZero, transform, palette.gauge_track, None, &track);
        if fraction.is_none() {
            let width = bar.width() / 5.0;
            let at = self.context.dom.moving_bar_position();
            let at = if from_end { 1.0 - at } else { at };
            let x = bar.x0 + (bar.width() - width) * at;
            let part = Rect::new(x, bar.y0, x + width, bar.y1);
            let part = part.to_rounded_rect(radius.min(width / 2.0));
            scene.fill(Fill::NonZero, transform, value, None, &part);
        }
        if let Some(fraction) = fraction.filter(|fraction| *fraction > 0.0) {
            let filled = if meter { bar.inset(-self.scale) } else { bar };
            let filled_width = filled.width().max(0.0) * fraction.min(1.0);
            let end = match from_end {
                true => filled.x1 - filled_width,
                false => filled.x0 + filled_width,
            };
            let end = match meter {
                true => snap_to_device_px(transform, end, 0),
                false => end,
            };
            let done = match from_end {
                true => Rect::new(end, bar.y0, bar.x1, bar.y1),
                false => Rect::new(bar.x0, bar.y0, end, bar.y1),
            };
            scene.push_clip_layer(Fill::NonZero, transform, &track);
            scene.fill(Fill::NonZero, transform, value, None, &done);
            scene.pop_layer();
        }
        let line = self.scale.min(height / 2.0);
        let outline = bar
            .inset(-line / 2.0)
            .to_rounded_rect((radius - line / 2.0).max(0.0));
        scene.stroke(&Stroke::new(line), transform, edge, None, &outline);
    }
}

/// acrender: what turns the axes of a control's bar into those of the page, and back: a bar that `is_vertical`
/// has its x axis down the page and its y axis from the left
fn turn_of(is_vertical: bool) -> Affine {
    match is_vertical {
        true => Affine::new([0.0, 1.0, 1.0, 0.0, 0.0, 0.0]),
        false => Affine::IDENTITY,
    }
}

/// acrender: the local device-pixel coordinate `v` on `axis` (0 for x, 1 for y) of a box drawn
/// under `transform`, moved to the nearest whole device pixel of the page, rounding half up as
/// Chrome's snapping does; under a transform that rotates, scales or skews, the nearest of the
/// box's own
fn snap_to_device_px(transform: Affine, v: f64, axis: usize) -> f64 {
    let [a, b, c, d, e, f] = transform.as_coeffs();
    let offset = match [a, b, c, d] {
        [1.0, 0.0, 0.0, 1.0] => [e, f][axis],
        // (see `turn_of`)
        [0.0, 1.0, 1.0, 0.0] => [f, e][axis],
        _ => 0.0,
    };
    (v + offset + 0.5).floor() - offset
}

/// `color` painted on the opaque `canvas`
fn over(color: Color, canvas: Color) -> Color {
    let ([r, g, b, a], [x, y, z, _]) = (color.components, canvas.components);
    let mix = |top: f32, under: f32| top * a + under * (1.0 - a);
    Color::new([mix(r, x), mix(g, y), mix(b, z), 1.0])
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

// acrender: Chrome's range input: an 8px track with round ends across the border box, one device pixel
// in from each side and centred, filled up to the thumb in the accent, under a half-transparent grey
// edge; the thumb is a disc in the accent one device pixel narrower than the 16px square it is centred
// in, which moves from one end of the content box to the other in whole device pixels (Chrome's slider
// container is the content box, its track is painted on the whole box)
fn native_thumb(content: Rect, fraction: f64, scale: f64) -> Rect {
    let size = (16.0 * scale).min(content.width()).min(content.height());
    let travel = content.width() - size;
    let left = content.x0 + travel * fraction.clamp(0.0, 1.0);
    let top = content.center().y - size / 2.0;
    Rect::from_origin_size((left, top), (size.max(0.0), size.max(0.0)))
}

/// Where the middle of `thumb` is drawn
fn thumb_middle(thumb: Rect, transform: Affine) -> f64 {
    snap_to_device_px(transform, thumb.x0, 0) + thumb.width() / 2.0
}

fn draw_thumb(scene: &mut impl PaintScene, thumb: Rect, transform: Affine, colors: ControlColors) {
    let size = thumb.width().min(thumb.height());
    if size <= 0.0 {
        return;
    }
    let center = Point::new(thumb_middle(thumb, transform), thumb.center().y);
    let disc = Circle::new(center, (size - 1.0).max(0.0) / 2.0);
    scene.fill(Fill::NonZero, transform, colors.thumb, None, &disc);
}

fn draw_track(
    scene: &mut impl PaintScene,
    thumb: Rect,
    from_right: bool,
    border_box: Rect,
    transform: Affine,
    colors: ControlColors,
    scale: f64,
) {
    if thumb.width() <= 0.0 {
        return;
    }
    let x = thumb_middle(thumb, transform);
    let cy = border_box.center().y;
    let height = (8.0 * scale).min(border_box.height());
    let track = Rect::new(
        border_box.x0 + 1.0,
        cy - height / 2.0,
        (border_box.x1 - 1.0).max(border_box.x0 + 1.0),
        cy + height / 2.0,
    );
    let radius = height / 2.0;
    let (fill, edge, value) = (colors.track, colors.track_edge, colors.thumb);
    scene.fill(
        Fill::NonZero,
        transform,
        fill,
        None,
        &track.to_rounded_rect(radius),
    );
    let filled = match from_right {
        true => Rect::new(x.max(track.x0), track.y0, track.x1, track.y1),
        false => Rect::new(track.x0, track.y0, x.min(track.x1), track.y1),
    };
    if filled.width() > 0.0 {
        scene.fill(
            Fill::NonZero,
            transform,
            value,
            None,
            &filled.to_rounded_rect(radius),
        );
    }
    let line = scale.min(height / 2.0);
    let outline = track
        .inset(-line / 2.0)
        .to_rounded_rect((radius - line / 2.0).max(0.0));
    scene.stroke(&Stroke::new(line), transform, edge, None, &outline);
}

// acrender: Chrome's checkbox: a square with 2px corners and a 1px edge; checked, it is filled with the accent and
// holds a tick from (0.2, 0.5) down by 0.2 and up to (0.8, 0.2) of its size, 0.16 of it wide, with square ends
fn draw_checkbox(
    scene: &mut impl PaintScene,
    checked: bool,
    square: Rect,
    transform: Affine,
    colors: ControlColors,
    scale: f64,
) {
    let size = square.width();
    let line = scale.min(size / 2.0);
    let radius = 2.0 * scale;
    if !checked {
        // acrender: the face reaches the middle of the edge, so no seam shows between them
        let edge = square.inset(-line / 2.0).to_rounded_rect(radius);
        scene.fill(Fill::NonZero, transform, colors.face, None, &edge);
        scene.stroke(&Stroke::new(line), transform, colors.edge, None, &edge);
        return;
    }
    let face = square.to_rounded_rect(radius);
    scene.fill(Fill::NonZero, transform, colors.accent, None, &face);
    let mut path = BezPath::new();
    path.move_to((0.2, 0.5));
    path.line_to((0.4, 0.7));
    path.line_to((0.8, 0.2));
    path.apply_affine(Affine::scale(size).then_translate(square.origin().to_vec2()));
    let style = Stroke {
        width: 0.16 * size,
        join: Join::Miter,
        miter_limit: 4.0,
        start_cap: Cap::Butt,
        end_cap: Cap::Butt,
        dash_pattern: Default::default(),
        dash_offset: 0.0,
    };
    scene.stroke(&style, transform, colors.mark, None, &path);
}

// acrender: Chrome's radio button: a disc with a 1px edge, the accent's when checked, around a dot in the accent 0.6 of
// its size across
fn draw_radio_button(
    scene: &mut impl PaintScene,
    checked: bool,
    square: Rect,
    transform: Affine,
    colors: ControlColors,
    scale: f64,
) {
    let size = square.width();
    let line = scale.min(size / 2.0);
    let center = square.center();
    let ring = Circle::new(center, (size - line) / 2.0);
    let edge = match checked {
        true => colors.accent,
        false => colors.edge,
    };
    scene.fill(Fill::NonZero, transform, colors.face, None, &ring);
    scene.stroke(&Stroke::new(line), transform, edge, None, &ring);
    if checked {
        let dot = Circle::new(center, 0.3 * size);
        scene.fill(Fill::NonZero, transform, colors.accent, None, &dot);
    }
}

/// acrender: list box rows and the popup's highlighted row (Chromium's selection colours)
const SELECTED_FOCUSED: Color = Color::from_rgb8(25, 103, 210);
const SELECTED_UNFOCUSED: Color = Color::from_rgb8(206, 206, 206);
const DISABLED_TEXT: Color = Color::from_rgb8(109, 109, 109);
const PICKER_EDGE: Color = Color::from_rgba8(0, 0, 0, 46);
const PICKER_SHADOW: Color = Color::from_rgba8(0, 0, 0, 64);
/// acrender: the popup shadow's standard deviation, 8 / √2 px: the blur it has always been drawn
/// with (it passed 8, which vello's blurred rect draws as a Gaussian of 8 / √2)
const PICKER_SHADOW_DEVIATION: f64 = 8.0 * std::f64::consts::FRAC_1_SQRT_2;

impl ElementCx<'_, '_> {
    /// acrender: a `<select>`: a drop-down box's first selected option and arrow, or a list box's
    /// rows (see blitz-dom `layout::select`)
    pub(super) fn draw_select(&self, scene: &mut impl PaintScene) {
        let Some(select) = self.element.select_data().filter(|s| s.drawn) else {
            return;
        };
        let color = values::current_color(&self.style);
        // (all in the space of the lines of text, from the corner of the content box they start in)
        let space = self.node.field_box_space();
        let corner = Affine::translate(self.frame.content_box.origin().to_vec2());
        let turn = corner * space.transform(self.scale);
        let transform = self.transform * turn;
        let in_lines = |rect: Rect| turn.inverse().transform_rect_bbox(rect);
        let content = in_lines(self.frame.content_box);
        let doc = self.context.dom;
        let mut text = self.context.draw_text_context.borrow_mut();
        let upright_in = |option: acdom::NodeId| {
            let text = space.is_turned().then(|| doc.label_of_option(option))?;
            Some(Upright::of_control(&self.style, &text))
        };
        if select.list_box {
            let row = select.row_height as f64 * self.scale;
            if row <= 0.0 {
                return;
            }
            let scroll = *self.node.scroll_offset();
            let scroll = taffy::Point {
                x: scroll.x as f32,
                y: scroll.y as f32,
            };
            let scroll = f64::from(space.shift(scroll).y) * self.scale;
            let rows = select.rows();
            let seen = scroll..scroll + in_lines(self.frame.padding_box).height();
            let focused = self.node.is_focussed();
            let indent = select.indent as f64 * self.scale;
            for (i, item) in select.items.iter().enumerate() {
                let (top, bottom) = space.down_the_lines(rows.row(i));
                let (top, bottom) = (top * self.scale, bottom * self.scale);
                let separates = item.kind == acdom::node::SelectItemKind::Separator;
                if bottom <= seen.start || top > seen.end || top == bottom || separates {
                    continue;
                }
                let y = content.y0 + top;
                let mut fg = if item.disabled { DISABLED_TEXT } else { color };
                if item.selected {
                    let band = kurbo::Rect::new(content.x0, y, content.x1, y + row);
                    scene.fill(
                        Fill::NonZero,
                        transform,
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
                let inset = select.inset.start as f64 * self.scale;
                let before = if item.grouped { indent } else { 0.0 };
                let room = content.width() - 2.0 * inset;
                let style = doc.get_node(item.node).and_then(|node| node.style());
                let sizes = (item.layout.width().into(), room, before);
                let style = style.unwrap_or(&self.style);
                let x = content.x0 + inset + SelectItem::label_start(style, sizes, self.scale);
                let y = y + (row - item.layout.height() as f64) / 2.0;
                text.color = Some(fg);
                text.apart = upright_in(item.node);
                crate::text::stroke_text(
                    scene,
                    item.layout.lines(),
                    doc,
                    transform * Affine::translate((x, y)),
                    self.scale,
                    self.node.id,
                    None,
                    None,
                    &mut text,
                    &self.screen(),
                );
            }
            text.color = None;
            return;
        }
        let arrow = select.arrow_width() as f64 * self.scale;
        let rtl = *self.style.groups.direction() == Direction::Rtl;
        if let Some(layout) = select.label() {
            let before = select.inset.start as f64 * self.scale;
            let (left, right) = if rtl {
                (arrow, before)
            } else {
                (before, arrow)
            };
            let start = (content.x0 + left).min(content.x1);
            let end = (content.x1 - right).max(start);
            let label = Rect::new(start, content.y0, end, content.y1);
            let sizes = (layout.width().into(), label.width(), 0.0);
            let start = start + SelectItem::label_start(&self.style, sizes, self.scale);
            scene.push_clip_layer(Fill::NonZero, transform, &label);
            let first = layout.lines().next();
            let baseline = select.label_baseline((content.height() / self.scale) as f32);
            let y = content.y0 + f64::from(baseline) * self.scale
                - first.map_or(0.0, |line| f64::from(line.metrics().baseline));
            text.color = Some(color);
            text.apart = select.shown_option().and_then(upright_in);
            crate::text::stroke_text(
                scene,
                layout.lines(),
                doc,
                transform * Affine::translate((start, y)),
                self.scale,
                self.node.id,
                None,
                None,
                &mut text,
                &self.screen(),
            );
            text.color = None;
            scene.pop_layer();
        }
        // acrender: without a native appearance there is no arrow (nor room for one), as in Chrome
        if arrow <= 0.0 {
            return;
        }
        // acrender: Chrome's arrow is 8px wide and 4px high whatever the font, a line of 2px that a
        // zoom does not widen, in the middle of the theme's room for it inside the border (not the
        // padding) and a whole number of pixels from that, as high up as the middle of the box (`ThemePainterDefault::SetupMenuListArrow`)
        let zoom = f64::from(self.style.effective_zoom()) * self.scale;
        let (width, height) = (8.0 * zoom, 4.0 * zoom);
        let frame = in_lines(self.frame.border_box);
        let inside = in_lines(self.frame.padding_box);
        let beside = ((arrow - zoom - width) / 2.0).ceil();
        let x = match rtl {
            true => inside.x0 + beside,
            false => inside.x1 - beside - width,
        };
        let y = frame.center().y - height / 2.0;
        let (ends, tip) = match space.goes_up() {
            true => (y + height, y),
            false => (y, y + height),
        };
        let mut chevron = BezPath::new();
        chevron.move_to((x, ends));
        chevron.line_to((x + width / 2.0, tip));
        chevron.line_to((x + width, ends));
        let stroke = Stroke::new(2.0 * self.scale).with_caps(Cap::Butt);
        let is_cut = x < frame.x0 || x + width > frame.x1 || height > frame.height();
        if is_cut {
            scene.push_clip_layer(Fill::NonZero, transform, &frame);
        }
        scene.stroke(&stroke, transform, color, None, &chevron);
        if is_cut {
            scene.pop_layer();
        }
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
    // acrender: the options' text shows within the list
    let screen = crate::render::Screen::within(rect);
    scene.draw_box_shadow(
        Affine::translate((0.0, 3.0 * scale)),
        rect,
        PICKER_SHADOW,
        radius,
        PICKER_SHADOW_DEVIATION * scale,
    );
    scene.fill(Fill::NonZero, Affine::IDENTITY, Color::WHITE, None, &shape);
    scene.push_clip_layer(Fill::NonZero, Affine::IDENTITY, &shape);
    let rows = picker.rows(select);
    let row = picker.row_height * scale;
    let top = rect.y0 + picker.padding * scale - picker.scroll * scale;
    let indent = select.indent as f64 * scale;
    let pad = 10.0 * scale;
    let marks = picker.marks * scale;
    let mut text = crate::text::DrawTextContext::default();
    for (i, item) in select.items.iter().enumerate() {
        let (y, bottom) = rows.row(i);
        let (y, bottom) = (top + y * scale, top + bottom * scale);
        if y == bottom || bottom < rect.y0 || y > rect.y1 {
            continue;
        }
        if item.kind == acdom::node::SelectItemKind::Separator {
            let at = ((y + bottom - scale) / 2.0).round();
            let line = kurbo::Rect::new(rect.x0 + pad, at, rect.x1 - pad, at + scale);
            scene.fill(Fill::NonZero, Affine::IDENTITY, PICKER_EDGE, None, &line);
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
        if let Some(ink) = text.color.filter(|_| item.selected && marks > 0.0) {
            let side = marks * 0.55;
            let from = Point::new(rect.x0 + pad, y + (row - side) / 2.0);
            let mut check = BezPath::new();
            check.move_to((from.x, from.y + side * 0.55));
            check.line_to((from.x + side * 0.38, from.y + side * 0.9));
            check.line_to((from.x + side, from.y + side * 0.1));
            let stroke = Stroke {
                width: 1.5 * scale,
                join: Join::Round,
                start_cap: Cap::Round,
                end_cap: Cap::Round,
                ..Stroke::default()
            };
            scene.stroke(&stroke, Affine::IDENTITY, ink, None, &check);
        }
        let x = rect.x0 + pad + marks + if item.grouped { indent } else { 0.0 };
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
            &screen,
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
