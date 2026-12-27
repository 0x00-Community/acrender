//! acrender: `border-image` (css-borders-4 §6), drawn as Blink's `NinePieceImagePainter` does: the
//! image is cut in nine by `border-image-slice`, its corners fill those of the border image area,
//! and its edges and middle are stretched or tiled between them
use super::background::default_sizing;
use super::{ElementCx, to_image_quality, to_peniko_image};
use crate::gradient::to_peniko_gradient;
use crate::values;
use acde_scene::{PaintScene, Scene};
use acdom::acss::values::border_image::{ComputedBorderImageSides, SideOf};
use acdom::acss::values::calc::ComputedLp;
use acdom::acss::values::image::ImageOf;
use acdom::node::{ImageData, RasterImageData, Status};
use kurbo::{Affine, Rect, Shape as _, Size, Vec2};
use peniko::Fill;

/// What is cut in nine, in units of its own: the pixels of a raster image, device px of the others
struct Picture {
    size: Size,
    /// The units of what `border-image-slice` calls 1
    number: f64,
    /// The device px of a unit
    device: f64,
    source: Source,
}

enum Source {
    Raster(RasterImageData, peniko::ImageQuality),
    Gradient(peniko::Gradient, Option<Affine>),
    #[cfg(feature = "svg")]
    Svg(Scene),
}

impl Picture {
    /// What to draw of it where only its part `part` shows, and where that starts
    fn cut(&self, part: Rect) -> (Cut<'_>, Vec2) {
        match &self.source {
            Source::Raster(raster, quality) => {
                let part = part.expand();
                let (x, y) = (
                    part.x0 as u32..part.x1 as u32,
                    part.y0 as u32..part.y1 as u32,
                );
                let brush = to_peniko_image(&raster.part(x, y), *quality);
                (Cut::Raster(brush), part.origin().to_vec2())
            }
            Source::Gradient(gradient, own) => (Cut::Gradient(gradient, *own), Vec2::ZERO),
            #[cfg(feature = "svg")]
            Source::Svg(picture) => (Cut::Svg(picture), Vec2::ZERO),
        }
    }
}

enum Cut<'a> {
    Raster(peniko::ImageBrush),
    Gradient(&'a peniko::Gradient, Option<Affine>),
    #[cfg(feature = "svg")]
    Svg(&'a Scene),
}

impl Cut<'_> {
    /// Draws its part `part`, which `at` maps to where it goes
    fn draw(&self, scene: &mut impl PaintScene, at: Affine, part: Rect) {
        match self {
            Cut::Raster(brush) => scene.fill(Fill::NonZero, at, brush.as_ref(), None, &part),
            Cut::Gradient(gradient, own) => {
                let brush = acde_scene::Paint::Gradient(*gradient);
                scene.fill(Fill::NonZero, at, brush, *own, &part);
            }
            #[cfg(feature = "svg")]
            Cut::Svg(picture) => {
                scene.push_clip_layer(Fill::NonZero, at, &part.to_path(0.1));
                scene.append_scene((*picture).clone(), at);
                scene.pop_layer();
            }
        }
    }
}

/// A third of an axis: from where to where it is in the image and in the border image area
#[derive(Clone, Copy, Debug)]
struct Third {
    from: (f64, f64),
    to: (f64, f64),
}

impl Third {
    fn is_empty(&self) -> bool {
        !(self.from.1 > self.from.0 && self.to.1 > self.to.0)
    }

    /// How large it draws a unit of the image
    fn scale(&self) -> f64 {
        (self.to.1 - self.to.0) / (self.from.1 - self.from.0)
    }
}

/// The three thirds of an axis `length` long in the image and from `area.0` to `area.1` on the
/// page, with these slices and widths at its ends
fn thirds(length: f64, slices: (f64, f64), area: (f64, f64), widths: (f64, f64)) -> [Third; 3] {
    let (near, far) = (area.0 + widths.0, area.1 - widths.1);
    let third = |from, to| Third { from, to };
    [
        third((0.0, slices.0), (area.0, near)),
        third((slices.0, length - slices.1), (near, far)),
        third((length - slices.1, length), (far, area.1)),
    ]
}

