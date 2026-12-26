use super::ElementCx;
use crate::color::Color;
use crate::values;
use acde_scene::PaintScene;
use kurbo::{Rect, RoundedRect, Shape as _, Vec2};
use peniko::{Compose, Fill, Mix};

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
        let needs_clip = opacity < 1.0 || !bg_is_opaque;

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

                        // TODO draw shadows with matching individual radii instead of averaging
                        // acrender: per CSS Backgrounds 3 the spread grows the corner radius too (a square
                        // corner stays square); upstream kept the unspread radius, so a round dot's
                        // `0 0 0 6px` ring came out as a square
                        // acrender: a corner shape other than round becomes the rounded rect cutting as much
                        let radius = self.frame.shadow_radius();
                        let radius = if radius > 0.0 {
                            (radius + spread).max(0.0)
                        } else {
                            0.0
                        };
                        let rect = self.frame.border_box.inflate(spread, spread);

                        // Fill the color
                        // acrender: the blur radius is twice the Gaussian's standard deviation (CSS
                        // Backgrounds 3: "a standard deviation equal to half the blur radius"), which
                        // the scene takes; upstream passed the radius, twice Chrome's blur
                        scene.draw_box_shadow(transform, rect, shadow_color, radius, blur / 2.0);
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

            // TODO draw shadows with matching individual radii instead of averaging
            let radius = self.frame.shadow_radius();
            // acrender: in the element's space, see the outset shadow; scaled (upstream used CSS px)
            let transform = self.transform.pre_translate(Vec2 {
                x: px(shadow.x),
                y: px(shadow.y),
            });

            // The unshadowed area is the padding box shrunk by the spread radius
            let spread = px(shadow.spread.unwrap_or(0.0));
            let hole = self.frame.padding_box.inflate(-spread, -spread);
            let blur = px(shadow.blur);

            // acrender: a sharp shadow is one fill of the padding box minus the hole (reversed, so
            // coincident edges cancel exactly); filling the box and then cutting the hole out left a
            // faint line wherever both edges fall inside a pixel (xterm.js's bar cursor)
            if blur == 0.0 {
                let offset = Vec2 {
                    x: px(shadow.x),
                    y: px(shadow.y),
                };
                let hole = (hole + offset).intersect(self.frame.padding_box);
                let mut shape = padding_box.clone();
                if hole.width() > 0.0 && hole.height() > 0.0 {
                    let hole = RoundedRect::from_rect(hole, radius).to_path(0.1);
                    shape.extend(hole.reverse_subpaths());
                }
                let rounded = radius > 0.0;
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
                &padding_box,
            );

            scene.push_layer(
                Fill::NonZero,
                Compose::DestOut,
                1.0,
                self.transform,
                &padding_box,
                None,
                None,
            );
            // acrender: half the blur radius is the standard deviation, as outside
            scene.draw_box_shadow(transform, hole, Color::WHITE, radius, blur / 2.0);

            scene.pop_layer();
            scene.pop_layer();
        }
    }
}
