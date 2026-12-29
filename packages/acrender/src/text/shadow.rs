use std::sync::Arc;

use acde_scene::{Filter, GaussianBlur, PaintScene};
use kurbo::{Affine, Rect, Vec2};
use peniko::{Fill, Mix};

use crate::color::Color;
use crate::values::{self, ComputedStyle};
use acdom::acss::values::color::AbsoluteColor;

/// One `text-shadow`, its lengths in (zoomed) CSS pixels, as the lines of the text have them
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct TextShadow {
    color: Color,
    offset: Vec2,
    blur: f64,
}

impl TextShadow {
    /// How far over and under what it is of it reaches, in (zoomed) CSS pixels
    pub(crate) fn past(&self) -> (f64, f64) {
        let blur = self.blur * 1.5;
        (
            (blur - self.offset.y).max(0.0),
            (blur + self.offset.y).max(0.0),
        )
    }
}

/// The shadows of `style`'s text, the last one (drawn first) first
///
/// `current` is what `currentcolor` is in them
pub(crate) fn text_shadows<'a>(
    style: &'a ComputedStyle,
    current: &'a AbsoluteColor,
) -> impl Iterator<Item = TextShadow> + 'a {
    let px = |v: f32| values::zoomed(style, v);
    let shadows = style.groups.text_shadow().0.iter().rev();
    shadows.map(move |shadow| TextShadow {
        color: values::color_against(&shadow.color, current),
        offset: {
            let (x, y) = (px(shadow.x), px(shadow.y));
            let moved = acdom::node::shift_in_lines(style, taffy::Point { x, y });
            Vec2::new(moved.x.into(), moved.y.into())
        },
        blur: px(shadow.blur).into(),
    })
}

pub(super) fn draw_text_shadows<S: PaintScene>(
    scene: &mut S,
    shadows: impl Iterator<Item = TextShadow>,
    scale: f64,
    transform: Affine,
    bounds: Rect,
    mut draw: impl FnMut(&mut S, Color, Affine),
) {
    for shadow in shadows {
        let color = shadow.color;
        if color.components[3] == 0.0 {
            continue;
        }
        let shifted = transform.pre_translate(shadow.offset * scale);
        let std_deviation = shadow.blur * scale / 2.0;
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
