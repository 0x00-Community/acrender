//! acrender: a gradient that is tiled as one picture that repeats, as in Chrome. A dot grid or graph paper has
//! thousands of tiles, too many to fill one by one, and tiles that do not end between pixels would show their seams.

use kurbo::{Affine, Point, Size, Vec2};
use peniko::{
    Blob, Color, Extend, Gradient, GradientKind, ImageAlphaType, ImageBrush, ImageData,
    ImageFormat, ImageQuality, ImageSampler,
};

/// The most pixels a picture has
const MOST_PIXELS: f64 = (1 << 20) as f64;

/// The longest side of a picture of more than one tile, to have them end between pixels
const MOST_OF_MANY: f64 = 256.0;

/// How far from a whole number of pixels tiles may end
const WHOLE: f64 = 1e-3;

/// How many places a pixel that shows whole tiles is the mean of, on a side
const PLACES: u32 = 8;

/// One axis of the picture
#[derive(Clone, Copy, Debug, PartialEq)]
struct Axis {
    /// from one tile to the next
    stride: f64,
    /// where the picture starts, from the start of a tile: where a pixel of the target does
    start: f64,
    /// a pixel of the picture
    step: f64,
    pixels: u32,
    /// places in a pixel to take the mean of
    places: u32,
}

impl Axis {
    /// For tiles `stride` apart, the first at `at` in device px, of which there are `scale` in a unit
    fn new(stride: f64, at: f64, scale: f64) -> Self {
        let length = stride * scale;
        let whole = |tiles: &u32| {
            let length = length * f64::from(*tiles);
            (length - length.round()).abs() < WHOLE && length >= 1.0
        };
        let most = (MOST_OF_MANY / length).clamp(1.0, MOST_OF_MANY) as u32;
        let (tiles, pixels) = match (1..=most).find(whole) {
            Some(tiles) => (tiles, (length * f64::from(tiles)).round()),
            None => (1, length.ceil().max(1.0)),
        };
        Self {
            stride,
            start: (at.floor() - at) / scale,
            step: stride * f64::from(tiles) / pixels,
            pixels: pixels.min(f64::from(u32::MAX)) as u32,
            places: if length < 1.0 { PLACES } else { 1 },
        }
    }

    /// Fewer and larger pixels
    fn coarser(self, times: f64) -> Self {
        let pixels = (f64::from(self.pixels) / times).floor().max(1.0);
        Self {
            step: self.step * f64::from(self.pixels) / pixels,
            pixels: pixels as u32,
            ..self
        }
    }

    /// Where in its tile a place in a pixel is
    fn place(self, pixel: u32, place: u32) -> f64 {
        let within = (f64::from(place) + 0.5) / f64::from(self.places);
        (self.start + (f64::from(pixel) + within) * self.step).rem_euclid(self.stride)
    }
}

/// The picture of `gradient` (its own space put into a tile by `own`) in tiles of `size` that are `stride` apart, and
/// where it is from the start of a tile. `transform` puts the tiles on the target.
pub(crate) fn repeated(
    gradient: &Gradient,
    own: Affine,
    size: Size,
    stride: Vec2,
    transform: Affine,
) -> Option<(ImageBrush, Affine)> {
    let [a, b, c, d, e, f] = transform.as_coeffs();
    // (turned, the pixels of the picture are nowhere those of the target)
    let straight = b == 0.0 && c == 0.0 && a > 0.0 && d > 0.0;
    let at = if straight { (e, f) } else { (0.0, 0.0) };
    let axis = |stride: f64, at: f64, scale: f64| {
        let fine = stride > 0.0 && scale > 0.0 && (stride * scale).is_finite() && at.is_finite();
        fine.then(|| Axis::new(stride, at, scale))
    };
    let mut x = axis(stride.x, at.0, a.hypot(b))?;
    let mut y = axis(stride.y, at.1, c.hypot(d))?;
    let pixels = f64::from(x.pixels) * f64::from(y.pixels);
    if pixels > MOST_PIXELS {
        let times = (pixels / MOST_PIXELS).sqrt();
        x = x.coarser(times);
        y = y.coarser(times);
        // (a side that has one pixel gets no shorter)
        x = x.coarser((f64::from(x.pixels) * f64::from(y.pixels) / MOST_PIXELS).max(1.0));
        y = y.coarser((f64::from(x.pixels) * f64::from(y.pixels) / MOST_PIXELS).max(1.0));
    }

    let ramp = Ramp::new(gradient, own);
    let count = x.places * y.places;
    let mut data = Vec::with_capacity(x.pixels as usize * y.pixels as usize * 4);
    for row in 0..y.pixels {
        for column in 0..x.pixels {
            let mut sum = [0.0; 4];
            for place in 0..count {
                let at = Point::new(
                    x.place(column, place % x.places),
                    y.place(row, place / x.places),
                );
                if at.x < size.width && at.y < size.height {
                    let color = ramp.at(at);
                    sum = std::array::from_fn(|i| sum[i] + color[i]);
                }
            }
            data.extend(straight_alpha(sum.map(|c| c / count as f32)));
        }
    }
    let brush = ImageBrush {
        image: ImageData {
            data: Blob::from(data),
            format: ImageFormat::Rgba8,
            alpha_type: ImageAlphaType::Alpha,
            width: x.pixels,
            height: y.pixels,
        },
        sampler: ImageSampler {
            x_extend: Extend::Repeat,
            y_extend: Extend::Repeat,
            quality: ImageQuality::Medium,
            alpha: 1.0,
        },
    };
    let place = Affine::translate((x.start, y.start)) * Affine::scale_non_uniform(x.step, y.step);
    Some((brush, place))
}

