//! acrender: colour management of decoded raster images.
//!
//! Browsers draw an image by its embedded ICC profile: the bytes of a Display P3 or Adobe RGB
//! picture are not sRGB. [`managed`] converts RGBA8 pixels from their profile into sRGB (what the
//! rest of the renderer draws, clipped to sRGB like Chrome on an sRGB screen) and, when some pixel
//! lies outside sRGB, also into Display P3, so a host with a wide-gamut output can show those
//! colours (see `RasterImageData::display_p3` and [`take_wide_rasters`]).

use std::ops::Range;
use std::sync::{Arc, LazyLock, Mutex, OnceLock};

use crate::node::RasterImageData;

use acss::properties::keywords::ImageOrientation;
use image::metadata::Orientation;
use linebender_resource_handle::{Blob, WeakBlob};
use moxcms::{ColorProfile, DataColorSpace, Layout, TransformOptions};

/// Decodes a raster image (any format the image crate was built with) into RGBA8 drawn by its embedded colour profile:
/// `data` in sRGB and, when some pixel lies outside sRGB, `display_p3` (noted for [`take_wide_rasters`]), turned the way
/// its EXIF orientation says (css-images-3 `image-orientation: from-image`). This is what `<img>`, CSS images and the
/// rasters inside SVG images go through.
pub fn decode_raster(bytes: &[u8]) -> image::ImageResult<RasterImageData> {
    let (image, icc, orientation) = decode_with_profile(bytes)?;
    let (width, height) = (image.width(), image.height());
    let rgb = image.color().has_color();
    let rgba = image.into_rgba8().into_raw();
    let mut raster = drawn_by(icc.as_deref().filter(|_| rgb), rgba, (width, height));
    raster.turned = (orientation != Orientation::NoTransforms).then(|| {
        Arc::new(Turned {
            by: orientation,
            stored: OnceLock::new(),
        })
    });
    Ok(raster)
}

/// The pixels `rgba` of an image of the size `width` x `height` as the profile `icc` has them drawn
pub(crate) fn drawn_by(
    icc: Option<&[u8]>,
    rgba: Vec<u8>,
    (width, height): (u32, u32),
) -> RasterImageData {
    let Some(managed) = icc.and_then(|icc| managed(&rgba, icc)) else {
        return RasterImageData::new(width, height, Arc::new(rgba));
    };
    let raster = RasterImageData::new(width, height, Arc::new(managed.srgb))
        .with_display_p3(managed.display_p3.map(Arc::new));
    if let Some(p3) = &raster.display_p3 {
        note_wide_raster(&raster.data, p3, width, height);
    }
    raster
}

/// A part of an image that was made (see [`RasterImageData::part`])
struct Part {
    /// The image (its `data`) and where in it
    of: (u64, [u32; 4]),
    data: WeakBlob<u8>,
    display_p3: Option<WeakBlob<u8>>,
}

static PARTS: Mutex<Vec<Part>> = Mutex::new(Vec::new());

/// How the EXIF orientation of an image turned its pixels
#[derive(Debug)]
pub(crate) struct Turned {
    by: Orientation,
    /// The image as the file has it, made when a box asks for it
    stored: OnceLock<RasterImageData>,
}

impl PartialEq for Turned {
    fn eq(&self, other: &Self) -> bool {
        self.by == other.by
    }
}

impl RasterImageData {
    /// The image as a box of this style shows it: `image-orientation: none` shows the pixels as the
    /// file has them, but not those of another origin, which would tell the page how they are turned
    /// (css-images-3 §6.1)
    pub fn oriented(&self, style: &acss::ComputedStyle) -> &RasterImageData {
        let by_file = *style.groups.image_orientation() == ImageOrientation::FromImage;
        match &self.turned {
            Some(turned) if !by_file && self.origin_clean => {
                turned.stored.get_or_init(|| self.turned_back(turned.by))
            }
            _ => self,
        }
    }

