//! acrender: gradients in any color space for a compositor that only mixes in sRGB: between two
//! stops there are as many more as it takes to look the same

use acde_scene::peniko::color::{
    AlphaColor, ColorSpaceTag, DynamicColor, HueDirection, Oklab, Srgb,
};
use acde_scene::peniko::{ColorStop, InterpolationAlphaSpace};

/// How far apart two colors may be (in Oklab) and still look the same
const TOLERANCE: f32 = 0.0015;

/// How often what is between two stops may be halved, whatever their colors are
const DEEPEST: u32 = 8;

/// How the colors between two stops are found
#[derive(Clone, Copy, Debug)]
pub struct Mixing {
    pub space: ColorSpaceTag,
    pub hue: HueDirection,
    pub alpha: InterpolationAlphaSpace,
}

impl Mixing {
    /// `stops` (in order of their offsets) for mixing in sRGB. What a color says nothing of it has
    /// from its neighbour, so between two others it is two colors
    pub fn in_srgb(self, stops: impl IntoIterator<Item = ColorStop>) -> Vec<ColorStop> {
        let mut out: Vec<ColorStop> = Vec::new();
        let mut last: Option<ColorStop> = None;
        for stop in stops {
            let mut end = stop.color;
            if let Some(last) = last {
                let start;
                [start, end] = self.ends(last.color, stop.color);
                let first = out.len() == 1;
                match out.last_mut() {
                    Some(known) if first => known.color = start,
                    Some(known) if alike(known.color, start) => {}
                    _ => out.push(ColorStop {
                        color: start,
                        ..last
                    }),
                }
                if self.space != ColorSpaceTag::Srgb && stop.offset > last.offset {
                    self.between(last, stop, &mut out);
                }
            }
            out.push(ColorStop { color: end, ..stop });
            last = Some(stop);
        }
        out
    }

    /// The two colors in sRGB, with what one of them lacks from the other
    fn ends(self, from: DynamicColor, to: DynamicColor) -> [DynamicColor; 2] {
        let whole = |color: DynamicColor| {
            color.cs == ColorSpaceTag::Srgb && color.flags.missing().is_empty()
        };
        if whole(from) && whole(to) {
            return [from, to];
        }
        let straight = self.alpha == InterpolationAlphaSpace::Unpremultiplied;
        [0.0, 1.0].map(|t| {
            let color: AlphaColor<Srgb> = if straight {
                let mix = from.interpolate_unpremultiplied(to, self.space, self.hue);
                mix.eval(t).to_alpha_color()
            } else {
                let mix = from.interpolate(to, self.space, self.hue);
                mix.eval(t).to_alpha_color()
            };
            DynamicColor::from_alpha_color(color)
        })
    }

    fn between(self, from: ColorStop, to: ColorStop, out: &mut Vec<ColorStop>) {
        let (space, hue) = (self.space, self.hue);
        let straight = self.alpha == InterpolationAlphaSpace::Unpremultiplied;
        let mix = from.color.interpolate(to.color, space, hue);
        let straight_mix = (from.color).interpolate_unpremultiplied(to.color, space, hue);
        let at = |t: f32| -> AlphaColor<Srgb> {
            match straight {
                true => straight_mix.eval(t).to_alpha_color(),
                false => mix.eval(t).to_alpha_color(),
            }
        };
        let halfway = |a: AlphaColor<Srgb>, b: AlphaColor<Srgb>| match straight {
            true => a.lerp_rect(b, 0.5).premultiply(),
            false => a.premultiply().lerp_rect(b.premultiply(), 0.5),
        };
        let parts = 1_u32 << DEEPEST;
        let mut open = vec![(0_u32, parts, at(0.0), at(1.0))];
        while let Some((start, end, a, b)) = open.pop() {
            let middle = start.midpoint(end);
            let color = at(middle as f32 / parts as f32);
            let far = || {
                let (color, halfway) = (color.premultiply(), halfway(a, b));
                (color.convert::<Oklab>()).difference(halfway.convert()) > TOLERANCE
            };
            // a curve may cross the line in the middle; what is not a number is not far
            if end - start > 1 && (end - start > parts / 4 || far()) {
                open.push((middle, end, color, b));
                open.push((start, middle, a, color));
            } else if end < parts {
                let part = end as f32 / parts as f32;
                out.push(ColorStop {
                    offset: from.offset + (to.offset - from.offset) * part,
                    color: DynamicColor::from_alpha_color(b),
                });
            }
        }
    }
}

/// Whether nobody sees that the two colors in sRGB are not the same
fn alike(a: DynamicColor, b: DynamicColor) -> bool {
    let near = |(a, b): (f32, f32)| (a - b).abs() < 1e-3;
    a.components.into_iter().zip(b.components).all(near)
}

#[cfg(test)]
mod tests {
    use super::*;
    use acde_scene::peniko::Color;
    use acde_scene::peniko::color::Missing;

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

    #[test]
    fn what_a_color_lacks_it_has_from_its_neighbours() {
        let mixing = Mixing {
            space: ColorSpaceTag::Srgb,
            hue: HueDirection::Shorter,
            alpha: InterpolationAlphaSpace::Premultiplied,
        };
        let mut no_red = stop(0.5, Color::new([0.0, 0.5, 0.5, 1.0]));
        no_red.color.flags.set_missing(Missing::single(0));
        let [black, white] = [Color::BLACK, Color::WHITE];
        let stops = mixing.in_srgb([stop(0.0, black), no_red, stop(1.0, white)]);
        let reds: Vec<_> = (stops.iter())
            .map(|stop| (stop.offset, stop.color.components[0]))
            .collect();
        assert_eq!(reds, [(0.0, 0.0), (0.5, 0.0), (0.5, 1.0), (1.0, 1.0)]);
        let stops = mixing.in_srgb([no_red, stop(1.0, white)]);
        assert_eq!(stops.len(), 2);
        assert_eq!(stops[0].color.components[0], 1.0);
    }

    #[test]
    fn colors_that_are_no_colors_end() {
        let wild = [f32::MAX, f32::INFINITY, f32::NAN, -1e38, 1e30];
        for (a, b) in wild.iter().zip(wild.iter().cycle().skip(1)) {
            for space in [
                ColorSpaceTag::Oklab,
                ColorSpaceTag::Hsl,
                ColorSpaceTag::LinearSrgb,
            ] {
                for alpha in [
                    InterpolationAlphaSpace::Premultiplied,
                    InterpolationAlphaSpace::Unpremultiplied,
                ] {
                    let mixing = Mixing {
                        space,
                        hue: HueDirection::Longer,
                        alpha,
                    };
                    let ends = [
                        stop(0.0, Color::new([*a, 0.0, *b, 1.0])),
                        stop(1.0, Color::new([0.0, *b, *a, 0.5])),
                    ];
                    assert!(mixing.in_srgb(ends).len() <= 257);
                }
            }
        }
    }
}
