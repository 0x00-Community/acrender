//! acrender: an image file that is read picture by picture, as it comes in: what the `ImageDecoder`
//! of WebCodecs asks for. A page that only shows an image goes through [`crate::decode_raster`].

use image::{Frames, ImageFormat};

use crate::image_color::decode_raster;
use crate::moving::{Said, frames};
use crate::node::RasterImageData;
use crate::traits::net::Bytes;

/// What a file says about its pictures before they are decoded
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImageFacts {
    pub animated: bool,
    /// How often it is played again after the first time; none for always
    pub again: Option<u32>,
    /// How long each picture that is all there is shown, in microseconds as the file has it. A file
    /// that is not animated has one picture without a time
    pub lasts: Vec<u32>,
}

impl ImageFacts {
    fn still() -> Self {
        Self {
            animated: false,
            again: Some(0),
            lasts: vec![0],
        }
    }
}

/// The file is broken, or of another kind than it was said to be
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BrokenImage;

/// Where the pictures come from, and how many it gave
struct Source {
    frames: Frames<'static>,
    said: Said,
    given: usize,
    /// How much of the file it reads
    reads: usize,
}

/// See the module documentation
pub struct ImageFile {
    format: ImageFormat,
    bytes: Vec<u8>,
    whole: bool,
    source: Option<Source>,
}

impl ImageFile {
    /// A file of the type `mime`, of which nothing is there yet; none for what is not decoded
    pub fn new(mime: &str) -> Option<Self> {
        let format = match mime.to_ascii_lowercase().as_str() {
            "image/png" | "image/x-png" | "image/apng" => ImageFormat::Png,
            "image/jpeg" | "image/jpg" | "image/pjpeg" => ImageFormat::Jpeg,
            "image/gif" => ImageFormat::Gif,
            "image/webp" => ImageFormat::WebP,
            "image/bmp" => ImageFormat::Bmp,
            _ => return None,
        };
        Some(Self {
            format,
            bytes: Vec::new(),
            whole: false,
            source: None,
        })
    }

    /// The next part of the file came, and whether it is the last
    pub fn feed(&mut self, more: &[u8], last: bool) {
        self.bytes.extend_from_slice(more);
        self.whole |= last;
    }

    /// What is known of its pictures so far; none until enough of it is there
    pub fn facts(&self) -> Result<Option<ImageFacts>, BrokenImage> {
        let known = self.known();
        if known.is_none() && (self.whole || self.is_other()) {
            return Err(BrokenImage);
        }
        Ok(known)
    }

    /// Whether the start of it is that of another kind of file
    fn is_other(&self) -> bool {
        self.bytes.len() >= 16 && image::guess_format(&self.bytes).ok() != Some(self.format)
    }

    fn known(&self) -> Option<ImageFacts> {
        if self.is_other() {
            return None;
        }
        let walk = Walk(&self.bytes);
        let animated = match self.format {
            ImageFormat::Gif => return gif(walk),
            ImageFormat::Png => png(walk)?,
            // it is decoded from the whole file only
            ImageFormat::WebP if !self.whole => return None,
            ImageFormat::WebP => webp(walk)?,
            _ => None,
        };
        animated.or_else(|| {
            let file = std::io::Cursor::new(&self.bytes);
            let size = image::ImageReader::with_format(file, self.format).into_dimensions();
            size.is_ok().then(ImageFacts::still)
        })
    }

    /// The picture `index`, which [`Self::facts`] counts
    pub fn picture(&mut self, index: usize) -> Option<RasterImageData> {
        if !self.known()?.animated {
            return decode_raster(&self.bytes).ok();
        }
        let passed = |source: &Source| source.given > index;
        let late = |source: &Source| source.reads < self.bytes.len();
        // one that reads less of the file ends where that did
        if self
            .source
            .as_ref()
            .is_none_or(|source| passed(source) || late(source))
        {
            self.source = self.open();
        }
        let source = self.source.as_mut()?;
        loop {
            let Some(Ok(frame)) = source.frames.next() else {
                self.source = None;
                return None;
            };
            source.given += 1;
            if source.given > index {
                return Some(source.said.picture(frame.into_buffer()));
            }
        }
    }

    fn open(&self) -> Option<Source> {
        let bytes = Bytes::copy_from_slice(&self.bytes);
        let (frames, said) = frames(&bytes, self.format).ok()??;
        Some(Source {
            frames,
            said,
            given: 0,
            reads: bytes.len(),
        })
    }
}

/// What is left of a file
struct Walk<'a>(&'a [u8]);

