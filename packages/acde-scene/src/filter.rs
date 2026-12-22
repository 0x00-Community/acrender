use std::sync::LazyLock;

use kurbo::{Affine, Rect};
use peniko::color::{AlphaColor, Srgb};

/// Effects on the picture of a layer, each on what the one before it made. Their lengths are in the
/// layer's own coordinates, as its clip and its corners are: the layer's transform is all there is
/// between them and pixels
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    effects: Vec<FilterEffect>,
    expansion: Rect,
}

impl FromIterator<FilterEffect> for Filter {
    fn from_iter<I: IntoIterator<Item = FilterEffect>>(effects: I) -> Self {
        let effects: Vec<FilterEffect> = effects.into_iter().collect();
        let expansion = effects.iter().map(FilterEffect::expansion);
        let expansion = expansion.fold(Rect::ZERO, |a, b| Rect::new(a.x0 + b.x0, a.y0 + b.y0, a.x1 + b.x1, a.y1 + b.y1));
        Self { effects, expansion }
    }
}

impl Filter {
    pub fn effects(&self) -> &[FilterEffect] {
        &self.effects
    }

    /// How far past the picture the filtered one reaches on each side
    pub fn expansion(&self) -> Rect {
        self.expansion
    }

    pub fn bounds_expansion(&self, transform: &Affine) -> Rect {
        transform.transform_rect_bbox(self.expansion)
    }

