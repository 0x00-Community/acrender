use color::{AlphaColor, Srgb};

pub type Color = AlphaColor<Srgb>;

/// acrender: text colour printed on the white an economy box's background becomes (Blink's
/// `TextColorForWhiteBackground`): a colour within 255 (in 8-bit RGB distance squared) of white is
/// darkened as Blink's `Color::Dark` does, its alpha kept
pub(crate) fn text_for_white_background(color: Color) -> Color {
    let distance: i32 = rgb8(color)
        .iter()
        .map(|c| (255 - i32::from(*c)).pow(2))
        .sum();
    if distance > 65025 {
        return color;
    }
    blink_dark(color)
}

/// acrender: the 8-bit sRGB channels of `color`, as Blink holds a colour
fn rgb8(color: Color) -> [u8; 3] {
    let [r, g, b, _] = color.components;
    [r, g, b].map(|c| (c.clamp(0.0, 1.0) * 255.0).round() as u8)
}

/// acrender: `color` with each 8-bit channel scaled by `multiplier` of its brightest (`v`, 0..1)
/// as Blink's `Color::Dark` and `Color::Light` scale it: by just under 256 and truncated
fn blink_scaled(color: Color, multiplier: impl Fn(f32) -> f32) -> Color {
    let [r, g, b] = rgb8(color).map(|c| f32::from(c) / 255.0);
    let v = r.max(g).max(b);
    let m = multiplier(v);
    let scale = 256.0_f32.next_down();
    let channel = |c: f32| (m * c * scale).trunc() / 255.0;
    Color::new([channel(r), channel(g), channel(b), color.components[3]])
}

/// acrender: Blink's `Color::Dark`: the brightest channel less 0.33, the others in proportion
pub(crate) fn blink_dark(color: Color) -> Color {
    blink_scaled(color, |v| match v == 0.0 {
        true => 0.0,
        false => ((v - 0.33) / v).max(0.0),
    })
}

/// acrender: Blink's `Color::Light`: the brightest channel plus 0.33 (at most 1), the others in
/// proportion; black becomes #545454
pub(crate) fn blink_light(color: Color) -> Color {
    if rgb8(color) == [0, 0, 0] {
        let grey = f32::from(0x54_u8) / 255.0;
        return Color::new([grey, grey, grey, color.components[3]]);
    }
    blink_scaled(color, |v| (v + 0.33).min(1.0) / v)
}

/// acrender: the relative luminance of `color`'s 8-bit sRGB channels (its alpha ignored)
pub(crate) fn luminance(color: Color) -> f32 {
    let [r, g, b] = rgb8(color);
    Color::from_rgb8(r, g, b).split().0.relative_luminance()
}

/// The WCAG contrast ratio (>= 1) between two colours, matching Chrome's
/// `color_utils::GetContrastRatio`.
pub(crate) fn contrast_ratio(a: Color, b: Color) -> f32 {
    // `relative_luminance` is defined on `OpaqueColor`; discard the alpha (which
    // it ignores anyway) with `split`.
    let la = a.split().0.relative_luminance() + 0.05;
    let lb = b.split().0.relative_luminance() + 0.05;
    if la > lb { la / lb } else { lb / la }
}

/// Blend `color` towards black or white (whichever has contrast headroom)
/// just far enough to reach `target` contrast with the original, so the
/// result is visibly distinct for any input. Transparent colours pass
/// through unchanged; alpha is preserved.
#[cfg(feature = "scrollbars")]
pub(crate) fn blend_for_contrast(color: Color, target: f32) -> Color {
    let alpha = color.components[3];
    if alpha == 0.0 {
        return color;
    }
    let white = Color::new([1.0, 1.0, 1.0, alpha]);
    let black = Color::new([0.0, 0.0, 0.0, alpha]);
    let pole = if contrast_ratio(color, white) >= contrast_ratio(color, black) {
        white
    } else {
        black
    };
    // Contrast grows monotonically towards the pole: bisect the blend
    // fraction to land just past the target ratio.
    let (mut lo, mut hi) = (0.0_f32, 1.0_f32);
    for _ in 0..8 {
        let mid = (lo + hi) / 2.0;
        if contrast_ratio(color, color.lerp_rect(pole, mid)) < target {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    color.lerp_rect(pole, hi)
}
