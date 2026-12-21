pub const WGSL: &str = include_str!("kawase.wgsl");

const MOST_LEVELS: u32 = 8;

const SPREAD: [(f32, f32); 8] = [(0.0, 0.92), (0.25, 1.17), (0.5, 2.32), (0.75, 4.07), (1.0, 6.82), (1.25, 9.93), (1.5, 13.985), (2.0, 24.31)];

const SWITCH: f32 = SPREAD[2].1;

const DOWN_REACH: f32 = 1.0;
const UP_REACH: f32 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Kawase {
    pub levels: u32,
    pub offset: f32,
    pub mix: f32,
}

impl Kawase {
    pub fn of(sigma: f32) -> Option<Self> {
        if sigma.is_nan() || sigma <= 0.0 || sigma.is_infinite() {
            return None;
        }
        let variance = sigma * sigma;
        let least = SPREAD[0].1;
        if variance < least {
            return Some(Self { levels: 1, offset: 0.0, mix: variance / least });
        }
        let mut levels = 1;
        while levels < MOST_LEVELS && variance >= Self::chain(levels + 1) * SWITCH {
            levels += 1;
        }
        Some(Self { levels, offset: Self::offset_for(variance / Self::chain(levels)), mix: 1.0 })
    }

    pub fn sigma(&self) -> f32 {
        (Self::chain(self.levels) * Self::spread(self.offset) * self.mix).sqrt()
    }

    pub fn margin(&self) -> i32 {
        let texels = ((1u64 << self.levels) - 1) as f32;
        (texels * (DOWN_REACH + 2.0 * UP_REACH + 5.0 * self.offset)).ceil() as i32
    }

    fn chain(levels: u32) -> f32 {
        ((1u64 << (2 * levels)) - 1) as f32 / 3.0
    }

    fn spread(offset: f32) -> f32 {
        let at = SPREAD.windows(2).find(|w| offset <= w[1].0).unwrap_or(&SPREAD[SPREAD.len() - 2..]);
        let ((o0, s0), (o1, s1)) = (at[0], at[1]);
        s0 + (s1 - s0) * (offset - o0) / (o1 - o0)
    }

