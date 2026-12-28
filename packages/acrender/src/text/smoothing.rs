//! acrender: how the outlines of text are drawn, which on macOS and iOS is up to the system in Chrome as in every app.
//! Measured in Chrome 159 at 9 to 64 px, in Arial, Helvetica Neue and the system's font: it makes text bolder than its
//! outlines. Each edge moves out by 0.0058 of the font size, and by 0.051 px more for each quarter of the way from black to
//! white that the colour of the text is, and all of it up by the former: letters stay on the baseline. With
//! `-webkit-font-smoothing: antialiased` they are as their outlines. Either way no outline is fitted to the pixels as the
//! font says. (Up to 18 px the system has small letters, and some capitals, end on whole pixels in a way of its own, which
//! is not done here.)
//!
//! On every system the line text stands on is on a whole pixel, wherever its box and its transforms put it, as long as it
//! runs along the pixels (Skia's `SkFont::setBaselineSnap`); along the line letters are where they are.

use acdom::util::Color;
use kurbo::{Affine, Vec2};
use peniko::StyleRef;

const IS_SMOOTHED: bool = cfg!(any(target_os = "macos", target_os = "ios"));
/// Skia takes the outlines of larger text for shapes (device px)
const LARGEST: f64 = 256.0;

/// How the outlines of a run of text are drawn
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Outlines {
    pub hint: bool,
    /// How far each edge moves out
    pub grown: Vec2,
    /// How far they are from where the text is
    moved: Vec2,
    is_on_pixels: bool,
    synthetic_bold: Vec2,
}

impl Outlines {
    /// Of text of `font_size` (device px) in `color`, `synthetic_bold` being how far its edges move out for want of a bold
    /// face
    pub fn of(font_size: f64, is_smoothed: bool, synthetic_bold: Vec2, color: Color) -> Self {
        let is_on_pixels = font_size <= LARGEST;
        if !IS_SMOOTHED {
            return Self {
                hint: true,
                grown: synthetic_bold,
                moved: Vec2::ZERO,
                is_on_pixels,
                synthetic_bold,
            };
        }
        let (dilation, light) = match is_smoothed && is_on_pixels {
            true => of_system(font_size, color),
            false => (0.0, 0.0),
        };
        let each = dilation + light;
        Self {
            hint: false,
            grown: synthetic_bold + Vec2::new(each, each),
            moved: Vec2::new(0.0, -dilation),
            is_on_pixels,
            synthetic_bold,
        }
    }

    /// Those in coordinates that are shown `scale` times as large
    pub fn over(self, scale: f64) -> Self {
        Self {
            grown: self.grown / scale,
            moved: self.moved / scale,
            synthetic_bold: self.synthetic_bold / scale,
            ..self
        }
    }

    /// `at`, by which text whose line is at `baseline` comes to the screen, as its outlines are to come there
    pub fn placed(&self, at: Affine, baseline: f64) -> Affine {
        let at = match self.is_on_pixels {
            true => on_pixels(at, baseline),
            false => at,
        };
        at.pre_translate(self.moved)
    }

    /// Those of text drawn in `style`: the system makes no pen's line bolder
    pub fn in_style(self, style: &StyleRef<'_>) -> Self {
        match style {
            StyleRef::Fill(_) => self,
            StyleRef::Stroke(_) => Self {
                grown: self.synthetic_bold,
                moved: Vec2::ZERO,
                ..self
            },
        }
    }
}

/// `at` with the line at `baseline` on a whole pixel, when it runs along the pixels
fn on_pixels(at: Affine, baseline: f64) -> Affine {
    let [a, b, c, d, x, y] = at.as_coeffs();
    let to_whole = |place: f64| (place + 0.5).floor() - place;
    // (the cosine of a quarter turn is not quite 0)
    let is_none = |of: f64, beside: f64| of.abs() * 4096.0 <= beside.abs();
    let by = match (is_none(b, a), is_none(a, b)) {
        (true, false) => Vec2::new(0.0, to_whole(d * baseline + y)),
        (false, true) => Vec2::new(to_whole(c * baseline + x), 0.0),
        _ => Vec2::ZERO,
    };
    match by.is_finite() {
        true => at.then_translate(by),
        false => at,
    }
}

/// How far the edges of text move out for its size and for its colour
fn of_system(font_size: f64, color: Color) -> (f64, f64) {
    let [r, g, b, _] = color.components.map(f64::from);
    let light = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let steps = (light * 4.0).floor().clamp(0.0, 3.0);
    (0.0058 * font_size, 0.051 * steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Where Chrome 159 has the foot of an H, in a page, on a canvas and in an SVG
    #[test]
    fn text_stands_on_whole_pixels() {
        let foot = |at: Affine| {
            let kurbo::Point { x, y } = on_pixels(at, 10.0) * kurbo::Point::new(0.0, 10.0);
            (x, y)
        };
        let down = |by| foot(Affine::translate((0.3, by)));
        assert_eq!(
            [0.0, 0.25, 0.5, 0.75].map(down),
            [10.0, 10.0, 11.0, 11.0].map(|y| (0.3, y))
        );
        assert_eq!(
            foot(Affine::translate((0.3, 0.1)) * Affine::scale(1.25)),
            (0.3, 13.0)
        );
        let quarter = Affine::new([0.0, 1.0, -1.0, 0.0, 0.4, 0.3]);
        assert_eq!(foot(quarter), (-10.0, 0.3));
        assert_eq!(
            foot(quarter.then_translate(Vec2::new(0.2, 0.0))),
            (-9.0, 0.3)
        );
        let (x, _) =
            foot(Affine::rotate(std::f64::consts::FRAC_PI_2).then_translate(Vec2::new(0.4, 0.0)));
        assert!((x + 10.0).abs() < 1e-9, "{x}");
        let turned = Affine::rotate(0.1);
        assert_eq!(on_pixels(turned, 10.0), turned);
    }

    /// What Chrome 159 paints of "HOenos" in Helvetica more than its outlines cover, over their length
    #[test]
    fn text_is_as_much_bolder_as_the_system_makes_it() {
        for (color, size, grown) in [
            (0x000000, 14.0, 0.083),
            (0x000000, 32.0, 0.186),
            (0x333333, 28.0, 0.163),
            (0x777777, 28.0, 0.214),
            (0x1677ff, 14.0, 0.136),
            (0xff0000, 14.0, 0.083),
            (0x999999, 14.0, 0.186),
            (0xffffff, 14.0, 0.238),
            (0xffffff, 28.0, 0.310),
        ] {
            let [_, r, g, b] = u32::to_be_bytes(color);
            let (dilation, light) = of_system(size, Color::from_rgb8(r, g, b));
            let ours = dilation + light;
            assert!(
                (ours - grown).abs() < 0.012,
                "{color:06x} at {size}: {ours}"
            );
        }
    }
}