/// The tiles of a third: where the first starts, how far the next one is, how long each is and how
/// many there are
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tiles {
    start: f64,
    step: f64,
    length: f64,
    count: u64,
}

/// How `rule` (`border-image-repeat`) fills `third` with copies `scale` times the image's part;
/// `None` when no copy fits (`space`)
fn tiles(rule: &str, third: &Third, scale: f64) -> Option<Tiles> {
    let (start, end) = third.to;
    let room = end - start;
    let length = (third.from.1 - third.from.0) * scale;
    let of = |start: f64, step: f64, length: f64, count: f64| Tiles {
        start,
        step,
        length,
        count: count as u64,
    };
    match rule {
        "round" => {
            let count = (room / length).round().max(1.0);
            Some(of(start, room / count, room / count, count))
        }
        "repeat" => {
            // one is in the middle
            let before = ((room - length) / 2.0 / length).ceil().max(0.0);
            let first = start + (room - length) / 2.0 - before * length;
            Some(of(first, length, length, 2.0 * before + 1.0))
        }
        "space" => {
            // (a copy that fits but for rounding fits)
            let count = (room / length + 1e-6).floor();
            let gap = (room - count * length) / (count + 1.0);
            (count >= 1.0).then(|| of(start + gap, length + gap, length, count))
        }
        _ => Some(of(start, room, room, 1.0)),
    }
}

impl Tiles {
    /// Of the copy `index` of `third`: the part of the image it shows in the area, the scale it is
    /// drawn at and where the image's start is then. A copy starts and ends on whole pixels, or a
    /// line would show where two meet
    fn copy(&self, index: u64, third: &Third) -> Option<((f64, f64), f64, f64)> {
        let start = self.start + index as f64 * self.step;
        let (start, end) = match self.length >= 2.0 {
            true => (start.round(), (start + self.length).round()),
            false => (start, start + self.length),
        };
        let scale = (end - start) / (third.from.1 - third.from.0);
        let shown = (start.max(third.to.0), end.min(third.to.1));
        let part = |at: f64| third.from.0 + (at - start) / scale;
        let origin = start - third.from.0 * scale;
        (shown.1 > shown.0).then(|| ((part(shown.0), part(shown.1)), scale, origin))
    }
}

