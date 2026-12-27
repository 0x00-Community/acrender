//! The effects that are of the pixels around a pixel, or of where it is

use kurbo::{Affine, Point, Rect, Vec2};

use super::{Picture, premultiplied};
use crate::filter::pixels::{dot, unit};
use crate::filter::{
    Arithmetic, Convolution, Displacement, Lattice, LightSource, Lighting, Morphology, PastEdges, Turbulence, light, of_light, pixels_of, scale_of,
};

/// How much the cosine of an angle changes over the edge of a spotlight's cone
const CONE_EDGE: f32 = 0.016;

impl Picture {
    fn at(&self, x: i64, y: i64) -> [f32; 4] {
        let (width, height) = (self.size.0 as i64, self.size.1 as i64);
        match (0..width).contains(&x) && (0..height).contains(&y) {
            true => self.pixels[(y * width + x) as usize],
            false => [0.0; 4],
        }
    }

    /// Makes each pixel what `of` says of the place it has
    fn made(&mut self, of: impl Fn(i64, i64) -> [f32; 4]) {
        let width = self.size.0.max(1);
        self.pixels = (0..self.pixels.len()).map(|i| of((i % width) as i64, (i / width) as i64)).collect();
    }

    /// Lets `work` work on premultiplied light instead of sRGB values when `linear`
    fn in_light(&mut self, linear: bool, work: impl FnOnce(&mut Self)) {
        if !linear {
            return work(self);
        }
        self.recolour(|[r, g, b, a]| [light(r), light(g), light(b), a]);
        work(self);
        self.recolour(|[r, g, b, a]| [of_light(r), of_light(g), of_light(b), a]);
    }

    pub(super) fn morphology(&mut self, morphology: &Morphology, units: Affine) {
        let mut lines = morphology.lines(units).peekable();
        if lines.peek().is_none() {
            return;
        }
        let better = if morphology.dilates { f32::max } else { f32::min };
        self.in_light(morphology.linear, |this| {
            for (step, radius) in lines {
                let from = this.clone();
                this.made(|x, y| {
                    let samples = (-radius..=radius).map(|i| from.between(Vec2::new(x as f64, y as f64) + step * f64::from(i)));
                    samples.reduce(|a, b| std::array::from_fn(|c| better(a[c], b[c]))).unwrap_or_default()
                });
            }
        });
    }

