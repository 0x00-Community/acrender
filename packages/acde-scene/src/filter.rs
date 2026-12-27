mod cpu;
mod pixels;

pub use cpu::Picture;
pub use pixels::*;

use std::sync::{Arc, LazyLock};

use kurbo::{Affine, Rect};
use peniko::color::{AlphaColor, Srgb};

use crate::Scene;

/// Effects on the picture of a layer, each on what the one before it made. Their lengths are in the
/// layer's own coordinates, as its clip and its corners are: the layer's transform is all there is
/// between them and pixels
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Filter {
    effects: Vec<FilterEffect>,
    expansion: Rect,
    /// what is of pixels whatever the transform
    in_pixels: Rect,
}

impl FromIterator<FilterEffect> for Filter {
    fn from_iter<I: IntoIterator<Item = FilterEffect>>(effects: I) -> Self {
        let effects: Vec<FilterEffect> = effects.into_iter().collect();
        let expansion = effects.iter().map(FilterEffect::expansion).fold(Rect::ZERO, both);
        let in_pixels = effects.iter().map(FilterEffect::in_pixels).fold(Rect::ZERO, both);
        Self { effects, expansion, in_pixels }
    }
}

fn both(a: Rect, b: Rect) -> Rect {
    Rect::new(a.x0 + b.x0, a.y0 + b.y0, a.x1 + b.x1, a.y1 + b.y1)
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
        both(transform.transform_rect_bbox(self.expansion), self.in_pixels)
    }

    /// Whether what the filter makes of a picture depends on where that is in the layer
    pub fn is_placed(&self) -> bool {
        self.effects.iter().any(FilterEffect::is_placed)
    }

    /// Whether it can make something of a picture with nothing in it
    pub fn fills(&self) -> bool {
        self.effects.iter().any(FilterEffect::fills)
    }

    /// This with each of [`Self::others`] as `of` makes it
    pub fn with_others(&self, mut of: impl FnMut(&Scene) -> Scene) -> Self {
        let effects = self.effects.iter().map(|effect| match effect.other() {
            Some(other) => effect.clone().with_other(Arc::new(of(other))),
            None => effect.clone(),
        });
        effects.collect()
    }

    /// The pictures that effects are of besides the layer's, in the order of the effects, in the layer's coordinates
    pub fn others(&self) -> impl Iterator<Item = &Arc<Scene>> {
        self.effects.iter().filter_map(FilterEffect::other)
    }

    /// How far past the picture the filtered one reaches on each side where `transform` maps the layer to pixels, but for
    /// where that moves it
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
    AxisBlur(AxisBlur),
    /// a matrix for the light of the components, not for their sRGB values: the picture is decoded for it, and
    /// encoded again after the result is clamped to 0..=1
    LinearColorMatrix(ColorMatrix),
    Transfer(Arc<Transfer>),
    Morphology(Morphology),
    Convolution(Arc<Convolution>),
    Displacement(Displacement),
    Arithmetic(Arithmetic),
    Turbulence(Turbulence),
    Lighting(Lighting),
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GaussianBlur {
    pub std_deviation: f32,
}

/// A blur with a deviation of its own along each axis of the layer. They are the layer's axes: when its transform
/// turns or skews them, the picture is blurred along the lines they became
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct AxisBlur {
    pub x: f32,
    pub y: f32,
    /// it is the light that is spread, not the sRGB values
    pub linear: bool,
}

/// What becomes of each value of a component. The colour is not premultiplied
#[derive(Clone, Debug, PartialEq)]
pub struct Transfer {
    /// for red, green, blue and alpha: what `i / 255` becomes. Values between two are mixed, those outside 0..=1 are
    /// clamped to it first
    pub tables: [[u8; 256]; 4],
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

impl From<AxisBlur> for FilterEffect {
    fn from(blur: AxisBlur) -> Self {
        Self::AxisBlur(blur)
    }
}

impl From<Transfer> for FilterEffect {
    fn from(transfer: Transfer) -> Self {
        Self::Transfer(Arc::new(transfer))
    }
}

impl From<Morphology> for FilterEffect {
    fn from(morphology: Morphology) -> Self {
        Self::Morphology(morphology)
    }
}

impl From<Convolution> for FilterEffect {
    fn from(convolution: Convolution) -> Self {
        Self::Convolution(Arc::new(convolution))
    }
}

impl From<Displacement> for FilterEffect {
    fn from(displacement: Displacement) -> Self {
        Self::Displacement(displacement)
    }
}

impl From<Arithmetic> for FilterEffect {
    fn from(arithmetic: Arithmetic) -> Self {
        Self::Arithmetic(arithmetic)
    }
}

impl From<Turbulence> for FilterEffect {
    fn from(turbulence: Turbulence) -> Self {
        Self::Turbulence(turbulence)
    }
}

impl From<Lighting> for FilterEffect {
    fn from(lighting: Lighting) -> Self {
        Self::Lighting(lighting)
    }
}

impl Transfer {
    /// From a function for each of red, green, blue and alpha
    pub fn new(of: impl Fn(usize, f32) -> f32) -> Self {
        let mut tables = [[0; 256]; 4];
        for (component, table) in tables.iter_mut().enumerate() {
            for (i, out) in table.iter_mut().enumerate() {
                let value = of(component, i as f32 / 255.0);
                *out = (value.clamp(0.0, 1.0) * 255.0).round() as u8;
            }
        }
        Self { tables }
    }