impl ElementCx<'_, '_> {
    /// Draws the box's `border-image`, and says whether it takes the place of the border: also
    /// while it loads, but not when it cannot be shown
    pub(super) fn draw_border_image(&self, scene: &mut impl PaintScene) -> bool {
        let groups = &self.style.groups;
        if matches!(groups.border_image_source(), ImageOf::None) {
            return false;
        }
        let area = self.border_image_area(groups.border_image_outset());
        let Some(picture) = self.border_picture(area.size()) else {
            let image = self.element.border_images.first().and_then(Option::as_ref);
            return image.is_some_and(|image| image.status == Status::Loading);
        };
        if area.is_zero_area() || picture.size.is_zero_area() {
            return true;
        }

        let slice = groups.border_image_slice();
        let slices = [0, 1, 2, 3].map(|side| {
            let length = match side % 2 {
                0 => picture.size.height,
                _ => picture.size.width,
            };
            let slice = match &slice.sides[side] {
                SideOf::Number(number) => f64::from(*number) * picture.number,
                SideOf::Length(share) => f64::from(share.resolve(length as f32)),
                SideOf::Auto => length,
            };
            slice.min(length)
        });
        let border = self.frame.border_width;
        let border = [border.y0, border.x1, border.y1, border.x0];
        let mut widths = [0, 1, 2, 3].map(|side| {
            let length = match side % 2 {
                0 => area.height(),
                _ => area.width(),
            };
            match &groups.border_image_width().0[side] {
                SideOf::Number(number) => f64::from(*number) * border[side],
                SideOf::Length(width) => self.border_length(width, length),
                SideOf::Auto => slices[side] * picture.device,
            }
        });
        // (they shrink together when they do not fit)
        let fit = (area.width() / (widths[1] + widths[3]))
            .min(area.height() / (widths[0] + widths[2]))
            .min(1.0);
        widths = widths.map(|width| (width * fit).round());
        widths[1] = widths[1].min(area.width() - widths[3]);
        widths[2] = widths[2].min(area.height() - widths[0]);

        let [top, right, bottom, left] = [0, 1, 2, 3].map(|side| (slices[side], widths[side]));
        let columns = thirds(
            picture.size.width,
            (left.0, right.0),
            (area.x0, area.x1),
            (left.1, right.1),
        );
        let rows = thirds(
            picture.size.height,
            (top.0, bottom.0),
            (area.y0, area.y1),
            (top.1, bottom.1),
        );
        // an edge's copies are as large as its width makes them; those of the middle as the edges'
        let along = |edges: &[Third; 3]| {
            let mut edges = [&edges[0], &edges[2]].into_iter();
            edges
                .find(|edge| !edge.is_empty())
                .map_or(1.0, Third::scale)
        };
        let repeat = groups.border_image_repeat();
        let mut budget = crate::tiles::Budget::new(self.context.again.clone());
        for (i, row) in rows.iter().enumerate() {
            for (j, column) in columns.iter().enumerate() {
                let is_middle = i == 1 && j == 1;
                if row.is_empty() || column.is_empty() || (is_middle && !slice.fill) {
                    continue;
                }
                let scales = match is_middle {
                    true => (along(&rows), along(&columns)),
                    false => (row.scale(), column.scale()),
                };
                let across = match j {
                    1 => tiles(repeat.0, column, scales.0),
                    _ => tiles("stretch", column, 1.0),
                };
                let down = match i {
                    1 => tiles(repeat.1, row, scales.1),
                    _ => tiles("stretch", row, 1.0),
                };
                let (Some(across), Some(down)) = (across, down) else {
                    continue;
                };
                self.draw_tiles(
                    scene,
                    &picture,
                    (&across, column),
                    (&down, row),
                    &mut budget,
                );
            }
        }
        true
    }

    fn draw_tiles(
        &self,
        scene: &mut impl PaintScene,
        picture: &Picture,
        (across, column): (&Tiles, &Third),
        (down, row): (&Tiles, &Third),
        budget: &mut crate::tiles::Budget,
    ) {
        let count = across.count.saturating_mul(down.count);
        let one = match &picture.source {
            #[cfg(feature = "svg")]
            Source::Svg(picture) => picture,
            _ => &Scene::new(),
        };
        if count > 1 && !budget.spend("border image", count, one) {
            return;
        }
        let part = Rect::new(column.from.0, row.from.0, column.from.1, row.from.1);
        let (cut, origin) = picture.cut(part);
        for y in 0..down.count {
            let Some((rows, scale_y, origin_y)) = down.copy(y, row) else {
                continue;
            };
            for x in 0..across.count {
                let Some((columns, scale_x, origin_x)) = across.copy(x, column) else {
                    continue;
                };
                let at = self
                    .transform
                    .pre_translate((origin_x, origin_y).into())
                    .pre_scale_non_uniform(scale_x, scale_y)
                    .pre_translate(origin);
                let part = Rect::new(columns.0, rows.0, columns.1, rows.1);
                cut.draw(scene, at, part - origin);
            }
        }
    }

    /// The border box (device px) grown by `border-image-outset`, on whole pixels
    fn border_image_area(&self, outset: &ComputedBorderImageSides) -> Rect {
        let border = self.frame.border_width;
        let border = [border.y0, border.x1, border.y1, border.x0];
        let [top, right, bottom, left] = [0, 1, 2, 3].map(|side| match &outset.0[side] {
            SideOf::Number(number) => f64::from(*number) * border[side],
            SideOf::Length(length) => self.border_length(length, 0.0),
            SideOf::Auto => 0.0,
        });
        let own = self.frame.border_box;
        Rect::new(
            (own.x0 - left).round(),
            (own.y0 - top).round(),
            (own.x1 + right).round(),
            (own.y1 + bottom).round(),
        )
    }

