pub const WGSL: &str = include_str!("kawase.wgsl");

const MOST_LEVELS: u32 = 5;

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
        for i in 1..=900 {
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
        for i in 1..=900 {
            let kawase = Kawase::of(i as f32 * 0.1).unwrap();
            assert!(kawase.margin() as f32 >= reach(kawase), "{kawase:?}: margin {} but the chain reads {} px out", kawase.margin(), reach(kawase));
        }
    }

    #[test]
    fn the_margin_never_shrinks_as_sigma_grows() {
        assert_eq!(Kawase::of(0.5).unwrap().margin(), 3);
        let mut last = 0;
        for i in 1..=900 {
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
