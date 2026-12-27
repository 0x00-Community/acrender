//! A filter on pixels in memory, for a host that has no GPU to run it on. What it makes is what the host's shaders make,
//! but for rounding: colours are not premultiplied where an effect reads them, and are where they are spread

mod pixels;

use kurbo::{Affine, Vec2};
use peniko::ImageAlphaType;

use super::{DropShadow, Filter, FilterEffect, light, of_light};

/// The widest deviation, in pixels, that anything is blurred by
const MOST_SIGMA: f64 = 4096.0;

/// A deviation under this moves nothing by a step of 8 bits
const LEAST_SIGMA: f64 = 0.05;

/// A blur of twice this deviation or more is worked on a smaller picture, on which it still has this one: there is
/// nothing in it that the pixels between would show
const SMALL_SIGMA: f64 = 8.0;

/// The room around the smaller picture for all that a blur of its size spreads. One askew can be far longer than it is
/// wide, and gets no more room than this or half of the picture
const ROOM: usize = 6 * SMALL_SIGMA as usize + 1;

/// The picture of a layer: premultiplied colours, row by row
#[derive(Clone, Debug, PartialEq)]
pub struct Picture {
    size: (usize, usize),
    pixels: Vec<[f32; 4]>,
}

impl Picture {
    /// From RGBA of 8 bits. None when `bytes` are not a whole picture of that size
    pub fn from_rgba8(bytes: &[u8], (width, height): (u32, u32), alpha: ImageAlphaType) -> Option<Self> {
        let size = (width as usize, height as usize);
        if bytes.len() != size.0.checked_mul(size.1)?.checked_mul(4)? {
            return None;
        }
        let pixels = bytes.as_chunks::<4>().0.iter().map(|px| {
            let px = px.map(|v| f32::from(v) / 255.0);
            match alpha {
                ImageAlphaType::AlphaPremultiplied => px,
                ImageAlphaType::Alpha => premultiplied(px),
            }
        });
        Some(Self { size, pixels: pixels.collect() })
    }