    /// `length` in device px, of `basis` device px
    fn border_length(&self, length: &ComputedLp, basis: f64) -> f64 {
        let basis = (basis / self.scale) as f32;
        let zoom = self.style.effective_zoom();
        f64::from(values::resolve(length, basis, zoom)) * self.scale
    }

    /// The image of the border, with an area of `area` (device px) to fill; `None` when there is
    /// none (yet)
    fn border_picture(&self, area: Size) -> Option<Picture> {
        let number = self.scale_of_images();
        let source = self.style.groups.border_image_source();
        let (source, density) = self.context.dom.used_image(source);
        let image = match source {
            ImageOf::Gradient(gradient) => {
                let (gradient, own) =
                    to_peniko_gradient(&self.style, gradient, area.to_rect(), self.scale);
                return Some(Picture {
                    size: area,
                    number,
                    device: 1.0,
                    source: Source::Gradient(gradient, own),
                });
            }
            ImageOf::Url(_) => &self.element.border_images.first()?.as_ref()?.image,
            _ => return None,
        };
        match image {
            ImageData::Raster(raster) => {
                let raster = raster.oriented(&self.style);
                let quality = to_image_quality(*self.style.groups.image_rendering());
                Some(Picture {
                    size: Size::new(raster.width.into(), raster.height.into()),
                    number: density.into(),
                    device: number,
                    source: Source::Raster(raster.clone(), quality),
                })
            }
            #[cfg(feature = "svg")]
            ImageData::Svg(svg) => {
                if svg.intrinsic_dimensions.degenerate_view_box {
                    return None;
                }
                let positive = |side: Option<f32>| side.filter(|side| *side > 0.0);
                let (width, height) = (
                    positive(svg.intrinsic_width()),
                    positive(svg.intrinsic_height()),
                );
                let ratio = match width.zip(height) {
                    Some((width, height)) => Some(width / height),
                    None => positive(svg.viewbox_aspect_ratio()),
                };
                let room = area / number;
                let (width, height) =
                    default_sizing(width, height, ratio, room.width as f32, room.height as f32);
                let size = Size::new(width.into(), height.into()) * number;
                let shown = super::ShownSvg {
                    size: (size.width as f32, size.height as f32),
                    px: (width, height),
                    dark: self.images_are_dark(),
                    fitted: false,
                };
                let mut picture = Scene::new();
                let again = &self.context.again;
                super::draw_svg_image(&mut picture, svg, shown, Affine::IDENTITY, again);
                Some(Picture {
                    size,
                    number,
                    device: 1.0,
                    source: Source::Svg(picture),
                })
            }
            ImageData::None => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_copies_of_an_edge_fill_its_room_as_the_rule_says() {
        let third = Third {
            from: (10.0, 20.0),
            to: (100.0, 135.0),
        };
        let of = |start, step, length, count| {
            Some(Tiles {
                start,
                step,
                length,
                count,
            })
        };
        assert_eq!(tiles("stretch", &third, 1.0), of(100.0, 35.0, 35.0, 1));
        assert_eq!(tiles("round", &third, 1.0), of(100.0, 8.75, 8.75, 4));
        assert_eq!(tiles("repeat", &third, 1.0), of(92.5, 10.0, 10.0, 5));
        assert_eq!(tiles("space", &third, 1.0), of(101.25, 11.25, 10.0, 3));
        assert_eq!(tiles("space", &third, 4.0), None);
        assert_eq!(tiles("repeat", &third, 4.0), of(97.5, 40.0, 40.0, 1));

        // what of a copy is past the edge is not drawn
        let copies = tiles("repeat", &third, 1.0).unwrap();
        assert_eq!(copies.copy(0, &third), Some(((17.0, 20.0), 1.0, 83.0)));
        assert_eq!(copies.copy(2, &third), Some(((10.0, 20.0), 1.0, 103.0)));
        assert_eq!(copies.copy(4, &third), Some(((10.0, 12.0), 1.0, 123.0)));
    }
}