    /// The part of the image from `x` to `y` (its pixels), an image of its own: nothing of what is
    /// around it gets into its edges when it is drawn larger. Parts of an image that are still used
    /// are not made again
    pub fn part(&self, x: Range<u32>, y: Range<u32>) -> RasterImageData {
        let (x, y) = (
            x.start.min(self.width)..x.end.min(self.width),
            y.start.min(self.height)..y.end.min(self.height),
        );
        if (&x, &y) == (&(0..self.width), &(0..self.height)) {
            return self.clone();
        }
        let (pixels, wide) = self.shown();
        let of = (pixels.id(), [x.start, y.start, x.end, y.end]);
        let mut parts = PARTS.lock().unwrap_or_else(|e| e.into_inner());
        parts.retain(|part| part.data.upgrade().is_some());
        let same = parts.iter().find(|part| part.of == of);
        let made = |data, display_p3| RasterImageData {
            width: x.end.saturating_sub(x.start),
            height: y.end.saturating_sub(y.start),
            data,
            origin_clean: self.origin_clean,
            display_p3,
            turned: None,
            moving: None,
        };
        if let Some(part) = same
            && let Some(data) = part.data.upgrade()
        {
            let display_p3 = part.display_p3.as_ref().and_then(WeakBlob::upgrade);
            return made(data, display_p3);
        }
        let cut = |pixels: &Blob<u8>| {
            let row = |y: u32| {
                let at = |x: u32| (y as usize * self.width as usize + x as usize) * 4;
                pixels
                    .data()
                    .get(at(x.start)..at(x.end))
                    .unwrap_or_default()
            };
            Blob::new(Arc::new(
                y.clone().flat_map(row).copied().collect::<Vec<u8>>(),
            ))
        };
        let part = made(cut(&pixels), wide.as_ref().map(cut));
        if let Some(p3) = &part.display_p3 {
            note_wide_raster(&part.data, p3, part.width, part.height);
        }
        parts.push(Part {
            of,
            data: part.data.downgrade(),
            display_p3: part.display_p3.as_ref().map(Blob::downgrade),
        });
        part
    }

    fn turned_back(&self, by: Orientation) -> RasterImageData {
        let back = match by {
            Orientation::Rotate90 => Orientation::Rotate270,
            Orientation::Rotate270 => Orientation::Rotate90,
            itself => itself,
        };
        let pixels = |data: &Blob<u8>| {
            let image = image::RgbaImage::from_raw(self.width, self.height, data.data().to_vec())?;
            let mut image = image::DynamicImage::ImageRgba8(image);
            image.apply_orientation(back);
            Some((
                image.width(),
                image.height(),
                Arc::new(image.into_rgba8().into_raw()),
            ))
        };
        let Some((width, height, data)) = pixels(&self.data) else {
            return self.clone();
        };
        let display_p3 = self.display_p3.as_ref().and_then(pixels);
        let stored = RasterImageData::new(width, height, data)
            .with_display_p3(display_p3.map(|(_, _, data)| data));
        if let Some(p3) = &stored.display_p3 {
            note_wide_raster(&stored.data, p3, width, height);
        }
        stored
    }
}

/// Decodes a raster image and reads its embedded ICC profile and its orientation, which the decoder only gives before
/// the pixels are taken; the allocation check is `ImageReader::decode`'s.
fn decode_with_profile(
    bytes: &[u8],
) -> image::ImageResult<(image::DynamicImage, Option<Vec<u8>>, Orientation)> {
    use image::ImageDecoder as _;
    let mut decoder = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .expect("IO errors impossible with Cursor")
        .into_decoder()?;
    image::Limits::default().reserve(decoder.total_bytes())?;
    let icc = decoder.icc_profile().ok().flatten();
    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut image = image::DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok((image, icc, orientation))
}

/// RGBA8 pixels after colour management: `srgb` always, `display_p3` only when the image holds
/// colours outside sRGB.
pub(crate) struct Managed {
    pub srgb: Vec<u8>,
    pub display_p3: Option<Vec<u8>>,
}

