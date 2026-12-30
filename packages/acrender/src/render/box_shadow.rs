use super::ElementCx;
use super::background::get_cyclic;
use crate::color::Color;
use crate::kurbo_css::CssBox;
use crate::values;
use acde_scene::{Filter, GaussianBlur, PaintScene};
use acdom::acss::values::background::VisualBox;
use kurbo::{Affine, Insets, Rect, Shape as _, Vec2};
use peniko::{Compose, Fill, Mix};
use std::sync::Arc;

impl ElementCx<'_, '_> {
    pub(super) fn draw_outset_box_shadow(&self, scene: &mut impl PaintScene) {
        let style = &*self.style;
        let box_shadow = &style.groups.box_shadow().0;
        let has_outset_shadow = box_shadow.iter().any(|s| !s.inset);
        if !has_outset_shadow || self.node.is_split_and_empty() {
            return;
        }

        let opacity = style.groups.opacity().0;
        let bg_color = values::color(style, style.groups.background_color());
        // the used px (device) of a shadow length
        let px = |v: f32| values::zoomed(style, v) as f64 * self.scale;
        let bg_is_opaque = bg_color.components[3] >= 1.0;
        // acrender: and what covers the shadow is under all of the box
        let clips = &style.groups.background_clip().0;
        let last = style.groups.background_image().0.len() - 1;
        let is_covered = get_cyclic(clips, last).visual == Some(VisualBox::BorderBox)
            && self.context.canvas_background != Some(self.node.id);
        let needs_clip = opacity < 1.0 || !bg_is_opaque || !is_covered;

        // acrender: the clip (around the border box, out to the farthest shadow) only when needed
        let shadow_clip = needs_clip.then(|| {
            let max_shadow_rect = box_shadow.iter().fold(Rect::ZERO, |prev, shadow| {
                let x = px(shadow.x);
                let y = px(shadow.y);
                let blur = px(shadow.blur);
                let spread = px(shadow.spread.unwrap_or(0.0));
                let offset = spread + blur * 2.5;

                let rect = self.frame.border_box.inflate(offset, offset) + Vec2::new(x, y);

                prev.union(rect)
            });
            self.frame.shadow_clip(max_shadow_rect)
        });

        crate::layers::maybe_with_layer(
            scene,
            shadow_clip.as_ref(),
            1.0,
            self.transform,
            None,
            None,
            |scene| {
                for shadow in box_shadow.iter().filter(|s| !s.inset).rev() {
                    let shadow_color = values::color(style, &shadow.color);

                    let alpha = shadow_color.components[3];
                    if alpha != 0.0 {
                        // acrender: the offset is in the element's space (pre_translate), so an ancestor's
                        // scale / rotation applies to it too (upstream added it in screen space)
                        let transform = self.transform.pre_translate(Vec2 {
                            x: px(shadow.x),
                            y: px(shadow.y),
                        });

                        let spread = px(shadow.spread.unwrap_or(0.0));
                        // acrender: scaled like the offset and spread (upstream used CSS px)
                        let blur = px(shadow.blur);

                        // acrender: an unblurred shadow is its spread shape with hard edges, as in
                        // Chrome (the blurred rounded rect softened its edge pixels even with no
                        // blur, and averaged the corners)
                        if blur == 0.0 {
                            let shape = self.frame.spread_path(spread);
                            scene.fill(Fill::NonZero, transform, shadow_color, None, &shape);
                            continue;
                        }

                        // acrender: the blur radius is twice the Gaussian's standard deviation (CSS
                        // Backgrounds 3: "a standard deviation equal to half the blur radius"), which
                        // the scene takes; upstream passed the radius, twice Chrome's blur
                        let shape = self.frame.grown(Insets::uniform(spread));
                        draw_blurred(scene, &shape, transform, shadow_color, blur / 2.0);
                    }
                }
            },
        )
    }