    fn offset_for(spread: f32) -> f32 {
        let at = SPREAD.windows(2).find(|w| spread <= w[1].1).unwrap_or(&SPREAD[SPREAD.len() - 2..]);
        let ((o0, s0), (o1, s1)) = (at[0], at[1]);
        (o0 + (o1 - o0) * (spread - s0) / (s1 - s0)).clamp(0.0, SPREAD[SPREAD.len() - 1].0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SKIA_MOST_SIGMA: f32 = 532.0;
    const MOST_SIGMA_TENTHS: u32 = 5320;

    #[test]
    fn every_level_count_reaches_the_sigmas_it_serves_up_to_skias_532() {
        let mut served = Vec::new();
        for i in 1..=MOST_SIGMA_TENTHS {
            let sigma = i as f32 * 0.1;
            let kawase = Kawase::of(sigma).unwrap();
            assert!((kawase.sigma() - sigma).abs() <= sigma * 0.01 + 1e-3, "sigma {sigma} gives {} ({kawase:?})", kawase.sigma());
            match served.last_mut() {
                Some((levels, _, most)) if *levels == kawase.levels => *most = sigma,
                _ => served.push((kawase.levels, sigma, sigma)),
            }
        }
        let levels: Vec<u32> = served.iter().map(|(l, ..)| *l).collect();
        assert_eq!(levels, (1..=MOST_LEVELS).collect::<Vec<_>>(), "{served:?}");
        let firsts: Vec<f32> = served.iter().map(|(_, first, _)| (first * 10.0).round() / 10.0).collect();
        assert_eq!(firsts, [0.1, 3.5, 7.0, 14.1, 28.2, 56.3, 112.6, 225.2], "{served:?}");
        let deepest = Kawase { levels: MOST_LEVELS, offset: SPREAD[SPREAD.len() - 1].0, mix: 1.0 };
        assert!(deepest.sigma() > SKIA_MOST_SIGMA, "the deepest chain spreads {}, short of {SKIA_MOST_SIGMA}", deepest.sigma());
    }

    fn sample(row: &[f64], u: f64) -> f64 {
        let x = u * row.len() as f64 - 0.5;
        let at = |i: f64| row[(i.max(0.0) as usize).min(row.len() - 1)];
        let f = x - x.floor();
        at(x.floor()) * (1.0 - f) + at(x.floor() + 1.0) * f
    }

    fn chained(row: Vec<f64>, kawase: Kawase) -> Vec<f64> {
        assert_eq!(kawase.mix, 1.0);
        let width = row.len();
        let offset = f64::from(kawase.offset);
        let mut levels = vec![row];
        for i in 0..kawase.levels as usize {
            let src = &levels[i];
            let (n, step) = ((width >> (i + 1)).max(1), offset / src.len() as f64);
            let down = (0..n)
                .map(|j| {
                    let u = (j as f64 + 0.5) / n as f64;
                    (4.0 * sample(src, u) + 2.0 * sample(src, u - step) + 2.0 * sample(src, u + step)) / 8.0
                })
                .collect();
            levels.push(down);
        }
        for i in (0..kawase.levels as usize).rev() {
            let src = &levels[i + 1];
            let (n, step) = (levels[i].len(), offset / src.len() as f64);
            let up = (0..n)
                .map(|j| {
                    let u = (j as f64 + 0.5) / n as f64;
                    let taps = [(-2.0, 1.0), (-1.0, 4.0), (0.0, 2.0), (1.0, 4.0), (2.0, 1.0)];
                    taps.iter().map(|(k, w)| w * sample(src, u + k * step)).sum::<f64>() / 12.0
                })
                .collect();
            levels[i] = up;
        }
        levels.swap_remove(0)
    }

    #[test]
    fn a_large_css_blur_spreads_a_dark_edge_like_chrome() {
        const OFF: usize = 6000;
        let css = [0, 100, 150, 200, 250, 300, 350, 400, 450, 500, 600, 750, 899];
        let chrome: [(f32, [f64; 13]); 2] = [
            (200.0, [0.0, 6.0, 19.0, 43.0, 82.0, 131.0, 179.0, 216.0, 239.0, 250.0, 255.0, 255.0, 255.0]),
            (SKIA_MOST_SIGMA, [36.0, 60.0, 76.0, 93.0, 112.0, 131.0, 150.0, 168.0, 185.0, 200.0, 223.0, 244.0, 252.0]),
        ];
        for (sigma, want) in chrome {
            let dark: Vec<f64> = (0..OFF + 3600).map(|x| if x < OFF + 600 { 1.0 } else { 0.0 }).collect();
            let blurred = chained(dark, Kawase::of(sigma).unwrap());
            let got: Vec<f64> = css.iter().map(|x| (255.0 * (1.0 - blurred[OFF + 2 * x])).round()).collect();
            let worst = got.iter().zip(want).map(|(g, w)| (g - w).abs()).fold(0.0, f64::max);
            assert!(worst <= 8.0, "sigma {sigma}: {got:?}, Chrome {want:?}");
        }
    }

    #[test]
    fn no_blur_at_zero_or_below() {
        assert_eq!(Kawase::of(0.0), None);
        assert_eq!(Kawase::of(-1.0), None);
        assert_eq!(Kawase::of(f32::NAN), None);
        assert_eq!(Kawase::of(f32::INFINITY), None);
    }

    #[test]
    fn the_strength_follows_sigma() {
        let mut last = 0.0;
        for i in 1..=MOST_SIGMA_TENTHS {
            let sigma = i as f32 * 0.1;
            let kawase = Kawase::of(sigma).unwrap();
            let got = kawase.sigma();
            assert!((got - sigma).abs() <= sigma * 0.01 + 1e-3, "sigma {sigma} gives {got} ({kawase:?})");
            assert!(got > last, "sigma {sigma} gives {got}, not more than {last}");
            last = got;
        }
    }

    #[test]
    fn levels_grow_with_sigma() {
        assert_eq!(Kawase::of(0.5).unwrap().levels, 1);
        assert_eq!(Kawase::of(3.0).unwrap().levels, 1);
        assert_eq!(Kawase::of(6.0).unwrap().levels, 2);
        assert_eq!(Kawase::of(40.0).unwrap().levels, 5);
        assert_eq!(Kawase::of(100.0).unwrap().levels, 6);
        assert_eq!(Kawase::of(200.0).unwrap().levels, 7);
        assert_eq!(Kawase::of(532.0).unwrap().levels, 8);
        assert!(Kawase::of(1.0).unwrap().offset < Kawase::of(3.0).unwrap().offset);
    }

    #[test]
    fn a_faint_blur_is_one_level_mixed_with_the_source() {
        let faint = Kawase::of(0.5).unwrap();
        assert_eq!((faint.levels, faint.offset), (1, 0.0));
        assert!(faint.mix > 0.0 && faint.mix < 1.0);
        assert_eq!(Kawase::of(2.0).unwrap().mix, 1.0);
    }

    fn reach(kawase: Kawase) -> f32 {
        (0..kawase.levels)
            .map(|i| {
                let size = (1u32 << i) as f32;
                let down = (kawase.offset + 1.0) * size;
                let up = (2.0 * kawase.offset + 1.0) * 2.0 * size;
                down + up
            })
            .sum()
    }

    #[test]
    fn the_margin_covers_every_texel_the_chain_reads() {
        for i in 1..=MOST_SIGMA_TENTHS {
            let kawase = Kawase::of(i as f32 * 0.1).unwrap();
            assert!(kawase.margin() as f32 >= reach(kawase), "{kawase:?}: margin {} but the chain reads {} px out", kawase.margin(), reach(kawase));
        }
    }

    #[test]
    fn the_margin_never_shrinks_as_sigma_grows() {
        assert_eq!(Kawase::of(0.5).unwrap().margin(), 3);
        let mut last = 0;
        for i in 1..=MOST_SIGMA_TENTHS {
            let margin = Kawase::of(i as f32 * 0.1).unwrap().margin();
            assert!(margin >= last, "sigma {} reaches {margin}, less than {last}", i as f32 * 0.1);
            last = margin;
        }
    }

    #[test]
    fn the_wgsl_validates_in_a_down_and_up_pass() {
        let user = "@group(0) @binding(0) var src: texture_2d<f32>;
@group(0) @binding(1) var samp: sampler;
@fragment
fn fs_down(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return acde_kawase_down(src, samp, uv, vec2<f32>(0.01, 0.01));
}
@fragment
fn fs_up(@location(0) uv: vec2<f32>) -> @location(0) vec4<f32> {
    return acde_kawase_up(src, samp, uv, vec2<f32>(0.01, 0.01));
}";
        let source = [WGSL, user].join("\n");
        let module = naga::front::wgsl::parse_str(&source).unwrap_or_else(|e| panic!("{}", e.emit_to_string(&source)));
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty())
            .validate(&module)
            .unwrap_or_else(|e| panic!("{e:?}"));
    }
}