    /// As premultiplied RGBA of 8 bits
    pub fn to_premultiplied_rgba8(&self) -> Vec<u8> {
        self.pixels.iter().flat_map(|px| px.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8)).collect()
    }

    /// `filter` on the picture, of a layer that `units` maps to its pixels. What is past its edges is transparent, and
    /// what reaches past them is cut off (see [`Filter::linear_bounds_expansion`]). `others` are of the same pixels: what
    /// [`Filter::others`] has, one that is missing is transparent
    pub fn apply(&mut self, filter: &Filter, units: Affine, others: &[Self]) {
        let mut others = others.iter();
        for effect in filter.effects() {
            match effect {
                FilterEffect::GaussianBlur(b) => self.blur(units, [b.std_deviation; 2]),
                FilterEffect::AxisBlur(b) if b.linear => {
                    self.recolour(|[r, g, b, a]| [light(r), light(g), light(b), a]);
                    self.blur(units, [b.x, b.y]);
                    self.recolour(|[r, g, b, a]| [of_light(r), of_light(g), of_light(b), a]);
                }
                FilterEffect::AxisBlur(b) => self.blur(units, [b.x, b.y]),
                FilterEffect::ColorMatrix(m) => self.recolour(|c| through(&m.0, c)),
                FilterEffect::LinearColorMatrix(m) => self.recolour(|[r, g, b, a]| {
                    let [r, g, b, a] = through(&m.0, [light(r), light(g), light(b), a]);
                    [of_light(r), of_light(g), of_light(b), a]
                }),
                FilterEffect::Transfer(t) => self.recolour(|c| {
                    std::array::from_fn(|i| {
                        let at = c[i].clamp(0.0, 1.0) * 255.0;
                        let [low, high] = [at.floor(), at.ceil()].map(|at| f32::from(t.tables[i][at as usize]));
                        (low + (high - low) * at.fract()) / 255.0
                    })
                }),
                FilterEffect::DropShadow(shadow) => self.drop_shadow(shadow, units),
                FilterEffect::Morphology(m) => self.morphology(m, units),
                FilterEffect::Convolution(c) => self.convolve(c, units),
                FilterEffect::Displacement(d) => self.displace(d, units, others.next()),
                FilterEffect::Arithmetic(a) => self.arithmetic(a, others.next()),
                FilterEffect::Turbulence(t) => self.turbulence(t, units),
                FilterEffect::Lighting(l) => self.lit(l, units),
            }
        }
    }

    /// Makes something else of every colour, not premultiplied
    fn recolour(&mut self, of: impl Fn([f32; 4]) -> [f32; 4]) {
        // most of what is filtered is transparent
        let nothing = premultiplied(of([0.0; 4]));
        for px in &mut self.pixels {
            let [r, g, b, a] = *px;
            *px = match a > 0.0 {
                true => premultiplied(of([r / a, g / a, b / a, a])),
                false => nothing,
            };
        }
    }

    fn blur(&mut self, units: Affine, deviations: [f32; 2]) {
        let wide = Covariance::of(units, deviations);
        let cell = wide.cell();
        if cell == [1, 1] {
            return self.blur_by(wide);
        }
        let wide = wide.on(cell);
        let around = self.around(wide, cell);
        let mut small = self.shrunk(cell, around);
        small.blur_by(wide);
        self.fill_from(&small, cell, around);
    }

    /// The cells that a blur by `wide` of them gets on every side of the picture
    fn around(&self, wide: Covariance, cell: [usize; 2]) -> [usize; 2] {
        let room = |along: f64, side: usize| ((along.max(0.0).sqrt() * 3.0).ceil() as usize + 1).min(ROOM.max(side / 2));
        [room(wide.xx, self.size.0 / cell[0]), room(wide.yy, self.size.1 / cell[1])]
    }

    fn blur_by(&mut self, wide: Covariance) {
        for (step, sigma) in wide.lines() {
            self.spread(step, sigma);
        }
    }

    /// The picture on cells of `cell` pixels, each pixel shared by the middles of those around it, so that it stays where
    /// it is. `around` more cells on every side take what a blur brings there, some of which it brings back
    fn shrunk(&self, cell: [usize; 2], around: [usize; 2]) -> Self {
        let size = (self.size.0.div_ceil(cell[0]) + 2 * around[0], self.size.1.div_ceil(cell[1]) + 2 * around[1]);
        let mut small = Self { size, pixels: vec![[0.0; 4]; size.0 * size.1] };
        let columns = cells(self.size.0, cell[0], around[0]);
        let rows = cells(self.size.1, cell[1], around[1]);
        let share = 1.0 / (cell[0] * cell[1]) as f32;
        let mut line = vec![[0.0f32; 4]; size.0];
        for (row, (top, part)) in self.pixels.chunks_exact(self.size.0.max(1)).zip(rows) {
            line.fill([0.0; 4]);
            for (px, (left, part)) in row.iter().zip(&columns) {
                add(&mut line[*left], px, 1.0 - part);
                add(&mut line[left + 1], px, *part);
            }
            let (above, below) = small.pixels[top * size.0..][..2 * size.0].split_at_mut(size.0);
            above.iter_mut().zip(&line).for_each(|(sum, px)| add(sum, px, (1.0 - part) * share));
            below.iter_mut().zip(&line).for_each(|(sum, px)| add(sum, px, part * share));
        }
        small
    }

    /// Makes this what `small` shows, each pixel between the middles of the cells around it (see [`Self::shrunk`])
    fn fill_from(&mut self, small: &Self, cell: [usize; 2], around: [usize; 2]) {
        let columns = cells(self.size.0, cell[0], around[0]);
        let rows = cells(self.size.1, cell[1], around[1]);
        let mixed = |a: &[f32; 4], b: &[f32; 4], part: f32| std::array::from_fn(|c| a[c] + (b[c] - a[c]) * part);
        let mut line = vec![[0.0f32; 4]; small.size.0];
        for (row, (top, part)) in self.pixels.chunks_exact_mut(self.size.0.max(1)).zip(rows) {
            let (above, below) = small.pixels[top * small.size.0..][..2 * small.size.0].split_at(small.size.0);
            line.iter_mut().zip(above.iter().zip(below)).for_each(|(px, (a, b))| *px = mixed(a, b, part));
            row.iter_mut().zip(&columns).for_each(|(px, (left, part))| *px = mixed(&line[*left], &line[left + 1], *part));
        }
    }

    /// Blurs along a line, which goes on by `step` from one sample to the next (one pixel along the axis it is nearer
    /// to), by `sigma` steps. A wide blur is several: each is twice as wide as the one before it and takes every other
    /// sample, which what is there is smooth enough for by then
    fn spread(&mut self, step: Vec2, sigma: f64) {
        if sigma.is_nan() || sigma < LEAST_SIGMA {
            return;
        }
        let (mut left, mut stride) = (sigma * sigma, 1.0);
        loop {
            let wide = 2.0 * stride;
            // one that is little wider is as good as two
            let last = left <= wide * wide * 1.5;
            self.pass(step * stride, if last { left.sqrt() / stride } else { 2.0 });
            if last {
                return;
            }
            left -= wide * wide;
            stride *= 2.0;
        }
    }

    /// One pass of [`Self::spread`], of a sample every `step`
    fn pass(&mut self, step: Vec2, sigma: f64) {
        let reach = (sigma * 3.0).ceil() as i32;
        let weights: Vec<f64> = (-reach..=reach).map(|i| (-f64::from(i * i) / (2.0 * sigma * sigma)).exp()).collect();
        let all: f64 = weights.iter().sum();
        let mut out = vec![[0.0; 4]; self.pixels.len()];
        for (i, weight) in (-reach..=reach).zip(&weights) {
            self.add_to(&mut out, step * f64::from(i), (weight / all) as f32);
        }
        self.pixels = out;
    }

    /// Adds `share` of the picture to `out`, each pixel of which reads `from` away from itself, between pixels if need be
    fn add_to(&self, out: &mut [[f32; 4]], from: Vec2, share: f32) {
        let (width, height) = (self.size.0 as i64, self.size.1 as i64);
        let (left, top) = (from.x.floor(), from.y.floor());
        let (fx, fy) = ((from.x - left) as f32, (from.y - top) as f32);
        let near = [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)];
        for (dx, dy, part) in near.into_iter().filter(|(.., part)| *part > 0.0) {
            let (dx, dy, part) = (left as i64 + dx, top as i64 + dy, part * share);
            // where it reads the picture at all
            let columns = (-dx).clamp(0, width)..(width - dx).clamp(0, width);
            let rows = (-dy).clamp(0, height)..(height - dy).clamp(0, height);
            if columns.is_empty() {
                continue;
            }
            for y in rows {
                let to = (y * width + columns.start) as usize..(y * width + columns.end) as usize;
                let start = ((y + dy) * width + columns.start + dx) as usize;
                let read = &self.pixels[start..start + to.len()];
                for (sum, px) in out[to].iter_mut().zip(read) {
                    (0..4).for_each(|c| sum[c] += px[c] * part);
                }
            }
        }
    }

    fn drop_shadow(&mut self, shadow: &DropShadow, units: Affine) {
        let mut soft = self.clone();
        soft.blur(units, [shadow.std_deviation; 2]);
        let [a, b, c, d, _, _] = units.as_coeffs();
        let (dx, dy) = (f64::from(shadow.dx), f64::from(shadow.dy));
        let by = Vec2::new(a * dx + c * dy, b * dx + d * dy);
        let mut under = vec![[0.0; 4]; self.pixels.len()];
        if by.is_finite() {
            soft.add_to(&mut under, -by, 1.0);
        }
        let colour = premultiplied(shadow.color.components);
        for (px, under) in self.pixels.iter_mut().zip(&under) {
            let share = under[3] * (1.0 - px[3]);
            (0..4).for_each(|c| px[c] += colour[c] * share);
        }
    }
}

