//! An element's computed style as the painter's types

use acde_scene::peniko::{BlendMode, Color, Compose, Mix};
use acss::ComputedStyle;
use acss::properties::keywords::{MixBlendMode, StrokeLinecap, StrokeLinejoin};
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

pub(crate) fn blend(mode: MixBlendMode) -> BlendMode {
    use MixBlendMode as B;
    let mix = match mode {
        B::PlusLighter => return BlendMode::new(Mix::Normal, Compose::PlusLighter),
        B::Normal => Mix::Normal,
        B::Multiply => Mix::Multiply,
        B::Screen => Mix::Screen,
        B::Overlay => Mix::Overlay,
        B::Darken => Mix::Darken,
        B::Lighten => Mix::Lighten,
        B::ColorDodge => Mix::ColorDodge,
        B::ColorBurn => Mix::ColorBurn,
        B::HardLight => Mix::HardLight,
        B::SoftLight => Mix::SoftLight,
        B::Difference => Mix::Difference,
        B::Exclusion => Mix::Exclusion,
        B::Hue => Mix::Hue,
        B::Saturation => Mix::Saturation,
        B::Color => Mix::Color,
        B::Luminosity => Mix::Luminosity,
    };
    mix.into()
}