/// Converts straight-alpha RGBA8 `rgba` from the colour profile `icc` into sRGB (and Display P3
/// when needed). `None` when there is nothing to do: the profile cannot be read, is not an RGB
/// profile, or draws the same as sRGB.
pub(crate) fn managed(rgba: &[u8], icc: &[u8]) -> Option<Managed> {
    let profile = ColorProfile::new_from_slice(icc).ok()?;
    if profile.color_space != DataColorSpace::Rgb || !rgba.len().is_multiple_of(4) {
        return None;
    }
    let to = |target: &ColorProfile| -> Option<Vec<u8>> {
        let transform = profile
            .create_transform_8bit(
                Layout::Rgba,
                target,
                Layout::Rgba,
                TransformOptions::default(),
            )
            .ok()?;
        let mut out = vec![0u8; rgba.len()];
        transform.transform(rgba, &mut out).ok()?;
        Some(out)
    };
    let srgb_profile = ColorProfile::new_srgb();
    if draws_as_srgb(&to_probe(&profile, &srgb_profile)?) {
        return None;
    }
    let srgb = to(&srgb_profile)?;
    let display_p3 = to(&ColorProfile::new_display_p3()).filter(|p3| outside_srgb(p3));
    Some(Managed { srgb, display_p3 })
}

/// The probe colours (corners of the RGB cube and a grey ramp) through `profile` → sRGB.
fn to_probe(profile: &ColorProfile, srgb: &ColorProfile) -> Option<(Vec<u8>, Vec<u8>)> {
    let mut probe = Vec::new();
    for v in [0u8, 51, 102, 153, 204, 255] {
        probe.extend_from_slice(&[v, v, v, 255]);
    }
    for rgb in [
        [255, 0, 0],
        [0, 255, 0],
        [0, 0, 255],
        [255, 255, 0],
        [0, 255, 255],
        [255, 0, 255],
        [200, 120, 80],
    ] {
        probe.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
    }
    let transform = profile
        .create_transform_8bit(
            Layout::Rgba,
            srgb,
            Layout::Rgba,
            TransformOptions::default(),
        )
        .ok()?;
    let mut out = vec![0u8; probe.len()];
    transform.transform(&probe, &mut out).ok()?;
    Some((probe, out))
}

/// Whether the profile maps every probe colour onto itself (within rounding): an sRGB profile
/// under another name, which needs no conversion.
fn draws_as_srgb((probe, out): &(Vec<u8>, Vec<u8>)) -> bool {
    probe.iter().zip(out).all(|(a, b)| a.abs_diff(*b) <= 1)
}

/// Whether some Display P3 pixel lies outside sRGB by more than rounding.
fn outside_srgb(p3: &[u8]) -> bool {
    static LINEAR: LazyLock<[f32; 256]> = LazyLock::new(|| {
        std::array::from_fn(|i| {
            let c = i as f32 / 255.0;
            if c <= 0.04045 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        })
    });
    const P3_TO_SRGB: [[f32; 3]; 3] = [
        [1.224_940_2, -0.224_940_2, 0.0],
        [-0.042_056_955, 1.042_057, 0.0],
        [-0.019_637_555, -0.078_636_05, 1.098_273_6],
    ];
    const SLACK: f32 = 0.002;
    p3.as_chunks::<4>().0.iter().any(|px| {
        if px[3] == 0 {
            return false;
        }
        let l = [
            LINEAR[px[0] as usize],
            LINEAR[px[1] as usize],
            LINEAR[px[2] as usize],
        ];
        P3_TO_SRGB.iter().any(|row| {
            let c = row[0] * l[0] + row[1] * l[1] + row[2] * l[2];
            !(-SLACK..=1.0 + SLACK).contains(&c)
        })
    })
}

/// A decoded raster with colours outside sRGB: its sRGB pixels (`data`, the blob the renderer
/// draws) and the same image in Display P3.
#[derive(Clone)]
pub struct WideRaster {
    pub data: Blob<u8>,
    pub display_p3: Blob<u8>,
    pub width: u32,
    pub height: u32,
}

struct Noted {
    data: WeakBlob<u8>,
    display_p3: WeakBlob<u8>,
    width: u32,
    height: u32,
}

static NOTED: LazyLock<Mutex<Vec<Noted>>> = LazyLock::new(Mutex::default);

