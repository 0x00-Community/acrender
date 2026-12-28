//! acrender: the images that are made of others or of nothing but a color (`cross-fade()` and
//! `image(<color>)`, css-images-4 §2.4 and §2.6), and SVG ones: what each is, how large it is by
//! itself, and what it draws at a size

use super::ElementCx;
use super::mask::ALMOST_OPAQUE;
use crate::color::Color;
use crate::gradient::to_peniko_gradient;
use crate::values;
use acde_scene::{PaintScene, Scene};
use acdom::acss::values::gradient::ComputedGradient;
use acdom::acss::values::image::{ComputedImage, CrossFadeSource, ImageOf};
use acdom::node::{ImageData, ImageResourceData, RasterImageData, Status};
use kurbo::{Affine, Rect, Size};
use peniko::{BlendMode, Compose, Fill, Mix};

/// The pictures an image is drawn from, in the order of `BaseDocument::image_parts`
pub(super) type Parts<'a> = std::slice::Iter<'a, Option<ImageResourceData>>;

pub(super) enum Picture<'a> {
    Color(Color),
    Gradient(&'a ComputedGradient),
    /// A raster image, and how many of its pixels a CSS px has
    Raster(&'a RasterImageData, f32),
    #[cfg(feature = "svg")]
    Svg(&'a acdom::node::SvgImageData, f32),
    /// Images over each other, each with its share of the whole
    Faded(Vec<(f32, Picture<'a>)>),
}

/// How large an image is by itself, in CSS px, and its width by its height
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Natural {
    pub(super) width: Option<f32>,
    pub(super) height: Option<f32>,
    pub(super) ratio: Option<f32>,
}

impl Natural {
    pub(super) fn zoomed(self, zoom: f32) -> Self {
        Self {
            width: self.width.map(|width| width * zoom),
            height: self.height.map(|height| height * zoom),
            ..self
        }
    }
}

impl Picture<'_> {
    pub(super) fn natural(&self) -> Natural {
        let positive = |side: f32| (side.is_finite() && side > 0.0).then_some(side);
        match self {
            Self::Color(_) | Self::Gradient(_) => Natural::default(),
            Self::Raster(raster, density) => {
                let (width, height) = (raster.width as f32, raster.height as f32);
                Natural {
                    width: positive(width / density),
                    height: positive(height / density),
                    ratio: positive(width / height),
                }
            }
            #[cfg(feature = "svg")]
            Self::Svg(svg, density) => {
                let sized = |side: Option<f32>| side.and_then(|side| positive(side / density));
                let width = sized(svg.intrinsic_width());
                let height = sized(svg.intrinsic_height());
                let ratio = match width.zip(height) {
                    Some((width, height)) => positive(width / height),
                    None => svg.viewbox_aspect_ratio().and_then(positive),
                };
                Natural {
                    width,
                    height,
                    ratio,
                }
            }
            // each as large as those that have a size are on average, by their shares
            Self::Faded(images) => {
                let mean = |of: fn(&Natural) -> Option<f32>| {
                    let sizes = images
                        .iter()
                        .filter_map(|(share, image)| Some((*share, of(&image.natural())?)));
                    let (total, sum) = sizes.fold((0.0, 0.0), |(total, sum), (share, size)| {
                        (total + share, sum + share * size)
                    });
                    positive(sum / total)
                };
                let (width, height) = (mean(|n| n.width), mean(|n| n.height));
                let ratio = match width.zip(height) {
                    Some((width, height)) => positive(width / height),
                    None => mean(|n| n.ratio),
                };
                Natural {
                    width,
                    height,
                    ratio,
                }
            }
        }
    }
}

impl ElementCx<'_, '_> {
    /// What `image` (one that `BaseDocument::used_image` gave) is drawn from; none when it has
    /// nothing to show (yet)
    pub(super) fn picture<'a>(
        &self,
        (image, density): (&'a ComputedImage, f32),
        parts: &mut Parts<'a>,
    ) -> Option<Picture<'a>> {
        match image {
            ImageOf::Gradient(gradient) => Some(Picture::Gradient(gradient)),
            ImageOf::Solid(color) => Some(Picture::Color(values::color(&self.style, color))),
            ImageOf::Url(_) | ImageOf::Src(_) => {
                let data = parts.next()?.as_ref()?;
                match &data.image {
                    ImageData::Raster(raster) => {
                        Some(Picture::Raster(raster.oriented(&self.style), density))
                    }
                    #[cfg(feature = "svg")]
                    ImageData::Svg(svg) if !svg.intrinsic_dimensions.degenerate_view_box => {
                        Some(Picture::Svg(svg, density))
                    }
                    _ => None,
                }
            }
            ImageOf::CrossFade(items) => {
                let given = items.iter().map(|item| {
                    let percent = item.percent();
                    percent.map(|percent| (percent / 100.0).clamp(0.0, 1.0))
                });
                let shares = shares(&given.collect::<Vec<_>>());
                let mut images = Vec::with_capacity(items.len());
                let mut whole = true;
                for (item, share) in items.iter().zip(shares) {
                    let picture = match &item.source {
                        CrossFadeSource::Color(color) => {
                            Some(Picture::Color(values::color(&self.style, color)))
                        }
                        CrossFadeSource::Image(image) => {
                            let waits = parts.as_slice().first().and_then(Option::as_ref);
                            let used = self.context.dom.used_image(image);
                            let is_waiting = matches!(used.0, ImageOf::Url(_) | ImageOf::Src(_))
                                && waits.is_some_and(|data| data.status == Status::Loading);
                            whole &= !is_waiting;
                            self.picture(used, parts)
                        }
                    };
                    images.extend(picture.map(|picture| (share, picture)));
                }
                if !whole {
                    return None;
                }
                Some(mixed(&images).map_or(Picture::Faded(images), Picture::Color))
            }
            ImageOf::None | ImageOf::Set(_) | ImageOf::LightDark(..) => None,
        }
    }

    /// Draws `picture` from the origin, `size` (device px) large
    pub(super) fn draw_picture(&self, scene: &mut Scene, picture: &Picture, size: Size) {
        let area = size.to_rect();
        let (rule, here) = (Fill::NonZero, Affine::IDENTITY);
        match picture {
            Picture::Color(color) => scene.fill(rule, here, *color, None, &area),
            Picture::Gradient(gradient) => {
                let (gradient, own) = to_peniko_gradient(&self.style, gradient, area, self.scale);
                let brush = acde_scene::Paint::Gradient(&gradient);
                scene.fill(rule, here, brush, own, &area);
            }
            Picture::Raster(raster, _) => {
                let quality = super::to_image_quality(*self.style.groups.image_rendering());
                let brush = super::to_peniko_image(raster, quality);
                let (width, height) = (f64::from(raster.width), f64::from(raster.height));
                let own = Affine::scale_non_uniform(size.width / width, size.height / height);
                let pixels = Rect::new(0.0, 0.0, width, height);
                scene.fill(rule, own, brush.as_ref(), None, &pixels);
            }
            #[cfg(feature = "svg")]
            Picture::Svg(svg, _) => {
                let px = size / self.scale_of_images();
                let shown = super::ShownSvg {
                    size: (size.width as f32, size.height as f32),
                    px: (px.width as f32, px.height as f32),
                    dark: self.images_are_dark(),
                    fitted: false,
                };
                super::draw_svg_image(scene, svg, shown, here, &self.context.again);
            }
            Picture::Faded(images) => {
                let plain = BlendMode::from(Mix::Normal);
                scene.push_layer(rule, plain, ALMOST_OPAQUE, here, &area, None, None);
                for (share, picture) in images {
                    let sum = BlendMode::new(Mix::Normal, Compose::Plus);
                    scene.push_layer(rule, sum, *share, here, &area, None, None);
                    self.draw_picture(scene, picture, size);
                    scene.pop_layer();
                }
                scene.pop_layer();
            }
        }
    }
}

/// The shares of the images of a `cross-fade()`: those that say none have what the others leave,
/// and all are less when they are more than the whole
fn shares(given: &[Option<f32>]) -> Vec<f32> {
    let silent = given.iter().filter(|share| share.is_none()).count().max(1) as f32;
    let sum: f32 = given.iter().flatten().sum();
    let rest = (1.0 - sum).max(0.0) / silent;
    let by = sum.max(1.0).recip();
    let used = |share: &Option<f32>| share.unwrap_or(rest) * by;
    given.iter().map(used).collect()
}

/// The color that `images` are together when each of them is one
fn mixed(images: &[(f32, Picture)]) -> Option<Color> {
    let mut sum = [0.0_f32; 4];
    for (share, picture) in images {
        let Picture::Color(color) = picture else {
            return None;
        };
        let [r, g, b, alpha] = color.components;
        let part = share * alpha;
        for (sum, component) in sum.iter_mut().zip([r * part, g * part, b * part, part]) {
            *sum += component;
        }
    }
    let [r, g, b, alpha] = sum;
    if alpha <= 0.0 {
        return Some(Color::TRANSPARENT);
    }
    Some(Color::new([r / alpha, g / alpha, b / alpha, alpha]))
}
