//! The effects of the SVG filter primitives that are of the pixels around a pixel, or of where it is (Filter Effects 1)

use std::sync::Arc;

use kurbo::{Affine, Point, Rect, Vec2};

use crate::Scene;

/// Each pixel becomes the most, or the least, of each premultiplied component in the box around it
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Morphology {
    /// half of the box along each axis of the layer
    pub x: f32,
    pub y: f32,
    pub dilates: bool,
    /// it is the light that is compared, not the sRGB values
    pub linear: bool,
}

impl Morphology {
    /// The furthest, in pixels, that it looks along each axis
    pub const MOST: f64 = 256.0;

    /// The lines of pixels to look along, one after the other, where `units` maps the layer to pixels: from one to the
    /// next, and how many there are on each side
    pub fn lines(&self, units: Affine) -> impl Iterator<Item = (Vec2, i32)> {
        let [a, b, c, d, _, _] = units.as_coeffs();
        let lines = [(Vec2::new(a, b), self.x), (Vec2::new(c, d), self.y)].map(|(axis, radius)| {
            let radius = (f64::from(radius) * axis.hypot()).round();
            let radius = if radius.is_finite() { radius.clamp(0.0, Self::MOST) as i32 } else { 0 };
            (axis / axis.hypot(), radius)
        });
        lines.into_iter().filter(|(_, radius)| *radius > 0)
    }
}

/// What a convolution reads past the edges of the picture
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PastEdges {
    /// the nearest pixel
    Duplicate,
    /// the picture again, from its other side
    Wrap,
    /// nothing
    Clear,
}

/// Each pixel becomes the sum of those around it by `kernel`, plus `bias`. They are pixels whatever the layer's transform
#[derive(Clone, Debug, PartialEq)]
pub struct Convolution {
    /// `columns` values for each row, of the pixels as they lie, divided already
    pub kernel: Vec<f32>,
    pub columns: u32,
    /// the value of the kernel that is over the pixel itself: column and row
    pub target: (u32, u32),
    pub bias: f32,
    pub past: PastEdges,
    /// what the edges are of, in the layer's coordinates
    pub within: Rect,
    /// the alpha is left as it is, and the colours are summed as they are and not premultiplied
    pub keeps_alpha: bool,
    /// it is the light that is summed, not the sRGB values
    pub linear: bool,
}

impl Convolution {
    /// The most values a kernel has
    pub const MOST: usize = 256;

    pub fn rows(&self) -> u32 {
        self.kernel.len() as u32 / self.columns.max(1)
    }

    /// How far the pixels that have any of the picture in their sum are past it, in pixels
    pub(super) fn reach(&self) -> Rect {
        let ((x, y), (columns, rows)) = (self.target, (self.columns, self.rows()));
        let after = |count: u32, target: u32| f64::from(count.saturating_sub(target + 1));
        Rect::new(-after(columns, x), -after(rows, y), x.into(), y.into())
    }
}

/// Each pixel is read from where the colour of `map` there says
#[derive(Clone, Debug, PartialEq)]
pub struct Displacement {
    /// in the layer's coordinates
    pub map: Arc<Scene>,
    /// how far apart 0 and 1 of a component read, along the layer's axes
    pub scale: f32,
    /// the component of the map, 0 to 3, that moves a pixel along each axis
    pub channels: [u32; 2],
    /// the map's components are read as light
    pub linear: bool,
}

/// `k[0] * a * b + k[1] * a + k[2] * b + k[3]` of premultiplied colours: `a` is the picture and `b` is `with`
#[derive(Clone, Debug, PartialEq)]
pub struct Arithmetic {
    /// in the layer's coordinates
    pub with: Arc<Scene>,
    pub k: [f32; 4],
    /// it is worked out of light, not of sRGB values
    pub linear: bool,
}

/// The noise of `feTurbulence` in place of the picture
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Turbulence {
    pub frequency: [f32; 2],
    pub octaves: u32,
    pub seed: i32,
    /// a sum of noise, not of how far it is from none
    pub fractal: bool,
    /// past this width and height, in the layer's coordinates, it goes on as at their start, so that copies fit together
    pub stitch: Option<[f32; 2]>,
    /// its values are light
    pub linear: bool,
}

/// The lattice that the noise of a seed is of
#[derive(Clone, Debug)]
pub struct Lattice {
    pub order: [u8; 256],
    /// a unit vector for each value of `order`, for each of the four components
    pub gradients: [[[f32; 2]; 256]; 4],
}

impl Turbulence {
    /// More octaves than this are finer than a step of 8 bits shows
    pub const MOST_OCTAVES: u32 = 9;

    /// A frequency past this is no finer, and places in it are too far away to tell from one another
    const MOST_FREQUENCY: f32 = 1024.0;