/// Whether tiles `stride` apart that `transform` puts on the target all start between pixels
pub(crate) fn ends_between_pixels(stride: Vec2, transform: Affine) -> bool {
    let [a, b, c, d, e, f] = transform.as_coeffs();
    let whole = |v: f64| (v - v.round()).abs() < WHOLE;
    b == 0.0 && c == 0.0 && [a * stride.x, d * stride.y, e, f].into_iter().all(whole)
}

fn straight_alpha([r, g, b, alpha]: [f32; 4]) -> [u8; 4] {
    let of = |c: f32| if alpha > 0.0 { c / alpha } else { 0.0 };
    [of(r), of(g), of(b), alpha].map(|c| (c * 255.0).round() as u8)
}

/// The colors of a gradient by place
struct Ramp {
    into_own: Affine,
    kind: GradientKind,
    repeating: bool,
    /// offsets and premultiplied sRGB
    stops: Vec<(f64, [f32; 4])>,
}

impl Ramp {
    fn new(gradient: &Gradient, own: Affine) -> Self {
        let stops = gradient.stops.iter().map(|stop| {
            let color: Color = stop.color.to_alpha_color();
            let color = color.premultiply().components;
            (f64::from(stop.offset), color.map(|c| c.clamp(0.0, 1.0)))
        });
        Self {
            into_own: own.inverse(),
            kind: gradient.kind,
            repeating: gradient.extend == Extend::Repeat,
            stops: stops.collect(),
        }
    }

    fn at(&self, place: Point) -> [f32; 4] {
        let place = self.into_own * place;
        let offset = match &self.kind {
            GradientKind::Linear(line) => {
                let along = line.end - line.start;
                (place - line.start).dot(along) / along.hypot2()
            }
            GradientKind::Radial(circles) => {
                let (inner, outer) = (circles.start_radius, circles.end_radius);
                let from = place.distance(circles.start_center) - f64::from(inner);
                from / f64::from(outer - inner)
            }
            GradientKind::Sweep(sweep) => {
                let angle = (place - sweep.center)
                    .atan2()
                    .rem_euclid(std::f64::consts::TAU);
                let (start, end) = (f64::from(sweep.start_angle), f64::from(sweep.end_angle));
                (angle - start) / (end - start)
            }
        };
        // of two colors that meet in a place it is the second one's, and rounding does not make it now one, now the
        // other
        let offset = offset + 1e-6;
        let offset = match self.repeating {
            true => offset.rem_euclid(1.0),
            false => offset.clamp(0.0, 1.0),
        };
        let after = self.stops.partition_point(|(at, _)| *at <= offset);
        let (Some((start, from)), Some((end, to))) = (
            self.stops.get(after.saturating_sub(1)),
            self.stops.get(after).or(self.stops.last()),
        ) else {
            return [0.0; 4];
        };
        match end > start && offset > *start {
            true => {
                let part = ((offset - start) / (end - start)) as f32;
                std::array::from_fn(|i| from[i] + (to[i] - from[i]) * part)
            }
            false => *from,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_end_between_pixels_when_some_of_them_do() {
        let of = |stride, at, scale| {
            let axis = Axis::new(stride, at, scale);
            (axis.pixels, axis.step * f64::from(axis.pixels), axis.start)
        };
        assert_eq!(of(20.0, 8.0, 1.0), (20, 20.0, 0.0));
        assert_eq!(of(10.5, 8.0, 1.0), (21, 21.0, 0.0));
        assert_eq!(of(10.0, 8.5, 1.25), (25, 20.0, -0.4));
        assert_eq!(of(0.2, 0.0, 1.0), (1, 1.0, 0.0));
        assert_eq!(of(300.3, 0.0, 1.0), (301, 300.3, 0.0));
        assert_eq!(of(std::f64::consts::PI, 0.0, 1.0).0, 4);
    }

    #[test]
    fn a_picture_is_never_too_large() {
        let gradient = Gradient::new_linear((0.0, 0.0), (1.0, 0.0))
            .with_stops([Color::BLACK, Color::WHITE].as_slice());
        for (width, height) in [(1e4, 1e4), (1e9, 0.5), (1.0, 1e9), (1e300, 1e-300)] {
            let stride = Vec2::new(width, height);
            let size = stride.to_size();
            let own = Affine::IDENTITY;
            let (brush, _) = repeated(&gradient, own, size, stride, own).unwrap();
            let pixels = u64::from(brush.image.width) * u64::from(brush.image.height);
            assert!(
                (1..=1 << 20).contains(&pixels),
                "{width} x {height}: {pixels}"
            );
        }
    }

    #[test]
    fn a_picture_has_the_colors_in_the_middle_of_its_pixels() {
        let (red, blue) = (Color::from_rgb8(255, 0, 0), Color::from_rgb8(0, 0, 255));
        let halves = [(0.0, red), (0.5, red), (0.5, blue), (1.0, blue)];
        let halves = Gradient::new_linear((0.0, 0.0), (4.0, 0.0)).with_stops(halves.as_slice());
        let (size, stride) = (Size::new(4.0, 1.0), Vec2::new(5.0, 1.0));
        let row = |at: f64| {
            let to = Affine::translate((at, 0.0));
            let (brush, _) = repeated(&halves, Affine::IDENTITY, size, stride, to).unwrap();
            let name = |px: &[u8; 4]| match px {
                [255, 0, 0, 255] => 'r',
                [0, 0, 255, 255] => 'b',
                [_, _, _, 0] => ' ',
                _ => '?',
            };
            let pixels = brush.image.data.data().as_chunks::<4>().0;
            pixels.iter().map(name).collect::<String>()
        };
        assert_eq!(row(0.0), "rrbb ");
        assert_eq!(row(7.0), "rrbb ");
        assert_eq!(row(7.25), "rrbb ");
        assert_eq!(row(7.75), " rrbb");
    }
}
