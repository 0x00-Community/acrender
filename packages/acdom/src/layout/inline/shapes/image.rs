//! The shape an image gives a float (CSS Shapes 1 §4): where it is less transparent than
//! `shape-image-threshold`. As in Chrome 159 every row of pixels has one stretch, from the first of
//! them to the last. A `cross-fade()` gives none.

use acde_scene::peniko::Gradient;
use acss::ComputedStyle;
use acss::values::image::{ComputedImage, ImageOf};
use kurbo::{Affine, Point, Rect, Vec2};

use super::Outline;
use crate::node::{ElementData, ImageData, RasterImageData};

/// The most pixels that are looked at: those of a larger image are larger than 1 px
const MOST: f64 = 4_194_304.0;

/// The element whose image it is, and how that is shown
pub(super) struct Pictures<'a> {
    pub of: (&'a ComputedStyle, &'a ElementData),
    pub zoom: f32,
    pub is_dark: bool,
}

/// How opaque an image is
enum Alpha<'a> {
    Same(f32),
    Raster(&'a RasterImageData),
    /// A gradient, and how a point of the box gets into its space
    Gradient(Gradient, Affine),
    /// An SVG image as looked at in pixels of this size
    #[cfg(feature = "svg")]
    Svg(crate::svg::opacity::Sheet, Vec2),
}

impl Pictures<'_> {
    /// The shape `image` has in the box `area` of the element, with `margin` around it. `map` puts its
    /// points where they are in the layout, whose lines go down if `is_turned`
    pub(super) fn outline(
        &self,
        image: &ComputedImage,
        area: Rect,
        margin: f64,
        map: impl Fn(Point) -> Point,
        is_turned: bool,
    ) -> Option<Outline> {
        let threshold = self.of.0.groups.shape_image_threshold().0;
        // (the rows are those of the layout)
        let turn = |at: Vec2| match is_turned {
            true => Vec2::new(at.y, at.x),
            false => at,
        };
        let size = turn(area.size().to_vec2());
        if !(size.x > 0.0 && size.y > 0.0) {
            return None;
        }
        let larger = (size.x * size.y / MOST).sqrt().max(1.0);
        let count = |length: f64| (length / larger).ceil();
        let cell = Vec2::new(size.x / count(size.x), size.y / count(size.y));
        let alpha = self.alpha(image, area, turn(cell))?;
        let shows = |column: f64, row: f64| {
            let from = turn(Vec2::new(column * cell.x, row * cell.y));
            let pixel = Rect::from_origin_size(from.to_point(), turn(cell).to_size());
            alpha.at(pixel, area) > threshold
        };
        let (columns, rows) = (count(size.x) as u32, count(size.y) as u32);
        let mut runs: Vec<(u32, u32, [u32; 2])> = Vec::new();
        for row in 0..rows {
            let shown = |column: &u32| shows(f64::from(*column), f64::from(row));
            let Some(first) = (0..columns).find(shown) else {
                continue;
            };
            let last = (0..columns).rev().find(shown).unwrap_or(first);
            let run = [first, last + 1];
            match runs.last_mut() {
                Some((_, end, same)) if *end == row && *same == run => *end = row + 1,
                _ => runs.push((row, row + 1, run)),
            }
        }
        let place = |column: u32, row: u32| {
            let at = Vec2::new(f64::from(column) * cell.x, f64::from(row) * cell.y);
            map(area.origin() + turn(at))
        };
        let edges = (runs.into_iter())
            .flat_map(|(top, bottom, run)| run.map(|x| [place(x, top), place(x, bottom)]));
        Some(Outline {
            edges: edges.collect(),
            margin,
        })
    }

    /// How opaque `image` is in `area`, that is looked at in pixels of the size `cell`
    fn alpha(&self, image: &ComputedImage, area: Rect, cell: Vec2) -> Option<Alpha<'_>> {
        let (style, element) = self.of;
        match image {
            ImageOf::Solid(color) => {
                let color = crate::css_values::dynamic_color(style, color);
                Some(Alpha::Same(color.components[3]))
            }
            ImageOf::Gradient(gradient) => {
                let area = area.size().to_rect();
                let (gradient, place) =
                    crate::gradient::to_peniko_gradient(style, gradient, area, 1.0);
                let place = place.unwrap_or(Affine::IDENTITY);
                Some(Alpha::Gradient(gradient, place.inverse()))
            }
            _ => {
                let picture = &element.shape_images.first()?.as_ref()?.image;
                match picture {
                    // (what of another origin the page may not read, it may not measure either)
                    ImageData::Raster(raster) if raster.origin_clean => Some(Alpha::Raster(raster)),
                    #[cfg(feature = "svg")]
                    ImageData::Svg(svg) if svg.origin_clean => {
                        let px = area.size() / f64::from(self.zoom);
                        let look = crate::svg::Look {
                            size: (px.width as f32, px.height as f32),
                            dark: self.is_dark,
                            fitted: false,
                        };
                        let count = |side: f64, cell: f64| (side / cell).round() as usize;
                        let pixels = (count(area.width(), cell.x), count(area.height(), cell.y));
                        let sheet = crate::svg::opacity::of_image(svg, look, pixels)?;
                        Some(Alpha::Svg(sheet, cell))
                    }
                    _ => None,
                }
            }
        }
    }
}

impl Alpha<'_> {
    /// The mean of what is in `pixel` of the box `area`, from its corner
    fn at(&self, pixel: Rect, area: Rect) -> f32 {
        match self {
            Self::Same(alpha) => *alpha,
            Self::Gradient(gradient, place) => {
                crate::gradient::opacity(gradient, *place * pixel.center())
            }
            #[cfg(feature = "svg")]
            Self::Svg(sheet, cell) => {
                let at = pixel.center();
                sheet.at((at.x / cell.x) as usize, (at.y / cell.y) as usize)
            }
            Self::Raster(image) => {
                let along = |[from, to]: [f64; 2], side: f64, pixels: u32| {
                    let place = |at: f64| (at / side * f64::from(pixels)).clamp(0.0, pixels.into());
                    // (rounding is no part of a pixel)
                    let (from, to) = (place(from) + 1e-6, place(to) - 1e-6);
                    (from.floor() as u32..(to.ceil() as u32).min(pixels))
                        .map(move |at| (at, to.min(f64::from(at) + 1.0) - from.max(f64::from(at))))
                };
                let across = || along([pixel.x0, pixel.x1], area.width(), image.width);
                let down = along([pixel.y0, pixel.y1], area.height(), image.height);
                let (mut sum, mut all) = (0.0, 0.0);
                for (y, high) in down {
                    for (x, wide) in across() {
                        let at = (y as usize * image.width as usize + x as usize) * 4 + 3;
                        let alpha = image.data.as_ref().get(at).copied().unwrap_or(0);
                        sum += f64::from(alpha) * high * wide;
                        all += high * wide;
                    }
                }
                (if all > 0.0 { sum / all / 255.0 } else { 0.0 }) as f32
            }
        }
    }
}