    pub fn is_identity(&self) -> bool {
        self.tables.iter().all(|table| table.iter().enumerate().all(|(i, out)| usize::from(*out) == i))
    }
}

/// The light that a component of an sRGB colour stands for
pub fn light(value: f32) -> f32 {
    match value <= 0.04045 {
        true => value / 12.92,
        false => ((value + 0.055) / 1.055).powf(2.4),
    }
}

/// The component of an sRGB colour for `light`
pub fn of_light(light: f32) -> f32 {
    match light <= 0.003_130_8 {
        true => light * 12.92,
        false => 1.055 * light.powf(1.0 / 2.4) - 0.055,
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
            Self::AxisBlur(b) => {
                let (x, y) = (f64::from(b.x * 3.0), f64::from(b.y * 3.0));
                Rect::new(-x, -y, x, y)
            }
            Self::Morphology(m) => {
                let (x, y) = (f64::from(m.x), f64::from(m.y));
                Rect::new(-x, -y, x, y)
            }
            Self::Convolution(c) => c.reach(),
            Self::Displacement(d) => {
                let most = f64::from(d.scale.abs() / 2.0);
                Rect::new(-most, -most, most, most)
            }
            Self::Lighting(_) => Lighting::REACH,
            Self::ColorMatrix(_) | Self::LinearColorMatrix(_) | Self::Transfer(_) => Rect::ZERO,
            Self::Arithmetic(_) | Self::Turbulence(_) => Rect::ZERO,
        }
    }

    /// What of its reach is of pixels, and not of the layer's own coordinates
    fn in_pixels(&self) -> Rect {
        match self {
            Self::Convolution(c) => c.reach(),
            Self::Lighting(_) => Lighting::REACH,
            _ => Rect::ZERO,
        }
    }

    /// See [`Filter::is_placed`]
    fn is_placed(&self) -> bool {
        matches!(self, Self::Convolution(_) | Self::Displacement(_) | Self::Arithmetic(_) | Self::Turbulence(_) | Self::Lighting(_))
    }

    /// The picture it is of besides that of the layer
    pub fn other(&self) -> Option<&Arc<Scene>> {
        match self {
            Self::Displacement(d) => Some(&d.map),
            Self::Arithmetic(a) => Some(&a.with),
            _ => None,
        }
    }

    /// This of `scene` besides the picture of the layer
    pub fn with_other(mut self, scene: Arc<Scene>) -> Self {
        match &mut self {
            Self::Displacement(d) => d.map = scene,
            Self::Arithmetic(a) => a.with = scene,
            _ => {}
        }
        self
    }

    /// Whether it can make something of what is transparent
    pub fn fills(&self) -> bool {
        match self {
            Self::ColorMatrix(m) | Self::LinearColorMatrix(m) => m.0[19] > 0.0,
            Self::Transfer(t) => t.tables[3][0] > 0,
            Self::Convolution(c) => c.bias > 0.0 && !c.keeps_alpha,
            Self::Arithmetic(a) => a.k[3] > 0.0 || a.k[2] > 0.0,
            Self::Turbulence(_) | Self::Lighting(_) => true,
            _ => false,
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

    /// What there is in one colour, its alpha times that of the colour
    pub fn silhouette([r, g, b, a]: [f32; 4]) -> Self {
        Self::diagonal(0.0, a, [r, g, b])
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
    fn light_and_back_is_the_same_value() {
        let through = Transfer::new(|component, v| if component == 3 { v } else { of_light(light(v)) });
        assert!(through.is_identity());
        assert!(!Transfer::new(|_, v| light(v)).is_identity());
        assert_eq!(light(1.0), 1.0);
        assert!((of_light(0.5) - 0.735_36).abs() < 1e-4);
    }

    #[test]
    fn effects_in_a_row_reach_as_far_as_all_of_them() {
        let blur = AxisBlur { x: 2.0, y: 0.0, linear: false };
        let shadow = DropShadow { dx: 5.0, dy: 0.0, std_deviation: 1.0, color: AlphaColor::BLACK };
        let filter: Filter = [blur.into(), shadow.into()].into_iter().collect();
        assert_eq!(filter.expansion(), Rect::new(-9.0, -3.0, 14.0, 3.0));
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