    /// As the reference code of Filter Effects 1 §9.19 has it
    pub fn lattice(&self) -> Lattice {
        const M: i64 = 2_147_483_647;
        let mut seed = i64::from(self.seed);
        if seed <= 0 {
            seed = -(seed % (M - 1)) + 1;
        }
        seed = seed.min(M - 1);
        let mut random = || {
            seed = 16807 * (seed % 127_773) - 2836 * (seed / 127_773);
            if seed <= 0 {
                seed += M;
            }
            seed
        };
        let mut lattice = Lattice { order: std::array::from_fn(|i| i as u8), gradients: [[[0.0; 2]; 256]; 4] };
        for gradients in &mut lattice.gradients {
            for gradient in gradients {
                let of = [random(), random()].map(|r| ((r % 512) - 256) as f32 / 256.0);
                let length = of[0].hypot(of[1]);
                *gradient = if length > 0.0 { of.map(|v| v / length) } else { [0.0; 2] };
            }
        }
        for i in (1..256).rev() {
            lattice.order.swap(i, (random() % 256) as usize);
        }
        lattice
    }

    /// The frequencies that fit `stitch` a whole number of times, and that number
    pub fn stitched(&self) -> ([f32; 2], Option<[i32; 2]>) {
        let frequency = self.frequency.map(|f| if f > 0.0 { f.min(Self::MOST_FREQUENCY) } else { 0.0 });
        let Some([width, height]) = self.stitch.filter(|tile| tile.iter().all(|side| *side > 0.0 && *side <= 1e6)) else {
            return (frequency, None);
        };
        let fit = |frequency: f32, side: f32| {
            let times = side * frequency;
            let (low, high) = (times.floor(), times.ceil());
            // the nearer by ratio
            let whole = if low > 0.0 && times / low < high / times { low } else { high };
            (whole / side, whole.clamp(0.0, 1e6) as i32)
        };
        let ((x, across), (y, down)) = (fit(frequency[0], width), fit(frequency[1], height));
        ([x, y], Some([across, down]))
    }
}

/// The light a surface gives back, whose height is the picture's alpha, in place of the picture
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lighting {
    /// the height of an opaque pixel
    pub height: f32,
    /// how much of the light comes back
    pub strength: f32,
    /// of a surface that shines, whose light is translucent; none for a dull and opaque one
    pub shine: Option<f32>,
    pub from: LightSource,
    /// of the light, in sRGB
    pub color: [f32; 3],
    /// it is worked out of light, not of sRGB values
    pub linear: bool,
    /// the surface goes on as it is at the edges of this, in the layer's coordinates
    pub within: Rect,
}

impl Lighting {
    /// The slope of a pixel is of the ones around it, and of all of those when they are cut askew
    pub(super) const REACH: Rect = Rect::new(-2.0, -2.0, 2.0, 2.0);
}

/// Where the light is, in the layer's coordinates and as high above it
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum LightSource {
    /// so far away that it comes from this direction everywhere
    Distant([f32; 3]),
    Point([f32; 3]),
    Spot {
        at: [f32; 3],
        /// the direction it shines in
        along: [f32; 3],
        focus: f32,
        /// the cosine of the angle that nothing is lit outside of
        cone: f32,
    },
}

impl LightSource {
    /// From angles in degrees, around the picture and up from it
    pub fn distant(azimuth: f32, elevation: f32) -> Self {
        let ((s, c), (up, flat)) = (azimuth.to_radians().sin_cos(), elevation.to_radians().sin_cos());
        Self::Distant([c * flat, s * flat, up])
    }

    /// One at `at` shining at `to`, no further than `cone` degrees from there
    pub fn spot(at: [f32; 3], to: [f32; 3], focus: f32, cone: Option<f32>) -> Self {
        let cone = cone.map(f32::abs).filter(|degrees| *degrees > 0.0 && *degrees <= 90.0);
        let cone = cone.map_or(0.0, |degrees| degrees.to_radians().cos());
        Self::Spot { at, along: unit([to[0] - at[0], to[1] - at[1], to[2] - at[2]]), focus: focus.clamp(1.0, 128.0), cone }
    }
}

impl LightSource {
    /// The same where `units` maps the layer to: heights are as much larger as the layer is on the whole
    pub fn placed(self, units: Affine) -> Self {
        let up = scale_of(units) as f32;
        let point = |[x, y, z]: [f32; 3]| {
            let to = units * Point::new(x.into(), y.into());
            [to.x as f32, to.y as f32, z * up]
        };
        let along = |[x, y, z]: [f32; 3]| {
            let to = units.with_translation(Vec2::ZERO) * Point::new(x.into(), y.into());
            unit([to.x as f32, to.y as f32, z * up])
        };
        match self {
            Self::Distant(from) => Self::Distant(along(from)),
            Self::Point(at) => Self::Point(point(at)),
            Self::Spot { at, along: to, focus, cone } => Self::Spot { at: point(at), along: along(to), focus, cone },
        }
    }
}

/// How many times as long as it is something is on the whole once `units` has mapped it
pub fn scale_of(units: Affine) -> f64 {
    units.determinant().abs().sqrt()
}

/// The pixels that any of `area` is in: those from the first column and row to before the last ones
pub fn pixels_of(area: Rect) -> [i32; 4] {
    let near = 1e-3;
    let area = Rect::new(area.x0 + near, area.y0 + near, area.x1 - near, area.y1 - near).expand();
    [area.x0, area.y0, area.x1, area.y1].map(|side| side.clamp(-1e9, 1e9) as i32)
}

pub(super) fn dot(a: [f32; 3], b: [f32; 3]) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

pub(super) fn unit(v: [f32; 3]) -> [f32; 3] {
    let length = dot(v, v).sqrt();
    if length > 0.0 { v.map(|c| c / length) } else { [0.0; 3] }
}