    pub fn linear_bounds_expansion(&self, transform: &Affine) -> Rect {
        let [a, b, c, d, _, _] = transform.as_coeffs();
        self.bounds_expansion(&Affine::new([a, b, c, d, 0.0, 0.0]))
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum FilterEffect {
    GaussianBlur(GaussianBlur),
    DropShadow(DropShadow),
    ColorMatrix(ColorMatrix),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GaussianBlur {
    pub std_deviation: f32,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct DropShadow {
    pub dx: f32,
    pub dy: f32,
    pub std_deviation: f32,
    pub color: AlphaColor<Srgb>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ColorMatrix(pub [f32; 20]);

impl From<GaussianBlur> for FilterEffect {
    fn from(blur: GaussianBlur) -> Self {
        Self::GaussianBlur(blur)
    }
}

impl From<DropShadow> for FilterEffect {
    fn from(shadow: DropShadow) -> Self {
        Self::DropShadow(shadow)
    }
}

impl From<ColorMatrix> for FilterEffect {
    fn from(matrix: ColorMatrix) -> Self {
        Self::ColorMatrix(matrix)
    }
}

impl FilterEffect {
    pub fn expansion(&self) -> Rect {
        match self {
            Self::GaussianBlur(b) => {
                let r = f64::from(b.std_deviation * 3.0);
                Rect::new(-r, -r, r, r)
            }
            Self::DropShadow(s) => {
                let (r, dx, dy) = (f64::from(s.std_deviation * 3.0), f64::from(s.dx), f64::from(s.dy));
                Rect::new(-(r + (-dx).max(0.0)), -(r + (-dy).max(0.0)), r + dx.max(0.0), r + dy.max(0.0))
            }
            Self::ColorMatrix(_) => Rect::ZERO,
        }
    }
}

pub const LUMA: [f32; 3] = [0.213, 0.715, 0.072];

pub static TONE_WGSL: LazyLock<String> = LazyLock::new(|| {
    let [r, g, b] = LUMA;
    format!(
        "const ACDE_LUMA: vec3<f32> = vec3<f32>({r:?}, {g:?}, {b:?});

fn acde_saturate(rgb: vec3<f32>, amount: f32) -> vec3<f32> {{
    return mix(vec3<f32>(dot(rgb, ACDE_LUMA)), rgb, amount);
}}

fn acde_brightness(rgb: vec3<f32>, amount: f32) -> vec3<f32> {{
    return rgb * amount;
}}
"
    )
});

impl ColorMatrix {
    pub const IDENTITY: Self = Self::diagonal(1.0, 1.0, [0.0; 3]);

    const fn diagonal(scale: f32, alpha: f32, [r, g, b]: [f32; 3]) -> Self {
        #[rustfmt::skip]
        let m = [
            scale, 0.0, 0.0, 0.0, r,
            0.0, scale, 0.0, 0.0, g,
            0.0, 0.0, scale, 0.0, b,
            0.0, 0.0, 0.0, alpha, 0.0,
        ];
        Self(m)
    }

    #[rustfmt::skip]
    const fn rgb([r, g, b]: [[f32; 3]; 3]) -> Self {
        Self([
            r[0], r[1], r[2], 0.0, 0.0,
            g[0], g[1], g[2], 0.0, 0.0,
            b[0], b[1], b[2], 0.0, 0.0,
            0.0, 0.0, 0.0, 1.0, 0.0,
        ])
    }

    pub fn opacity(amount: f32) -> Self {
        Self::diagonal(1.0, amount, [0.0; 3])
    }

    pub fn invert(amount: f32) -> Self {
        Self::diagonal(1.0 - 2.0 * amount, 1.0, [amount; 3])
    }

    pub fn brightness(amount: f32) -> Self {
        Self::diagonal(amount, 1.0, [0.0; 3])
    }

    pub fn contrast(amount: f32) -> Self {
        Self::diagonal(amount, 1.0, [0.5 - 0.5 * amount; 3])
    }

    pub fn hue_rotate(radians: f32) -> Self {
        let (sin, cos) = radians.sin_cos();
        let [lr, lg, lb] = LUMA;
        Self::rgb([
            [lr + cos * (1.0 - lr) - sin * lr, lg - cos * lg - sin * lg, lb - cos * lb + sin * (1.0 - lb)],
            [lr - cos * lr + sin * 0.143, lg + cos * (1.0 - lg) + sin * 0.140, lb - cos * lb - sin * 0.283],
            [lr - cos * lr - sin * (1.0 - lr), lg - cos * lg + sin * lg, lb + cos * (1.0 - lb) + sin * lb],
        ])
    }

    pub fn saturate(amount: f32) -> Self {
        let [lr, lg, lb] = LUMA;
        Self::rgb([
            [lr + amount * (1.0 - lr), lg - amount * lg, lb - amount * lb],
            [lr - amount * lr, lg + amount * (1.0 - lg), lb - amount * lb],
            [lr - amount * lr, lg - amount * lg, lb + amount * (1.0 - lb)],
        ])
    }

    pub fn sepia(amount: f32) -> Self {
        let k = 1.0 - amount;
        Self::rgb([
            [0.393 + 0.607 * k, 0.769 - 0.769 * k, 0.189 - 0.189 * k],
            [0.349 - 0.349 * k, 0.686 + 0.314 * k, 0.168 - 0.168 * k],
            [0.272 - 0.272 * k, 0.534 - 0.534 * k, 0.131 + 0.869 * k],
        ])
    }

    pub fn grayscale(amount: f32) -> Self {
        let k = 1.0 - amount;
        Self::rgb([
            [0.2126 + 0.7874 * k, 0.7152 - 0.7152 * k, 0.0722 - 0.0722 * k],
            [0.2126 - 0.2126 * k, 0.7152 + 0.2848 * k, 0.0722 - 0.0722 * k],
            [0.2126 - 0.2126 * k, 0.7152 - 0.7152 * k, 0.0722 + 0.9278 * k],
        ])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn through(matrix: &ColorMatrix, rgb: [f32; 3]) -> [f32; 3] {
        let m = &matrix.0;
        [0, 1, 2].map(|row| (0..3).map(|col| m[row * 5 + col] * rgb[col]).sum::<f32>() + m[row * 5 + 4])
    }

    fn saturated(rgb: [f32; 3], amount: f32) -> [f32; 3] {
        let luma = rgb.iter().zip(LUMA).map(|(c, l)| c * l).sum::<f32>();
        rgb.map(|c| luma + (c - luma) * amount)
    }

    #[test]
    fn the_wgsl_tone_is_the_color_matrix() {
        for amount in [0.0, 0.4, 1.0, 1.8] {
            for rgb in [[0.9, 0.2, 0.1], [0.1, 0.6, 0.95], [0.5, 0.5, 0.5]] {
                let (a, b) = (through(&ColorMatrix::saturate(amount), rgb), saturated(rgb, amount));
                assert!(a.iter().zip(b).all(|(x, y)| (x - y).abs() < 1e-5), "saturate({amount}) of {rgb:?}: {a:?} and {b:?}");
                assert_eq!(through(&ColorMatrix::brightness(amount), rgb), rgb.map(|c| c * amount));
            }
        }
    }

    #[test]
    fn the_wgsl_tone_parses_with_the_luma_of_the_matrix() {
        let module = naga::front::wgsl::parse_str(&TONE_WGSL).expect("TONE_WGSL parses");
        naga::valid::Validator::new(naga::valid::ValidationFlags::all(), naga::valid::Capabilities::empty()).validate(&module).expect("TONE_WGSL validates");
        assert!(TONE_WGSL.contains("vec3<f32>(0.213, 0.715, 0.072)"));
    }
}
