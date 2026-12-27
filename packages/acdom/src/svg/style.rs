//! An element's computed style as the painter's types

use acde_scene::peniko::Color;
use acss::ComputedStyle;
use acss::properties::keywords::{StrokeLinecap, StrokeLinejoin};
use acss::values::color::ComputedColor;
use kurbo::{Cap, Join};

/// `color` in sRGB (`currentcolor` being the element's `color`), its alpha times `opacity`
pub(crate) fn color(style: &ComputedStyle, color: &ComputedColor, opacity: f32) -> Color {
    let color = match color {
        ComputedColor::Absolute(color) => color.to_srgb(),
        other => other.resolve(style.color()).to_srgb(),
    };
    let [r, g, b, a] = color.map(|c| if c.is_nan() { 0.0 } else { c });
    Color::new([r, g, b, a.clamp(0.0, 1.0) * opacity])
}

pub(crate) fn cap(cap: StrokeLinecap) -> Cap {
    match cap {
        StrokeLinecap::Butt => Cap::Butt,
        StrokeLinecap::Round => Cap::Round,
        StrokeLinecap::Square => Cap::Square,
    }
}

/// `miter-clip` and `arcs` are drawn as `miter`
pub(crate) fn join(join: StrokeLinejoin) -> Join {
    match join {
        StrokeLinejoin::Miter | StrokeLinejoin::MiterClip | StrokeLinejoin::Arcs => Join::Miter,
        StrokeLinejoin::Round => Join::Round,
        StrokeLinejoin::Bevel => Join::Bevel,
    }
}
