use std::sync::Arc;

use acde_scene::{Filter, GaussianBlur, PaintScene};
use kurbo::{Affine, Rect, Vec2};
use peniko::{Fill, Mix};

use crate::color::Color;
use crate::values::{self, ComputedStyle};

pub(super) fn draw_text_shadows<S: PaintScene>(
    scene: &mut S,
    style: &ComputedStyle,
    scale: f64,
    transform: Affine,
    bounds: Rect,
    mut draw: impl FnMut(&mut S, Color, Affine),
) {
    let shadows = &style.groups.text_shadow().0;
    let px = |v: f32| values::zoomed(style, v) as f64 * scale;
    for shadow in shadows.iter().rev() {
        let color = values::color(style, &shadow.color);
        if color.components[3] == 0.0 {
            continue;
        }
        let shifted = transform.pre_translate(Vec2::new(px(shadow.x), px(shadow.y)));
        let std_deviation = px(shadow.blur) / 2.0;
        if std_deviation <= 0.0 {
            draw(scene, color, shifted);
            continue;
        }
        let reach = std_deviation * 3.0;
        let filter: Filter = [GaussianBlur {
            std_deviation: std_deviation as f32,
        }
        .into()]
        .into_iter()
        .collect();
        let clip = bounds.inflate(reach, reach);
        scene.push_layer(
            Fill::NonZero,
            Mix::Normal,
            1.0,
            shifted,
            &clip,
            Some(Arc::new(filter)),
            None,
        );
        draw(scene, color, shifted);
        scene.pop_layer();
    }
}