    /// The colour at `at`, between the pixels around it if need be
    fn between(&self, at: Vec2) -> [f32; 4] {
        // as good as on a pixel
        let at = if (at - at.round()).hypot() < 1e-6 { at.round() } else { at };
        let corner = at.floor();
        let (fx, fy) = ((at.x - corner.x) as f32, (at.y - corner.y) as f32);
        let mut sum = [0.0; 4];
        for (dx, dy, part) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            if part > 0.0 {
                super::add(&mut sum, &self.at(corner.x as i64 + dx, corner.y as i64 + dy), part);
            }
        }
        sum
    }

    pub(super) fn convolve(&mut self, convolution: &Convolution, units: Affine) {
        let columns = i64::from(convolution.columns.max(1));
        let within = Pixels::of(units.transform_rect_bbox(convolution.within));
        let target = (i64::from(convolution.target.0), i64::from(convolution.target.1));
        self.in_light(convolution.linear, |this| {
            let from = this.clone();
            this.made(|x, y| {
                let mut sum = [0.0f32; 4];
                for (i, k) in convolution.kernel.iter().enumerate() {
                    let (j, i) = (i as i64 % columns, i as i64 / columns);
                    let Some((x, y)) = within.past(x + j - target.0, y + i - target.1, convolution.past) else { continue };
                    let px = from.at(x, y);
                    let px = if convolution.keeps_alpha { straight(px) } else { px };
                    super::add(&mut sum, &px, *k);
                }
                let [r, g, b, a] = sum.map(|v| (v + convolution.bias).clamp(0.0, 1.0));
                match convolution.keeps_alpha {
                    true => premultiplied([r, g, b, from.at(x, y)[3]]),
                    false => [r.min(a), g.min(a), b.min(a), a],
                }
            });
        });
    }

    pub(super) fn displace(&mut self, displacement: &Displacement, units: Affine, map: Option<&Self>) {
        let [a, b, c, d, _, _] = units.as_coeffs().map(|v| v as f32);
        let from = self.clone();
        self.made(|x, y| {
            let by = straight(map.map_or([0.0; 4], |map| map.at(x, y)));
            let [dx, dy] = displacement.channels.map(|channel| {
                let value = by[channel.min(3) as usize];
                let value = if displacement.linear && channel < 3 { light(value) } else { value };
                (value - 0.5) * displacement.scale
            });
            let (x, y) = (x as f32 + 0.5 + a * dx + c * dy, y as f32 + 0.5 + b * dx + d * dy);
            from.at(x.floor() as i64, y.floor() as i64)
        });
    }

    pub(super) fn arithmetic(&mut self, arithmetic: &Arithmetic, with: Option<&Self>) {
        let (linear, [k1, k2, k3, k4]) = (arithmetic.linear, arithmetic.k);
        let mut with = with.cloned();
        if let Some(with) = with.as_mut().filter(|_| linear) {
            with.recolour(|[r, g, b, a]| [light(r), light(g), light(b), a]);
        }
        self.in_light(linear, |this| {
            let from = this.clone();
            this.made(|x, y| {
                let (a, b) = (from.at(x, y), with.as_ref().map_or([0.0; 4], |with| with.at(x, y)));
                let [r, g, b, a] = std::array::from_fn(|c| (k1 * a[c] * b[c] + k2 * a[c] + k3 * b[c] + k4).clamp(0.0, 1.0));
                [r.min(a), g.min(a), b.min(a), a]
            });
        });
    }

    pub(super) fn turbulence(&mut self, turbulence: &Turbulence, units: Affine) {
        let (lattice, back) = (turbulence.lattice(), units.inverse());
        let (frequency, stitch) = turbulence.stitched();
        self.made(|x, y| {
            let at = back * Point::new(x as f64 + 0.5, y as f64 + 0.5);
            if !at.is_finite() {
                return [0.0; 4];
            }
            // the noise of a point is that half a unit on, as Chrome has it
            let at = [(at.x + 0.5) as f32 * frequency[0], (at.y + 0.5) as f32 * frequency[1]];
            let [r, g, b, a] = std::array::from_fn(|component| {
                let value = lattice.sum(component, at, turbulence, stitch);
                let value = if turbulence.fractal { (value + 1.0) / 2.0 } else { value };
                let value = value.clamp(0.0, 1.0);
                if turbulence.linear && component < 3 { of_light(value) } else { value }
            });
            premultiplied([r, g, b, a])
        });
    }

    pub(super) fn lit(&mut self, lighting: &Lighting, units: Affine) {
        let height = lighting.height * scale_of(units) as f32;
        let from = lighting.from.placed(units);
        let within = Pixels::of(units.transform_rect_bbox(lighting.within));
        let color = if lighting.linear { lighting.color.map(light) } else { lighting.color };
        let surface = self.clone();
        self.made(|x, y| {
            let a = |dx: i64, dy: i64| within.past(x + dx, y + dy, PastEdges::Duplicate).map_or(0.0, |(x, y)| surface.at(x, y)[3]);
            let across = (a(1, -1) + 2.0 * a(1, 0) + a(1, 1)) - (a(-1, -1) + 2.0 * a(-1, 0) + a(-1, 1));
            let down = (a(-1, 1) + 2.0 * a(0, 1) + a(1, 1)) - (a(-1, -1) + 2.0 * a(0, -1) + a(1, -1));
            let normal = unit([-height * across / 4.0, -height * down / 4.0, 1.0]);
            let at = [x as f32 + 0.5, y as f32 + 0.5, height * a(0, 0)];
            let (to_light, share) = from.seen_from(at);
            let lit = match lighting.shine {
                None => dot(normal, to_light).max(0.0),
                Some(shine) => dot(normal, unit([to_light[0], to_light[1], to_light[2] + 1.0])).max(0.0).powf(shine),
            };
            let [r, g, b] = color.map(|c| (c * share * lit * lighting.strength).clamp(0.0, 1.0));
            let a = if lighting.shine.is_some() { r.max(g).max(b) } else { 1.0 };
            if a <= 0.0 {
                return [0.0; 4];
            }
            let encoded = |c: f32| if lighting.linear { of_light(c / a) } else { c / a };
            premultiplied([encoded(r), encoded(g), encoded(b), a])
        });
    }
}

