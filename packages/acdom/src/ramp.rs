//! acrender: gradients in any color space for a compositor that only mixes in sRGB: between two
//! stops there are as many more as it takes to look the same

use acde_scene::peniko::color::{
    ColorSpaceTag, DynamicColor, HueDirection, Srgb, gradient, gradient_unpremultiplied,
};
use acde_scene::peniko::{ColorStop, InterpolationAlphaSpace};

/// How far apart two colors may be (in Oklab) and still look the same
const TOLERANCE: f32 = 0.004;

/// How the colors between two stops are found
#[derive(Clone, Copy, Debug)]
pub struct Mixing {
    pub space: ColorSpaceTag,
    pub hue: HueDirection,
    pub alpha: InterpolationAlphaSpace,
}

impl Mixing {
    /// `stops` (in order of their offsets) for mixing in sRGB
    pub fn in_srgb(self, stops: impl IntoIterator<Item = ColorStop>) -> Vec<ColorStop> {
        let mut out: Vec<ColorStop> = Vec::new();
        for stop in stops {
            if let Some(last) = out.last().copied()
                && self.space != ColorSpaceTag::Srgb
                && stop.offset > last.offset
            {
                self.between(last, stop, &mut out);
            }
            out.push(stop);
        }
        out
    }

    fn between(self, from: ColorStop, to: ColorStop, out: &mut Vec<ColorStop>) {
        let mut add = |t: f32, color: DynamicColor| {
            if t > 0.0 && t < 1.0 {
                out.push(ColorStop {
                    offset: from.offset + (to.offset - from.offset) * t,
                    color,
                });
            }
        };
        let (a, b, space, hue) = (from.color, to.color, self.space, self.hue);
        match self.alpha {
            InterpolationAlphaSpace::Premultiplied => {
                for (t, color) in gradient::<Srgb>(a, b, space, hue, TOLERANCE) {
                    add(t, DynamicColor::from_alpha_color(color.un_premultiply()));
                }
            }
            InterpolationAlphaSpace::Unpremultiplied => {
                for (t, color) in gradient_unpremultiplied::<Srgb>(a, b, space, hue, TOLERANCE) {
                    add(t, DynamicColor::from_alpha_color(color));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use acde_scene::peniko::Color;

    fn stop(offset: f32, color: Color) -> ColorStop {
        ColorStop {
            offset,
            color: DynamicColor::from_alpha_color(color),
        }
    }

    fn at(stops: &[ColorStop], offset: f32) -> [u8; 4] {
        let after = stops.iter().position(|s| s.offset > offset).unwrap();
        let (a, b) = (stops[after - 1], stops[after]);
        let t = (offset - a.offset) / (b.offset - a.offset);
        let mix = a
            .color
            .interpolate(b.color, ColorSpaceTag::Srgb, HueDirection::Shorter);
        mix.eval(t)
            .to_alpha_color::<Srgb>()
            .to_rgba8()
            .to_u8_array()
    }

    #[test]
    fn more_stops_stand_in_for_a_color_space() {
        let mix = |space, hue| Mixing {
            space,
            hue,
            alpha: InterpolationAlphaSpace::Premultiplied,
        };
        let (red, lime) = (Color::from_rgb8(255, 0, 0), Color::from_rgb8(0, 255, 0));
        let stops = [stop(0.2, red), stop(0.6, lime), stop(0.6, red)];
        let same = mix(ColorSpaceTag::Srgb, HueDirection::Shorter).in_srgb(stops);
        assert_eq!(same, stops);
        let linear = mix(ColorSpaceTag::LinearSrgb, HueDirection::Shorter).in_srgb(stops);
        let middle = at(&linear, 0.4);
        assert!(
            middle[0].abs_diff(188) <= 2 && middle[1].abs_diff(188) <= 2,
            "{middle:?}"
        );
        assert_eq!((linear[0], linear[linear.len() - 1]), (stops[0], stops[2]));
        let around = mix(ColorSpaceTag::Hsl, HueDirection::Longer).in_srgb(stops);
        assert!(at(&around, 0.4)[2] > 250, "{:?}", at(&around, 0.4));
    }
}