    pub(super) fn draw_inset_box_shadow(&self, scene: &mut impl PaintScene) {
        let style = &*self.style;
        let box_shadow = &style.groups.box_shadow().0;
        let has_inset_shadow = box_shadow.iter().any(|s| s.inset);
        if !has_inset_shadow {
            return;
        }
        // the used px (device) of a shadow length
        let px = |v: f32| values::zoomed(style, v) as f64 * self.scale;

        let padding_box = self.frame.padding_box_path();

        // acrender: the first shadow is on top (CSS Backgrounds 3), so paint them last to first like the outset ones
        for shadow in box_shadow.iter().filter(|s| s.inset).rev() {
            let shadow_color = values::color(style, &shadow.color);
            // acrender: skip just this one (upstream returned, dropping the shadows after it)
            if shadow_color == Color::TRANSPARENT {
                continue;
            }

            // acrender: in the element's space, see the outset shadow; scaled (upstream used CSS px)
            let offset = Vec2 {
                x: px(shadow.x),
                y: px(shadow.y),
            };
            let transform = self.transform.pre_translate(offset);

            // The unshadowed area is the padding box shrunk by the spread radius, and its corners with it
            let spread = px(shadow.spread.unwrap_or(0.0));
            let hole = (self.frame)
                .grown(Insets::ZERO - self.frame.border_width - Insets::uniform(spread));
            let blur = px(shadow.blur);

            // acrender: a sharp shadow is one fill of the padding box minus the hole (reversed, so
            // coincident edges cancel exactly); filling the box and then cutting the hole out left a
            // faint line wherever both edges fall inside a pixel (xterm.js's bar cursor)
            if blur == 0.0 {
                let is_rounded = |shape: &CssBox| shape.circular_corners() != Some([0.0; 4]);
                let rounded = is_rounded(&self.frame.grown(Insets::ZERO - self.frame.border_width));
                let padding = self.frame.padding_box;
                let area = hole.border_box + offset;
                let shown = area.intersect(padding);
                let has_hole = shown.width() > 0.0 && shown.height() > 0.0;
                if has_hole && offset == Vec2::ZERO && spread <= 0.0 {
                    continue;
                }
                // (past the padding box, what is filled ends with the hole: a fill of what the hole is
                // larger by would show in the pixels that the round edge cuts)
                let mut shape = if rounded && has_hole {
                    padding.union(area).to_path(0.1)
                } else {
                    padding.to_path(0.1)
                };
                if has_hole && is_rounded(&hole) {
                    let hole = Affine::translate(offset) * hole.border_box_path();
                    shape.extend(hole.reverse_subpaths());
                } else if has_hole {
                    let hole = if rounded { area } else { shown };
                    shape.extend(hole.to_path(0.1).reverse_subpaths());
                }
                if rounded {
                    scene.push_layer(
                        Fill::NonZero,
                        Mix::Normal,
                        1.0,
                        self.transform,
                        &padding_box,
                        None,
                        None,
                    );
                }
                scene.fill(Fill::NonZero, self.transform, shadow_color, None, &shape);
                if rounded {
                    scene.pop_layer();
                }
                continue;
            }

            scene.push_layer(
                Fill::NonZero,
                Mix::Normal,
                1.0,
                self.transform,
                &padding_box,
                None,
                None,
            );
            scene.fill(
                Fill::NonZero,
                self.transform,
                shadow_color,
                None,
                &self.frame.padding_box,
            );

            scene.push_layer(
                Fill::NonZero,
                Compose::DestOut,
                1.0,
                self.transform,
                &self.frame.padding_box,
                None,
                None,
            );
            // acrender: half the blur radius is the standard deviation, as outside
            draw_blurred(scene, &hole, transform, Color::WHITE, blur / 2.0);

            scene.pop_layer();
            scene.pop_layer();
        }
    }
}

/// acrender: draws the border box of `shape` blurred. The scene blurs rounded rects with one radius: where the
/// corners have different ones, each part of the picture is of the rect with its own, and a shape that is
/// no such rect is drawn in a layer that is blurred
fn draw_blurred(
    scene: &mut impl PaintScene,
    shape: &CssBox,
    transform: Affine,
    color: Color,
    std_deviation: f64,
) {
    let rect = shape.border_box;
    if rect.width() <= 0.0 || rect.height() <= 0.0 {
        return;
    }
    // (a little is seen farther out than the three deviations that a filter counts with)
    let reach = std_deviation * 3.0 + 1.0;
    let area = rect.inflate(reach, reach);
    if let Some(parts) = shape
        .circular_corners()
        .and_then(|radii| parts_by_corner(rect, area, radii, transform))
    {
        for (part, radius) in &parts {
            if parts.len() > 1 {
                scene.push_clip_layer(Fill::NonZero, transform, part);
            }
            scene.draw_box_shadow(transform, rect, color, *radius, std_deviation);
            if parts.len() > 1 {
                scene.pop_layer();
            }
        }
        return;
    }
    let blur = GaussianBlur {
        std_deviation: std_deviation as f32,
    };
    let filter: Filter = [blur.into()].into_iter().collect();
    scene.push_layer(
        Fill::NonZero,
        Mix::Normal,
        1.0,
        transform,
        &area,
        Some(Arc::new(filter)),
        None,
    );
    scene.fill(
        Fill::NonZero,
        transform,
        color,
        None,
        &shape.border_box_path(),
    );
    scene.pop_layer();
}

/// The parts of `area` that each hold the corners of `rect` with one radius, of the `radii` from the top left one
/// clockwise, and that radius. None where a corner takes more than half of a side, or the parts would not
/// meet between two pixels
fn parts_by_corner(
    rect: Rect,
    area: Rect,
    radii: [f64; 4],
    transform: Affine,
) -> Option<Vec<(Rect, f64)>> {
    let same = |a: f64, b: f64| (a - b).abs() < 0.01;
    let [top_left, top_right, bottom_right, bottom_left] = radii;
    if radii.iter().all(|r| same(*r, top_left)) {
        return Some(vec![(area, top_left)]);
    }
    let [a, b, c, d, e, f] = transform.as_coeffs();
    let most = radii.into_iter().fold(0.0, f64::max);
    if b != 0.0 || c != 0.0 || a == 0.0 || d == 0.0 || most * 2.0 > rect.width().min(rect.height())
    {
        return None;
    }
    let on_pixel = |v: f64, scale: f64, by: f64| ((v * scale + by).round() - by) / scale;
    let x = on_pixel(rect.center().x, a, e);
    let y = on_pixel(rect.center().y, d, f);
    let part = |x0, y0, x1, y1| Rect::new(x0, y0, x1, y1);
    if same(top_left, top_right) && same(bottom_left, bottom_right) {
        return Some(vec![
            (part(area.x0, area.y0, area.x1, y), top_left),
            (part(area.x0, y, area.x1, area.y1), bottom_left),
        ]);
    }
    if same(top_left, bottom_left) && same(top_right, bottom_right) {
        return Some(vec![
            (part(area.x0, area.y0, x, area.y1), top_left),
            (part(x, area.y0, area.x1, area.y1), top_right),
        ]);
    }
    Some(vec![
        (part(area.x0, area.y0, x, y), top_left),
        (part(x, area.y0, area.x1, y), top_right),
        (part(x, y, area.x1, area.y1), bottom_right),
        (part(area.x0, y, x, area.y1), bottom_left),
    ])
}