fn premultiplied([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    [r * a, g * a, b * a, a]
}

fn through(matrix: &[f32; 20], c: [f32; 4]) -> [f32; 4] {
    std::array::from_fn(|row| {
        let row = &matrix[row * 5..row * 5 + 5];
        ((0..4).map(|i| row[i] * c[i]).sum::<f32>() + row[4]).clamp(0.0, 1.0)
    })
}

fn add(sum: &mut [f32; 4], px: &[f32; 4], share: f32) {
    (0..4).for_each(|c| sum[c] += px[c] * share);
}

/// The cell whose middle is before each of `length` pixels, and how far it is on the way to the middle of the next, with
/// cells of `cell` pixels and `around` more before them
fn cells(length: usize, cell: usize, around: usize) -> Vec<(usize, f32)> {
    (0..length).map(|at| (at as f64 + 0.5) / cell as f64 - 0.5 + around as f64).map(|at| (at as usize, at.fract() as f32)).collect()
}

/// How far a blur spreads things, in pixels along the picture and across it. Blurs one after the other add up by it
#[derive(Clone, Copy, Debug, PartialEq)]
struct Covariance {
    xx: f64,
    xy: f64,
    yy: f64,
}

impl Covariance {
    /// Of a blur by `deviations` along the axes that `units` maps to pixels
    fn of(units: Affine, deviations: [f32; 2]) -> Self {
        let [a, b, c, d, _, _] = units.as_coeffs();
        let axis = |along: Vec2, deviation: f32| {
            let deviation = f64::from(deviation).max(0.0);
            along * ((MOST_SIGMA / (along.hypot() * deviation)).min(1.0) * deviation)
        };
        let (u, v) = (axis(Vec2::new(a, b), deviations[0]), axis(Vec2::new(c, d), deviations[1]));
        let (xx, xy, yy) = (u.x * u.x + v.x * v.x, u.x * u.y + v.x * v.y, u.y * u.y + v.y * v.y);
        if !(xx + xy + yy).is_finite() {
            return Self { xx: 0.0, xy: 0.0, yy: 0.0 };
        }
        // the axes are at right angles and as good as on the picture's
        let xy = if xy.abs() <= xx.max(yy) * 1e-9 { 0.0 } else { xy };
        Self { xx, xy, yy }
    }

    /// The pixels, across and down, that one can stand for while the picture is blurred
    fn cell(self) -> [usize; 2] {
        // the blur along one side of the picture of what is all on one line along the other
        let of = |this: f64, other: f64| if self.xy == 0.0 { this } else { this - self.xy * self.xy / other };
        [of(self.xx, self.yy), of(self.yy, self.xx)].map(|left| 1 << (left.max(0.0).sqrt() / SMALL_SIGMA).max(1.0).log2() as usize)
    }

    /// This blur in cells of that size, less what going to them and back spreads (see [`Picture::shrunk`])
    fn on(self, cell: [usize; 2]) -> Self {
        let [across, down] = cell.map(|side| side as f64);
        let along = |of: f64, by: f64| if by > 1.0 { (of - (by * by * 2.0 + 1.0) / 6.0) / (by * by) } else { of };
        Self { xx: along(self.xx, across), xy: self.xy / (across * down), yy: along(self.yy, down) }
    }

    /// The lines to blur along, one after the other: how each goes on, and the deviation in steps of that. Any two axes
    /// are blurred as a line along one side of the picture is and one across it
    fn lines(self) -> [(Vec2, f64); 2] {
        let Self { xx, xy, yy } = self;
        let (long, short) = (xx.max(yy), xx.min(yy));
        if long <= 0.0 {
            return [(Vec2::ZERO, 0.0); 2];
        }
        let (first, second) = (long.sqrt(), (short - xy * xy / long).max(0.0).sqrt());
        match xx >= yy {
            true => [(Vec2::new(1.0, xy / xx), first), (Vec2::new(0.0, 1.0), second)],
            false => [(Vec2::new(xy / yy, 1.0), first), (Vec2::new(1.0, 0.0), second)],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{AxisBlur, ColorMatrix, GaussianBlur, Transfer};
    use peniko::Color;

    fn blank(width: usize, height: usize) -> Picture {
        Picture { size: (width, height), pixels: vec![[0.0; 4]; width * height] }
    }

    /// A white dot in the middle of `side` x `side`
    fn dot(side: usize) -> Picture {
        let mut picture = blank(side, side);
        picture.pixels[side / 2 * side + side / 2] = [1.0; 4];
        picture
    }

    fn filter(effect: impl Into<FilterEffect>) -> Filter {
        [effect.into()].into_iter().collect()
    }

    /// The sum of the alpha of `picture`, and its covariance: xx, xy, yy
    fn moments(picture: &Picture) -> (f64, [f64; 3]) {
        let (w, h) = picture.size;
        let (mut all, mut sums) = (0.0, [0.0; 3]);
        for (i, px) in picture.pixels.iter().enumerate() {
            let (x, y) = ((i % w) as f64 - (w / 2) as f64, (i / w) as f64 - (h / 2) as f64);
            let a = f64::from(px[3]);
            all += a;
            sums = [sums[0] + a * x * x, sums[1] + a * x * y, sums[2] + a * y * y];
        }
        (all, sums.map(|s| s / all))
    }

    #[test]
    fn a_blur_has_the_deviation_it_is_given_however_wide() {
        for sigma in [0.6f32, 1.0, 2.4, 2.5, 5.0, 12.0, 30.0] {
            let mut picture = dot((sigma * 10.0) as usize | 15);
            picture.apply(&filter(GaussianBlur { std_deviation: sigma }), Affine::IDENTITY, &[]);
            let (all, [xx, xy, yy]) = moments(&picture);
            assert!((all - 1.0).abs() < 1e-3, "sigma {sigma}: {all} of the light is left");
            assert!(xy.abs() < 1e-3);
            for got in [xx, yy] {
                assert!((got.sqrt() / f64::from(sigma) - 1.0).abs() < 0.02, "sigma {sigma}: {}", got.sqrt());
            }
            let side = picture.size.0;
            let (peak, next) = (picture.pixels[side / 2 * side + side / 2][3], picture.pixels[side / 2 * side + side / 2 + sigma.round() as usize][3]);
            let s = f64::from(sigma);
            let fell = (-(s.round() * s.round()) / (2.0 * s * s)).exp();
            assert!((f64::from(next / peak) - fell).abs() < 0.02, "sigma {sigma}: a bell, {} for {fell}", next / peak);
        }
    }

    #[test]
    fn a_blur_follows_the_axes_of_the_layer() {
        let (x, y) = (6.0f32, 2.0f32);
        for units in [Affine::scale_non_uniform(1.5, 0.5), Affine::rotate(0.6), Affine::new([1.0, 0.2, 0.7, 1.1, 40.0, 50.0])] {
            let mut picture = dot(121);
            picture.apply(&filter(AxisBlur { x, y, linear: false }), units, &[]);
            let [a, b, c, d, _, _] = units.as_coeffs();
            let (xs, ys) = (f64::from(x * x), f64::from(y * y));
            let want = [a * a * xs + c * c * ys, a * b * xs + c * d * ys, b * b * xs + d * d * ys];
            let (_, got) = moments(&picture);
            for (got, want) in got.into_iter().zip(want) {
                assert!((got - want).abs() < 0.04 * want.abs().max(1.0) + 0.2, "{units:?}: {got} for {want}");
            }
        }
    }

    #[test]
    fn a_blur_by_nothing_or_by_nonsense_changes_nothing() {
        for (sigma, units) in
            [(0.0, Affine::IDENTITY), (-3.0, Affine::IDENTITY), (f32::NAN, Affine::IDENTITY), (3.0, Affine::scale(0.0)), (3.0, Affine::scale(f64::NAN))]
        {
            let mut picture = dot(9);
            picture.apply(&filter(GaussianBlur { std_deviation: sigma }), units, &[]);
            assert_eq!(picture, dot(9), "{sigma} {units:?}");
        }
        let mut picture = dot(9);
        picture.apply(&filter(GaussianBlur { std_deviation: f32::MAX }), Affine::IDENTITY, &[]);
        assert!(picture.pixels.iter().flatten().all(|v| v.is_finite()));
    }

    #[test]
    fn a_wide_blur_worked_on_a_smaller_picture_is_the_blur_itself() {
        // edges, thin lines, a checkerboard and colours, up to the very edge of the picture
        let mut picture = blank(211, 173);
        for (i, px) in picture.pixels.iter_mut().enumerate() {
            let (x, y) = (i % 211, i / 211);
            *px = match (x, y) {
                (0..60, 0..80) => [1.0, 0.5, 0.0, 1.0],
                (100..160, 40..120) if (x + y) % 2 == 0 => [1.0; 4],
                (100..160, 40..120) => [0.0, 0.0, 0.0, 1.0],
                (_, 150) | (190, _) => [0.0, 0.3, 0.6, 0.6],
                _ => [0.0; 4],
            };
        }
        // the blur itself, with room for what leaves the picture to come back
        let room = 200;
        let mut wide = blank(211 + 2 * room, 173 + 2 * room);
        for (y, row) in picture.pixels.chunks(211).enumerate() {
            wide.pixels[(y + room) * (211 + 2 * room) + room..][..211].copy_from_slice(row);
        }
        let units = [(Affine::IDENTITY, [4, 2]), (Affine::rotate(0.5), [2, 2]), (Affine::new([1.0, 0.4, -0.3, 1.4, 0.0, 0.0]), [4, 2])];
        for (units, cell) in units {
            let by = Covariance::of(units, [40.0, 20.0]);
            assert_eq!(by.cell(), cell, "{units:?}");
            let (mut small, mut whole) = (picture.clone(), wide.clone());
            small.blur(units, [40.0, 20.0]);
            whole.blur_by(by);
            let off = |(i, px): (usize, &[f32; 4])| {
                let want = whole.pixels[(i / 211 + room) * (211 + 2 * room) + room + i % 211];
                (0..4).map(|c| (px[c] - want[c]).abs()).fold(0.0, f32::max)
            };
            let off = small.pixels.iter().enumerate().map(off).fold(0.0, f32::max);
            assert!(off < 1.0 / 255.0, "{units:?}: off by {} of 255", off * 255.0);
        }
        assert_eq!(Covariance::of(Affine::IDENTITY, [1000.0, 0.0]).cell(), [64, 1], "only along what is blurred");
        assert_eq!(Covariance::of(Affine::rotate(0.7), [1000.0, 0.0]).cell(), [1, 1], "a line askew stays as thin as it is");
        assert_eq!(Covariance::of(Affine::IDENTITY, [15.9; 2]).cell(), [1, 1]);
    }

    #[test]
    fn a_smaller_picture_stays_small_however_long_the_blur() {
        for (width, height) in [(1, 1), (100, 80), (3000, 40), (900, 900)] {
            for (deviations, turn) in [([4096.0, 16.0], 0.7), ([f32::MAX, 23.0], 0.01), ([4096.0; 2], 0.0), ([16.0, 4096.0], 1.5), ([4096.0, 0.0], 0.0)] {
                let wide = Covariance::of(Affine::rotate(turn), deviations);
                let (cell, picture) = (wide.cell(), Picture { size: (width, height), pixels: Vec::new() });
                let around = picture.around(wide.on(cell), cell);
                let cells = (width.div_ceil(cell[0]) + 2 * around[0]) * (height.div_ceil(cell[1]) + 2 * around[1]);
                let most = (2 * width + 2 * ROOM) * (2 * height + 2 * ROOM);
                assert!(cell == [1, 1] || cells <= most, "{width}x{height} by {deviations:?}: {cells} cells");
            }
        }
        let mut picture = dot(41);
        picture.apply(&filter(AxisBlur { x: 4096.0, y: 16.0, linear: true }), Affine::rotate(0.7), &[]);
        assert!(picture.pixels.iter().flatten().all(|v| (0.0..=1.0).contains(v)));
    }

    #[test]
    fn light_is_spread_where_the_filter_asks_for_it() {
        let halves = |linear| {
            let mut picture = blank(40, 9);
            picture.pixels.iter_mut().enumerate().for_each(|(i, px)| *px = if i % 40 < 20 { [0.0, 0.0, 0.0, 1.0] } else { [1.0; 4] });
            picture.apply(&filter(AxisBlur { x: 3.0, y: 0.0, linear }), Affine::IDENTITY, &[]);
            let [low, high] = [19, 20].map(|x| picture.pixels[4 * 40 + x][0]);
            (low + high) / 2.0
        };
        assert!((halves(false) - 0.5).abs() < 1e-3);
        assert!((halves(true) - of_light(0.5)).abs() < 1e-2, "{}", halves(true));
    }

    #[test]
    fn colours_are_read_as_they_are_and_not_premultiplied() {
        let half = |effect: FilterEffect| {
            let mut picture = Picture::from_rgba8(&[200, 100, 50, 128], (1, 1), ImageAlphaType::Alpha).unwrap();
            picture.apply(&filter(effect), Affine::IDENTITY, &[]);
            picture.to_premultiplied_rgba8()
        };
        assert_eq!(half(ColorMatrix::IDENTITY.into()), [100, 50, 25, 128]);
        assert_eq!(half(FilterEffect::LinearColorMatrix(ColorMatrix::IDENTITY)), [100, 50, 25, 128]);
        assert_eq!(half(ColorMatrix::invert(1.0).into()), [28, 78, 103, 128]);
        assert_eq!(half(ColorMatrix::silhouette([1.0, 0.0, 0.0, 0.5]).into()), [64, 0, 0, 64]);
        assert_eq!(half(Transfer::new(|c, v| if c == 3 { 1.0 } else { v }).into()), [200, 100, 50, 255]);
        // the light of a mask: luminance becomes alpha, a transparent pixel stays so
        let mut luminance = [0.0; 20];
        luminance[15..18].copy_from_slice(&[0.2126, 0.7152, 0.0722]);
        let bytes = [255, 255, 255, 255, 0, 0, 0, 255, 0, 0, 0, 0];
        let mut picture = Picture::from_rgba8(&bytes, (3, 1), ImageAlphaType::Alpha).unwrap();
        picture.apply(&filter(ColorMatrix(luminance)), Affine::IDENTITY, &[]);
        assert_eq!(picture.to_premultiplied_rgba8(), [0, 0, 0, 255, 0, 0, 0, 0, 0, 0, 0, 0]);
    }

    #[test]
    fn an_effect_that_fills_fills_what_is_transparent_too() {
        let mut flood = [0.0; 20];
        (flood[4], flood[19]) = (1.0, 0.5);
        let mut picture = blank(2, 1);
        picture.apply(&filter(ColorMatrix(flood)), Affine::IDENTITY, &[]);
        assert_eq!(picture.to_premultiplied_rgba8(), [128, 0, 0, 128].repeat(2));
    }

    #[test]
    fn a_shadow_is_under_the_picture_where_the_layer_has_it() {
        let mut picture = blank(9, 9);
        picture.pixels[4 * 9 + 4] = [0.0, 1.0, 0.0, 1.0];
        let shadow = DropShadow { dx: 1.0, dy: 0.0, std_deviation: 0.0, color: Color::from_rgba8(255, 0, 0, 255) };
        let turned = Affine::rotate(std::f64::consts::FRAC_PI_2) * Affine::scale(2.0);
        picture.apply(&filter(shadow), turned, &[]);
        let at = |x: usize, y: usize| picture.pixels[y * 9 + x].map(|v| (v * 255.0).round() as u8);
        assert_eq!((at(4, 4), at(4, 6), at(6, 4)), ([0, 255, 0, 255], [255, 0, 0, 255], [0; 4]), "2 px down and not across");
        let between = DropShadow { dx: 1.5, ..shadow };
        let mut picture = dot(9);
        picture.apply(&filter(between), Affine::IDENTITY, &[]);
        assert_eq!([5, 6].map(|x| picture.pixels[4 * 9 + x][3]), [0.5; 2], "half on each of two pixels");
    }

    #[test]
    fn only_a_whole_picture_is_one() {
        assert!(Picture::from_rgba8(&[0; 12], (2, 2), ImageAlphaType::Alpha).is_none());
        assert!(Picture::from_rgba8(&[0; 4], (u32::MAX, u32::MAX), ImageAlphaType::Alpha).is_none());
        let bytes = [10, 20, 30, 40, 50, 60, 70, 80];
        let picture = Picture::from_rgba8(&bytes, (2, 1), ImageAlphaType::AlphaPremultiplied).unwrap();
        assert_eq!(picture.to_premultiplied_rgba8(), bytes);
    }
}
