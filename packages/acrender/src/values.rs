//! acrender: reading acss computed values for painting (acss `docs/host-interface.md`, stage 6,
//! consumer E). Lengths in acss computed values are unzoomed (what `getComputedStyle` shows); the
//! painter uses them multiplied by the element's effective zoom, like the layout boxes it gets
//! from Taffy. Colors resolve `currentcolor` against the element's `color` and come out in sRGB.

use std::sync::Arc;

use acdom::acss;
pub(crate) use acdom::css_values::{degrees, position, resolve, resolve_position};
pub(crate) use acss::ComputedStyle;
use acss::values::color::{AbsoluteColor, ComputedColor, Space};
use color::{ColorSpaceTag, DynamicColor, Flags, Missing};

use crate::color::Color;

/// A box's acss style, shared with the node (`Arc` identity is what the paint cache compares)
pub(crate) type Style = Arc<ComputedStyle>;

/// An absolute color in sRGB
#[inline]
pub(crate) fn srgb(color: &AbsoluteColor) -> Color {
    Color::new(color.to_srgb())
}

/// A computed color in sRGB, `currentcolor` being `style`'s `color`
#[inline]
pub(crate) fn color(style: &ComputedStyle, color: &ComputedColor) -> Color {
    match color {
        ComputedColor::Absolute(c) => srgb(c),
        ComputedColor::CurrentColor => srgb(style.color()),
        _ => srgb(&color.resolve(style.color())),
    }
}

/// A computed color in its own color space, with what it says nothing of (`none`) as missing
pub(crate) fn dynamic_color(style: &ComputedStyle, color: &ComputedColor) -> DynamicColor {
    let resolved;
    let absolute = match color {
        ComputedColor::Absolute(c) => c,
        ComputedColor::CurrentColor => style.color(),
        _ => {
            resolved = color.resolve(style.color());
            &resolved
        }
    };
    let cs = match absolute.space {
        Space::Legacy | Space::Srgb => ColorSpaceTag::Srgb,
        Space::Hsl => ColorSpaceTag::Hsl,
        Space::Hwb => ColorSpaceTag::Hwb,
        Space::SrgbLinear => ColorSpaceTag::LinearSrgb,
        Space::XyzD50 => ColorSpaceTag::XyzD50,
        Space::XyzD65 => ColorSpaceTag::XyzD65,
        Space::DisplayP3 => ColorSpaceTag::DisplayP3,
        Space::A98Rgb => ColorSpaceTag::A98Rgb,
        Space::ProphotoRgb => ColorSpaceTag::ProphotoRgb,
        Space::Rec2020 => ColorSpaceTag::Rec2020,
        Space::Lab => ColorSpaceTag::Lab,
        Space::Lch => ColorSpaceTag::Lch,
        Space::Oklab => ColorSpaceTag::Oklab,
        Space::Oklch => ColorSpaceTag::Oklch,
        Space::DisplayP3Linear => return DynamicColor::from_alpha_color(srgb(absolute)),
    };
    let mut missing = Missing::default();
    for component in 0..4 {
        if absolute.missing & (1 << component) != 0 {
            missing.insert(component);
        }
    }
    DynamicColor {
        cs,
        flags: Flags::from_missing(missing),
        components: [absolute.c0, absolute.c1, absolute.c2, absolute.alpha],
    }
}

/// A computed color in sRGB, `currentcolor` being `current`
#[inline]
pub(crate) fn color_against(color: &ComputedColor, current: &AbsoluteColor) -> Color {
    srgb(&color.resolve(current))
}

/// acrender: whether `style`'s box prints economically: the document is being printed without
/// background graphics and the box is `print-color-adjust: economy` (Chrome's
/// `ShouldForceWhiteBackgroundForPrintEconomy`): its backgrounds print white, its light text darker
pub(crate) fn prints_economy(doc: &acdom::BaseDocument, style: &ComputedStyle) -> bool {
    use acss::properties::keywords::PrintColorAdjust;
    doc.printing().is_some_and(|printing| !printing.backgrounds)
        && *style.groups.print_color_adjust() == PrintColorAdjust::Economy
}

/// `style`'s `color` in sRGB
#[inline]
pub(crate) fn current_color(style: &ComputedStyle) -> Color {
    srgb(style.color())
}

/// The used px of a computed length of `style`: times its effective zoom
#[inline]
pub(crate) fn zoomed(style: &ComputedStyle, px: f32) -> f32 {
    px * style.effective_zoom()
}
