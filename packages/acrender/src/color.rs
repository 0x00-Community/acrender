use color::{AlphaColor, Srgb};

pub type Color = AlphaColor<Srgb>;

/// acrender: text colour printed on the white an economy box's background becomes (Blink's
/// `TextColorForWhiteBackground`): a colour within 255 (in 8-bit RGB distance squared) of white is
/// darkened as Blink's `Color::Dark` does, its alpha kept
pub(crate) fn text_for_white_background(color: Color) -> Color {
    let [r, g, b, alpha] = color.components;
    let byte = |c: f32| (c.clamp(0.0, 1.0) * 255.0).round() as i32;
    let distance: i32 = [r, g, b].iter().map(|c| (255 - byte(*c)).pow(2)).sum();
    if distance > 65025 {
        return color;
    }
    let [r, g, b] = [r, g, b].map(|c| byte(c) as f32 / 255.0);
    let v = r.max(g).max(b);
    let multiplier = if v == 0.0 {
        0.0
    } else {
        ((v - 0.33) / v).max(0.0)
    };
    let scale = 256.0_f32.next_down();
    let dark = |c: f32| (multiplier * c * scale).trunc() / 255.0;
    Color::new([dark(r), dark(g), dark(b), alpha])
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