impl<'a> Walk<'a> {
    fn take(&mut self, many: usize) -> Option<&'a [u8]> {
        let (taken, left) = self.0.split_at_checked(many)?;
        self.0 = left;
        Some(taken)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.take(N)?.try_into().ok()
    }

    fn byte(&mut self) -> Option<u8> {
        self.array::<1>().map(|[byte]| byte)
    }

    /// The blocks of a GIF up to the empty one that ends them; their first one
    fn blocks(&mut self) -> Option<&'a [u8]> {
        let mut first = None;
        loop {
            let length = self.byte()?;
            let block = self.take(length.into())?;
            if length == 0 {
                return Some(first.unwrap_or_default());
            }
            first.get_or_insert(block);
        }
    }

    /// The table of colours the flags of a GIF tell of
    fn colours(&mut self, flags: u8) -> Option<()> {
        let many = if flags & 0x80 == 0 {
            0
        } else {
            3 << ((flags & 7) + 1)
        };
        self.take(many).map(|_| ())
    }

    /// The name and the data of a chunk of a PNG
    fn png_chunk(&mut self) -> Option<([u8; 4], &'a [u8])> {
        let length = u32::from_be_bytes(self.array()?);
        let name = self.array()?;
        let data = self.take(length.try_into().ok()?)?;
        self.take(4)?;
        Some((name, data))
    }

    /// The name and the data of a chunk of a WebP
    fn riff_chunk(&mut self) -> Option<([u8; 4], &'a [u8])> {
        let name = self.array()?;
        let length = usize::try_from(u32::from_le_bytes(self.array()?)).ok()?;
        let data = self.take(length)?;
        // the last one may do without what makes its length even
        self.take(length % 2);
        Some((name, data))
    }
}

fn gif(mut walk: Walk<'_>) -> Option<ImageFacts> {
    let [.., flags, _, _] = walk.array::<13>()?;
    walk.colours(flags)?;
    let mut facts = ImageFacts {
        again: Some(0),
        ..ImageFacts::default()
    };
    let mut loops = false;
    // what is not all there is not counted
    let mut lasts = 0;
    let mut one = || {
        match walk.byte()? {
            0x21 => match walk.byte()? {
                0xF9 => {
                    if let [_, low, high, ..] = walk.blocks()? {
                        lasts = u32::from(u16::from_le_bytes([*low, *high])) * 10_000;
                    }
                }
                0xFF => {
                    let mut data = Walk(walk.0);
                    let name = walk.blocks()?;
                    if [&b"NETSCAPE2.0"[..], b"ANIMEXTS1.0"].contains(&name) {
                        data.take(12)?;
                        if let [1, low, high, ..] = data.blocks()? {
                            loops = true;
                            let plays = u16::from_le_bytes([*low, *high]);
                            facts.again = (plays != 0).then_some(plays.into());
                        }
                    }
                }
                _ => _ = walk.blocks()?,
            },
            0x2C => {
                let [.., flags] = walk.array::<9>()?;
                walk.colours(flags)?;
                walk.byte()?;
                walk.blocks()?;
                facts.lasts.push(std::mem::take(&mut lasts));
            }
            _ => return None,
        }
        Some(())
    };
    while one().is_some() {}
    facts.animated = loops || facts.lasts.len() > 1;
    (!facts.lasts.is_empty()).then_some(facts)
}

/// None while it is not known whether it is animated, then what it says if it is
fn png(mut walk: Walk<'_>) -> Option<Option<ImageFacts>> {
    walk.take(8)?;
    let mut facts: Option<ImageFacts> = None;
    // how long the picture lasts whose data comes
    let mut coming = None;
    loop {
        // the data of a still image need not be there
        let is_data = walk.0.get(4..8) == Some(b"IDAT");
        if is_data && facts.is_none() {
            return Some(None);
        }
        let Some((name, data)) = walk.png_chunk() else {
            break;
        };
        match (&name, &mut facts) {
            (b"acTL", _) => {
                let plays = u32::from_be_bytes(data.get(4..8)?.try_into().ok()?);
                facts = Some(ImageFacts {
                    animated: true,
                    again: plays.checked_sub(1),
                    lasts: Vec::new(),
                });
            }
            (b"fcTL" | b"IEND", Some(facts)) => {
                facts.lasts.extend(coming.take());
                if let Some(&[much, less, of, of_less]) = data.get(20..24) {
                    let of = match u16::from_be_bytes([of, of_less]) {
                        0 => 100,
                        of => u64::from(of),
                    };
                    let much = u64::from(u16::from_be_bytes([much, less]));
                    coming = u32::try_from(much * 1_000_000 / of).ok();
                }
            }
            _ => {}
        }
        if &name == b"IEND" {
            break;
        }
    }
    let facts = facts?;
    (!facts.lasts.is_empty()).then_some(Some(facts))
}

/// As [`png`]
fn webp(mut walk: Walk<'_>) -> Option<Option<ImageFacts>> {
    walk.take(12)?;
    let (name, data) = walk.riff_chunk()?;
    if &name != b"VP8X" || data.first()? & 2 == 0 {
        return Some(None);
    }
    let mut facts = ImageFacts {
        animated: true,
        ..ImageFacts::default()
    };
    while let Some((name, data)) = walk.riff_chunk() {
        match &name {
            b"ANIM" => {
                let plays = u16::from_le_bytes(data.get(4..6)?.try_into().ok()?);
                facts.again = u32::from(plays).checked_sub(1);
            }
            b"ANMF" => {
                let &[low, middle, high] = data.get(12..15)? else {
                    return None;
                };
                let ms = u32::from_le_bytes([low, middle, high, 0]);
                facts.lasts.push(ms.saturating_mul(1000));
            }
            _ => {}
        }
    }
    // the decoder wants all of it
    let is_all = walk.0.is_empty() && !facts.lasts.is_empty();
    is_all.then_some(Some(facts))
}

#[cfg(test)]
mod tests;