fn straight([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    if a > 0.0 { [r / a, g / a, b / a, a] } else { [0.0; 4] }
}

/// Those of a rectangle
#[derive(Clone, Copy)]
struct Pixels {
    start: [i64; 2],
    end: [i64; 2],
}

impl Pixels {
    fn of(area: Rect) -> Self {
        let [x0, y0, x1, y1] = pixels_of(area).map(i64::from);
        Self { start: [x0, y0], end: [x1, y1] }
    }

    /// The pixel that is read for the one at `(x, y)`
    fn past(self, x: i64, y: i64, past: PastEdges) -> Option<(i64, i64)> {
        let along = |at: i64, axis: usize| {
            let (start, end) = (self.start[axis], self.end[axis]);
            match past {
                _ if start >= end => None,
                PastEdges::Clear => Some(at),
                PastEdges::Duplicate => Some(at.clamp(start, end - 1)),
                PastEdges::Wrap => Some((at - start).rem_euclid(end - start) + start),
            }
        };
        Some((along(x, 0)?, along(y, 1)?))
    }
}

impl Lattice {
    /// The noise of `component` at `at`, in lattice units, all octaves of it
    fn sum(&self, component: usize, mut at: [f32; 2], turbulence: &Turbulence, mut stitch: Option<[i32; 2]>) -> f32 {
        let (mut sum, mut ratio) = (0.0, 1.0);
        for _ in 0..turbulence.octaves.min(Turbulence::MOST_OCTAVES) {
            let noise = self.noise(component, at, stitch);
            sum += if turbulence.fractal { noise } else { noise.abs() } / ratio;
            at = at.map(|v| v * 2.0);
            ratio *= 2.0;
            stitch = stitch.map(|sides| sides.map(|side| side.saturating_mul(2)));
        }
        sum
    }

    fn noise(&self, component: usize, at: [f32; 2], stitch: Option<[i32; 2]>) -> f32 {
        let corner = at.map(f32::floor);
        let [rx, ry] = [at[0] - corner[0], at[1] - corner[1]];
        let index = |axis: usize, next: i32| {
            let mut cell = (corner[axis] as i32).wrapping_add(next);
            if let Some(sides) = stitch
                && cell >= sides[axis]
            {
                cell -= sides[axis];
            }
            (cell & 255) as usize
        };
        let order = |i: usize| usize::from(self.order[i & 255]);
        let gradient = |x: i32, y: i32| {
            let [gx, gy] = self.gradients[component][order(order(index(0, x)) + index(1, y))];
            gx * (rx - x as f32) + gy * (ry - y as f32)
        };
        let curve = |t: f32| t * t * (3.0 - 2.0 * t);
        let (sx, sy) = (curve(rx), curve(ry));
        let mix = |a: f32, b: f32, part: f32| a + part * (b - a);
        mix(mix(gradient(0, 0), gradient(1, 0), sx), mix(gradient(0, 1), gradient(1, 1), sx), sy)
    }
}

impl LightSource {
    /// Where it is from `at`, and how much of it gets there
    fn seen_from(self, at: [f32; 3]) -> ([f32; 3], f32) {
        let to = |light: [f32; 3]| unit([light[0] - at[0], light[1] - at[1], light[2] - at[2]]);
        match self {
            Self::Distant(to) => (to, 1.0),
            Self::Point(light) => (to(light), 1.0),
            Self::Spot { at: light, along, focus, cone } => {
                let to = to(light);
                let cos = -dot(to, along);
                let share = if cos < cone { 0.0 } else { cos.max(0.0).powf(focus) * ((cos - cone) / CONE_EDGE).min(1.0) };
                (to, share)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::filter::{Filter, FilterEffect};

    /// `size` by `size` of white where `of` says, and transparent elsewhere
    fn picture(size: usize, of: impl Fn(i64, i64) -> bool) -> Picture {
        let mut picture = Picture { size: (size, size), pixels: vec![[0.0; 4]; size * size] };
        picture.made(|x, y| if of(x, y) { [1.0; 4] } else { [0.0; 4] });
        picture
    }

    fn through(mut picture: Picture, effect: impl Into<FilterEffect>, units: Affine, others: &[Picture]) -> Picture {
        let filter: Filter = [effect.into()].into_iter().collect();
        picture.apply(&filter, units, others);
        picture
    }

    fn count(picture: &Picture) -> usize {
        picture.pixels.iter().filter(|px| px[3] > 0.5).count()
    }

    #[test]
    fn a_square_grows_and_shrinks_along_the_axes_of_the_layer() {
        let square = |x: i64, y: i64| (10..20).contains(&x) && (10..20).contains(&y);
        let by = |x: f32, y: f32, dilates, units| count(&through(picture(30, square), Morphology { x, y, dilates, linear: false }, units, &[]));
        assert_eq!(by(2.0, 1.0, true, Affine::IDENTITY), 14 * 12);
        assert_eq!(by(2.0, 1.0, false, Affine::scale(2.0)), 2 * 6);
        assert_eq!(by(2.0, 0.0, true, Affine::rotate(std::f64::consts::FRAC_PI_2)), 10 * 14, "a quarter turned");
        assert_eq!(by(0.4, f32::NAN, true, Affine::IDENTITY), 100, "less than half a pixel and nonsense");
        assert_eq!(by(3.0, 3.0, true, Affine::scale(0.0)), 100);
        // as far as anything is looked for, which ends
        assert_eq!(by(f32::MAX, 0.0, true, Affine::IDENTITY), 10 * 30);
    }

    #[test]
    fn a_kernel_reads_what_its_mode_says_past_the_edges() {
        let left = |x: i64, _: i64| x < 2;
        let by = |past, columns: u32, kernel: Vec<f32>, within| {
            let convolution = Convolution { kernel, columns, target: (1, 0), bias: 0.0, past, within, keeps_alpha: false, linear: false };
            through(picture(8, left), convolution, Affine::IDENTITY, &[]).pixels[..8].iter().map(|px| px[3]).collect::<Vec<_>>()
        };
        let all = Rect::new(0.0, 0.0, 8.0, 8.0);
        let (o, i) = (0.0, 1.0);
        assert_eq!(by(PastEdges::Clear, 2, vec![1.0, 0.0], all), [o, i, i, o, o, o, o, o]);
        assert_eq!(by(PastEdges::Duplicate, 2, vec![1.0, 0.0], all), [i, i, i, o, o, o, o, o]);
        assert_eq!(by(PastEdges::Wrap, 3, vec![0.0, 0.0, 1.0], all), [i, o, o, o, o, o, o, i]);
        assert_eq!(by(PastEdges::Wrap, 3, vec![0.0, 0.0, 1.0], Rect::ZERO), [o; 8], "of nothing");
    }

    #[test]
    fn a_missing_map_is_transparent_and_moves_by_half() {
        let one = |x: i64, y: i64| (x, y) == (4, 4);
        let displacement = Displacement { map: Arc::default(), scale: 4.0, channels: [0, 9], linear: true };
        let moved = through(picture(9, one), displacement, Affine::IDENTITY, &[]);
        assert_eq!(moved.at(6, 6), [1.0; 4]);
        assert_eq!(count(&moved), 1);
    }

    #[test]
    fn noise_has_an_end_and_no_place_for_nonsense() {
        let noise = |frequency: [f32; 2], octaves, seed, stitch| Turbulence { frequency, octaves, seed, fractal: true, stitch, linear: false };
        let all = |t: Turbulence, units| through(picture(5, |_, _| false), t, units, &[]).pixels.iter().flatten().all(|v| (0.0..=1.0).contains(v));
        for seed in [0, -1, i32::MIN, i32::MAX] {
            assert!(all(noise([0.3; 2], u32::MAX, seed, None), Affine::IDENTITY), "{seed}");
        }
        assert!(all(noise([f32::MAX, 1e9], 9, 1, Some([f32::MAX; 2])), Affine::IDENTITY));
        assert!(all(noise([0.1; 2], 2, 1, None), Affine::scale(0.0)));
        // it starts again after the tile
        let tiled = through(picture(20, |_, _| false), noise([0.43; 2], 2, 3, Some([10.0; 2])), Affine::IDENTITY, &[]);
        let off = |x: i64, y: i64| (0..4).map(|c| (tiled.at(x, y)[c] - tiled.at(x + 10, y + 10)[c]).abs()).fold(0.0, f32::max);
        assert!((0..6).all(|i| off(i, 5 - i) < 1e-4));
    }

    #[test]
    fn a_slope_that_faces_the_light_is_brighter() {
        let within = Rect::new(0.0, 0.0, 9.0, 9.0);
        let from = LightSource::distant(180.0, 45.0);
        let lighting = Lighting { height: 1.0, strength: 1.0, shine: None, from, color: [1.0; 3], linear: false, within };
        let lit = through(picture(9, |x, _| x >= 4), lighting, Affine::IDENTITY, &[]);
        let at = |x: i64| lit.at(x, 4)[0];
        assert!(at(4) > at(1) + 0.1 && at(1) == at(0) && at(7) == at(8), "{:?}", [0, 1, 4, 7, 8].map(at));
        let sharp = through(picture(9, |x, _| x >= 4), Lighting { height: 1e30, ..lighting }, Affine::scale(1e9), &[]);
        assert!(sharp.pixels.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
    }
}