/// Notes a wide raster for the host (see [`take_wide_rasters`]). Only weak references are kept, so
/// a host that never takes them holds no pixels alive.
fn note_wide_raster(data: &Blob<u8>, display_p3: &Blob<u8>, width: u32, height: u32) {
    let mut noted = NOTED.lock().unwrap_or_else(|e| e.into_inner());
    noted.retain(|n| n.data.upgrade().is_some());
    noted.push(Noted {
        data: data.downgrade(),
        display_p3: display_p3.downgrade(),
        width,
        height,
    });
}

/// The wide rasters decoded since the last call whose pixels are still alive, oldest first. A host
/// with a wide-gamut output takes them to prepare their Display P3 pixels for drawing; the renderer
/// itself keeps drawing `data`.
pub fn take_wide_rasters() -> Vec<WideRaster> {
    let noted = std::mem::take(&mut *NOTED.lock().unwrap_or_else(|e| e.into_inner()));
    noted
        .into_iter()
        .filter_map(|n| {
            Some(WideRaster {
                data: n.data.upgrade()?,
                display_p3: n.display_p3.upgrade()?,
                width: n.width,
                height: n.height,
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icc(name: &str) -> Vec<u8> {
        let profile = match name {
            "p3" => ColorProfile::new_display_p3(),
            "adobe" => ColorProfile::new_adobe_rgb(),
            _ => ColorProfile::new_srgb(),
        };
        profile.encode().expect("icc")
    }

    fn halves(a: [u8; 3], b: [u8; 3]) -> Vec<u8> {
        [a, b]
            .iter()
            .flat_map(|c| [c[0], c[1], c[2], 255])
            .collect()
    }

    #[test]
    fn a_picture_is_turned_the_way_its_exif_says() {
        use image::ImageEncoder as _;
        let mut pixels = vec![255u8; 16 * 8 * 3];
        pixels[..3 * 8].fill(0);
        for row in pixels.chunks_mut(16 * 3) {
            row[..8 * 3].fill(0);
        }
        let exif = |orientation: u8| {
            let mut tiff = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
            tiff.extend([orientation, 0, 0, 0, 0, 0, 0, 0]);
            tiff
        };
        let encode = |encoder: &mut dyn FnMut(&mut Vec<u8>)| {
            let mut out = Vec::new();
            encoder(&mut out);
            decode_raster(&out).unwrap()
        };
        let kind = image::ExtendedColorType::Rgb8;
        // the left half is black; turned clockwise that is the top, turned back the bottom
        let shown = acss::ComputedStyle::initial(&acss::Device::default()).unwrap();
        let mut stored = shown.clone();
        Arc::make_mut(&mut stored.groups.inherited_box).image_orientation = ImageOrientation::None;
        for (orientation, size, black) in [(1, (16, 8), 0), (6, (8, 16), 0), (8, (8, 16), 15)] {
            let png = encode(&mut |out| {
                let mut encoder = image::codecs::png::PngEncoder::new(out);
                encoder.set_exif_metadata(exif(orientation)).unwrap();
                encoder.write_image(&pixels, 16, 8, kind).unwrap();
            });
            let jpeg = encode(&mut |out| {
                let mut encoder = image::codecs::jpeg::JpegEncoder::new(out);
                encoder.set_exif_metadata(exif(orientation)).unwrap();
                encoder.write_image(&pixels, 16, 8, kind).unwrap();
            });
            for raster in [png, jpeg] {
                assert_eq!((raster.width, raster.height), size, "{orientation}");
                let at = black * size.0 as usize * 4;
                let other = raster.data.as_ref().len() - 4 - at;
                let dark = |at: usize| raster.data.as_ref()[at] < 40;
                assert!(dark(at) && !dark(other), "{orientation}");

                assert_eq!(raster.oriented(&shown), &raster, "{orientation}");
                let as_stored = raster.oriented(&stored);
                assert_eq!(
                    (as_stored.width, as_stored.height),
                    (16, 8),
                    "{orientation}"
                );
                let row = &as_stored.data.as_ref()[..16 * 4];
                assert!(row[0] < 40 && row[15 * 4] > 200, "{orientation}");
                let foreign = RasterImageData {
                    origin_clean: false,
                    ..raster.clone()
                };
                assert_eq!(foreign.oriented(&stored), &foreign, "{orientation}");
            }
        }
    }

    #[test]
    fn a_part_of_an_image_is_made_once_while_it_is_used() {
        let pixels: Vec<u8> = (0..4 * 3 * 2).collect();
        let image = RasterImageData::new(3, 2, Arc::new(pixels));
        let part = image.part(1..3, 0..2);
        assert_eq!((part.width, part.height), (2, 2));
        let bytes = [4..12, 16..24].into_iter().flatten().collect::<Vec<u8>>();
        assert_eq!(part.data.data(), bytes);
        assert_eq!(image.part(1..3, 0..2).data.id(), part.data.id());
        assert_ne!(image.part(1..2, 0..2).data.id(), part.data.id());
        assert_eq!(image.part(0..3, 0..9).data.id(), image.data.id());
        assert_eq!(image.part(5..7, 0..2).data.data(), []);
    }

    #[test]
    fn a_display_p3_image_is_drawn_in_srgb_and_keeps_its_p3_pixels_when_they_leave_srgb() {
        let pixels = halves([0, 255, 0], [200, 120, 80]);
        let managed = managed(&pixels, &icc("p3")).expect("a P3 image is converted");
        let near =
            |got: &[u8], want: [u8; 3]| got.iter().zip(want).all(|(g, w)| g.abs_diff(w) <= 1);
        assert!(
            near(&managed.srgb[0..3], [0, 255, 0]),
            "P3 green clips to sRGB green: {:?}",
            &managed.srgb[0..3]
        );
        assert!(
            near(&managed.srgb[4..7], [213, 115, 70]),
            "an in-gamut P3 colour moves like Chrome's: {:?}",
            &managed.srgb[4..7]
        );
        let p3 = managed.display_p3.expect("P3 green is outside sRGB");
        assert!(
            near(&p3[0..3], [0, 255, 0]) && near(&p3[4..7], [200, 120, 80]),
            "{p3:?}"
        );
    }

    #[test]
    fn an_image_inside_srgb_keeps_no_p3_copy_and_an_srgb_profile_changes_nothing() {
        let inside =
            managed(&halves([200, 120, 80], [128, 128, 128]), &icc("p3")).expect("converted");
        assert!(
            inside.display_p3.is_none(),
            "every colour fits sRGB: no second copy to draw"
        );
        assert!(managed(&halves([0, 255, 0], [200, 120, 80]), &icc("srgb")).is_none());
        assert!(managed(&halves([0, 255, 0], [200, 120, 80]), b"not a profile").is_none());
    }

    #[test]
    fn adobe_rgb_green_reaches_p3_clipped_like_chrome() {
        let managed =
            managed(&halves([0, 255, 0], [200, 120, 80]), &icc("adobe")).expect("converted");
        let p3 = managed.display_p3.expect("Adobe green is outside sRGB");
        assert!(
            p3[0] <= 1 && p3[1] >= 249 && p3[2].abs_diff(45) <= 3,
            "{:?}",
            &p3[0..3]
        );
        assert!(
            managed.srgb[4].abs_diff(224) <= 1
                && managed.srgb[5].abs_diff(121) <= 1
                && managed.srgb[6].abs_diff(77) <= 1,
            "{:?}",
            &managed.srgb[4..7]
        );
    }

    #[test]
    fn the_host_takes_each_live_wide_raster_once() {
        let data = Blob::new(std::sync::Arc::new(vec![0u8; 4]));
        let p3 = Blob::new(std::sync::Arc::new(vec![0u8; 4]));
        note_wide_raster(&data, &p3, 1, 1);
        let gone = Blob::new(std::sync::Arc::new(vec![1u8; 4]));
        note_wide_raster(&gone, &p3, 1, 1);
        let gone_id = gone.id();
        drop(gone);
        let taken: Vec<_> = take_wide_rasters()
            .into_iter()
            .filter(|w| w.data.id() == data.id() || w.data.id() == gone_id)
            .collect();
        assert_eq!(taken.len(), 1, "a dropped image is not handed out");
        assert_eq!(taken[0].display_p3.id(), p3.id());
        assert!(
            take_wide_rasters().iter().all(|w| w.data.id() != data.id()),
            "taken once"
        );
    }
}
