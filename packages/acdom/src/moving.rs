//! acrender: images that move: GIF, APNG and WebP files of more than one frame, and SVG files with
//! animations in them.
//!
//! The pictures of a page that show one image show the same frame of it. A frame is decoded on a thread
//! of its own, one ahead; where there is room, the frames stay decoded for the next time around. An
//! image that nothing on the screen shows stands still. A `<canvas>` draws the first frame
//! ([`RasterImageData::data`]), as HTML has it.

use crate::maps::HashMap;
use std::fmt;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use image::codecs::{gif::GifDecoder, png::PngDecoder, webp::WebPDecoder};
use image::metadata::{LoopCount, Orientation};
use image::{AnimationDecoder, Frames, ImageDecoder, ImageFormat, ImageResult};
use linebender_resource_handle::Blob;

use crate::image_color::drawn_by;
use crate::node::{ElementData, Gauge, ImageData, Node, RasterImageData};
use crate::traits::net::Bytes;
use crate::{BaseDocument, NodeId};

/// How much decoded frames of all images may take beyond those that are shown and those that are next
const ROOM: usize = 96 << 20;
/// A frame that says it lasts no longer than this many milliseconds lasts [`USUAL`] ones, as in browsers
const SHORTEST: f64 = 10.0;
const USUAL: f64 = 100.0;
/// An image that is this many seconds late goes on from where it is instead of catching up
const LATE: f64 = 1.0;
/// How long the thread waits before it looks for images that are gone
const SWEEP: Duration = Duration::from_secs(5);
/// What moves in a progress bar without a value goes there and back in this many seconds, as in
/// Chrome, and is drawn anew after so many
const THERE_AND_BACK: f64 = 2.5;
const BAR_FRAME: f64 = 1.0 / 60.0;

static HELD: AtomicUsize = AtomicUsize::new(0);

/// A frame, as [`RasterImageData`] has its pixels
#[derive(Clone)]
struct Shot {
    data: Blob<u8>,
    display_p3: Option<Blob<u8>>,
    /// seconds
    lasts: f64,
}

impl Shot {
    fn bytes(&self) -> usize {
        self.data.len() + self.display_p3.as_ref().map_or(0, Blob::len)
    }
}

enum Next {
    /// The thread decodes it
    Asked,
    Ready(Shot),
    /// The last frame stays
    None,
}

struct State {
    shown: Shot,
    /// Since when, in seconds of the clock of the document; none before it was on the screen
    since: Option<f64>,
    next: Next,
    /// How often it was gone through
    played: u32,
    /// The frames so far, from the first one on, while there is room for all
    kept: Vec<Shot>,
    keeps: bool,
    /// All frames are in `kept`, where this is the place of the next one
    whole: Option<usize>,
}

/// The frames of a raster image
pub(crate) struct Moving {
    bytes: Bytes,
    format: ImageFormat,
    said: Said,
    state: Mutex<State>,
}

impl fmt::Debug for Moving {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Moving({:?})", self.format)
    }
}

impl PartialEq for Moving {
    fn eq(&self, other: &Self) -> bool {
        std::ptr::eq(self, other)
    }
}

impl Drop for Moving {
    fn drop(&mut self) {
        let state = self.state.get_mut().unwrap_or_else(PoisonError::into_inner);
        state.let_go();
    }
}

impl State {
    fn keep(&mut self, shot: &Shot) {
        if !self.keeps {
            return;
        }
        let bytes = shot.bytes();
        if HELD.fetch_add(bytes, Ordering::Relaxed) + bytes > ROOM {
            HELD.fetch_sub(bytes, Ordering::Relaxed);
            self.let_go();
            return;
        }
        self.kept.push(shot.clone());
    }

    fn let_go(&mut self) {
        let bytes = self.kept.drain(..).map(|shot| shot.bytes()).sum();
        HELD.fetch_sub(bytes, Ordering::Relaxed);
        self.keeps = false;
        self.whole = None;
    }

    /// It was gone through; whether it is again
    fn plays_again(&mut self, plays: Option<u32>) -> bool {
        self.played = self.played.saturating_add(1);
        plays.is_none_or(|plays| self.played < plays)
    }
}

/// What a decoder says before it gives the frames
pub(crate) struct Said {
    /// How often it plays; none for always
    plays: Option<u32>,
    icc: Option<Vec<u8>>,
    orientation: Orientation,
}

impl Said {
    /// The pixels of a frame, turned and with the colours as the file has it
    pub(crate) fn picture(&self, pixels: image::RgbaImage) -> RasterImageData {
        let mut image = image::DynamicImage::ImageRgba8(pixels);
        image.apply_orientation(self.orientation);
        let size = (image.width(), image.height());
        drawn_by(self.icc.as_deref(), image.into_rgba8().into_raw(), size)
    }
}

/// The frames of `bytes`; none when there is but one picture in it
pub(crate) fn frames(
    bytes: &Bytes,
    format: ImageFormat,
) -> ImageResult<Option<(Frames<'static>, Said)>> {
    let reader = std::io::Cursor::new(bytes.clone());
    let said = |decoder: &mut dyn ImageDecoderInfo, plays: LoopCount| {
        let (icc, orientation) = decoder.info();
        Said {
            plays: match plays {
                LoopCount::Infinite => None,
                LoopCount::Finite(plays) => Some(plays.get()),
            },
            icc,
            orientation,
        }
    };
    Ok(match format {
        ImageFormat::Gif => {
            let mut decoder = GifDecoder::new(reader)?;
            decoder.set_limits(image::Limits::default())?;
            let plays = decoder.loop_count();
            let mut said = said(&mut decoder, plays);
            // the number is of the times it is played again; without one it is played once, which
            // the decoder does not tell from always
            said.plays = match loops(bytes) {
                true => said.plays.map(|again| again.saturating_add(1)),
                false => Some(1),
            };
            Some((decoder.into_frames(), said))
        }
        ImageFormat::Png => {
            let mut decoder = PngDecoder::with_limits(reader, image::Limits::default())?;
            if !decoder.is_apng()? {
                return Ok(None);
            }
            let mut said = said(&mut decoder, LoopCount::Infinite);
            let decoder = decoder.apng()?;
            if let LoopCount::Finite(plays) = decoder.loop_count() {
                said.plays = Some(plays.get());
            }
            Some((decoder.into_frames(), said))
        }
        ImageFormat::WebP => {
            let mut decoder = WebPDecoder::new(reader)?;
            if !decoder.has_animation() {
                return Ok(None);
            }
            decoder.set_limits(image::Limits::default())?;
            let plays = decoder.loop_count();
            let said = said(&mut decoder, plays);
            Some((decoder.into_frames(), said))
        }
        _ => None,
    })
}

/// The profile and the orientation, of any decoder
trait ImageDecoderInfo {
    fn info(&mut self) -> (Option<Vec<u8>>, Orientation);
}

impl<D: ImageDecoder> ImageDecoderInfo for D {
    fn info(&mut self) -> (Option<Vec<u8>>, Orientation) {
        let icc = self.icc_profile().ok().flatten();
        (icc, self.orientation().unwrap_or(Orientation::NoTransforms))
    }
}

/// Whether a GIF file says how often it is played
fn loops(bytes: &[u8]) -> bool {
    let names = [&b"\x21\xff\x0bNETSCAPE2.0"[..], b"\x21\xff\x0bANIMEXTS1.0"];
    bytes.windows(14).any(|window| names.contains(&window))
}

impl Moving {
    /// The frames of the image `bytes`, which was decoded as `first`; none when it has but one
    pub(crate) fn open(bytes: &Bytes, first: &RasterImageData) -> Option<Self> {
        let format = image::guess_format(bytes).ok()?;
        let (mut frames, said) = frames(bytes, format).ok()??;
        let mut moving = Self {
            bytes: bytes.clone(),
            format,
            said,
            state: Mutex::new(State {
                shown: Shot {
                    data: first.data.clone(),
                    display_p3: first.display_p3.clone(),
                    lasts: 0.0,
                },
                since: None,
                next: Next::Asked,
                played: 0,
                kept: Vec::new(),
                keeps: true,
                whole: None,
            }),
        };
        let shot = moving.shot(frames.next()?.ok()?, (first.width, first.height))?;
        frames.next()?.ok()?;
        let state = moving
            .state
            .get_mut()
            .unwrap_or_else(PoisonError::into_inner);
        state.keep(&shot);
        state.shown = shot;
        Some(moving)
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `frame` as it is shown; none when it is not of this size
    fn shot(&self, frame: image::Frame, size: (u32, u32)) -> Option<Shot> {
        let (ms, of) = frame.delay().numer_denom_ms();
        let ms = f64::from(ms) / f64::from(of.max(1));
        let drawn = self.said.picture(frame.into_buffer());
        ((drawn.width, drawn.height) == size).then_some(Shot {
            data: drawn.data,
            display_p3: drawn.display_p3,
            lasts: if ms > SHORTEST { ms } else { USUAL } / 1000.0,
        })
    }

    /// Its frame now
    pub(crate) fn shown(&self) -> (Blob<u8>, Option<Blob<u8>>) {
        let state = self.state();
        (state.shown.data.clone(), state.shown.display_p3.clone())
    }

    /// Brings it to `now`: whether it shows another frame, and when it changes next
    fn advance(self: &Arc<Self>, now: f64) -> (bool, Option<f64>) {
        let mut state = self.state();
        let Some(since) = state.since else {
            state.since = Some(now);
            self.ask(&mut state);
            return (false, Some(now + state.shown.lasts));
        };
        let due = since + state.shown.lasts;
        if matches!(state.next, Next::None) {
            return (false, None);
        }
        if now < due {
            return (false, Some(due));
        }
        match std::mem::replace(&mut state.next, Next::Asked) {
            // it comes as soon as it can
            Next::Asked => (false, Some(now)),
            Next::None => (false, None),
            Next::Ready(shot) => {
                let since = if now - due > LATE { now } else { due };
                let next = since + shot.lasts;
                state.shown = shot;
                state.since = Some(since);
                self.ask(&mut state);
                (true, Some(next))
            }
        }
    }

    /// Asks for the frame after the one that is shown
    fn ask(self: &Arc<Self>, state: &mut State) {
        let Some(at) = state.whole else {
            state.next = Next::Asked;
            if THREAD.send(Arc::downgrade(self)).is_err() {
                state.next = Next::None;
            }
            return;
        };
        let at = match state.kept.len() {
            all if at < all => at,
            _ if state.plays_again(self.said.plays) => 0,
            _ => {
                state.next = Next::None;
                return;
            }
        };
        state.next = Next::Ready(state.kept[at].clone());
        state.whole = Some(at + 1);
    }

    /// Decodes the frame after the last one `source` gave
    fn decode(&self, source: &mut Source) {
        let next = self.after(source);
        let mut state = self.state();
        if let Next::Ready(shot) = &next
            && state.whole.is_none()
        {
            state.keep(&shot.clone());
        }
        state.next = next;
    }

    fn after(&self, source: &mut Source) -> Next {
        loop {
            if let Some(shot) = source.next(self) {
                return Next::Ready(shot);
            }
            let mut state = self.state();
            if source.given < 2 || !state.plays_again(self.said.plays) {
                return Next::None;
            }
            if state.keeps {
                state.whole = Some(1);
                return Next::Ready(state.kept[0].clone());
            }
            drop(state);
            let Some(again) = Source::open(self) else {
                return Next::None;
            };
            *source = again;
        }
    }
}

/// The decoder of an image, which stays on the thread
struct Source {
    frames: Frames<'static>,
    given: usize,
    size: usize,
}

impl Source {
    fn open(of: &Moving) -> Option<Self> {
        let (frames, _) = frames(&of.bytes, of.format).ok()??;
        let size = of.state().shown.data.len();
        Some(Self {
            frames,
            given: 0,
            size,
        })
    }

    /// The next frame. Where a file is broken, it ends
    fn next(&mut self, of: &Moving) -> Option<Shot> {
        let frame = self.frames.next()?.ok()?;
        let (width, height) = frame.buffer().dimensions();
        let turned = of.said.orientation.to_exif() > 4;
        let size = if turned {
            (height, width)
        } else {
            (width, height)
        };
        self.given += 1;
        of.shot(frame, size)
            .filter(|shot| shot.data.len() == self.size)
    }
}

static THREAD: LazyLock<Sender<Weak<Moving>>> = LazyLock::new(|| {
    let (sender, asked) = channel();
    let thread = std::thread::Builder::new().name("acrender-frames".into());
    if let Err(error) = thread.spawn(move || decode_all(&asked)) {
        log::error!("acdom: images do not move: {error}");
    }
    sender
});

fn decode_all(asked: &Receiver<Weak<Moving>>) {
    let mut sources: Vec<(Weak<Moving>, Source)> = Vec::new();
    loop {
        let of = match sources.is_empty() {
            true => asked.recv().map_err(|_| RecvTimeoutError::Disconnected),
            false => asked.recv_timeout(SWEEP),
        };
        sources.retain(|(of, _)| of.strong_count() > 0);
        let of = match of {
            Ok(of) => of,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        let Some(moving) = of.upgrade() else { continue };
        let known = sources.iter().position(|(known, _)| known.ptr_eq(&of));
        let at = known.or_else(|| {
            let mut source = Source::open(&moving)?;
            // the first one is there
            source.next(&moving)?;
            sources.push((of, source));
            Some(sources.len() - 1)
        });
        match at {
            Some(at) => moving.decode(&mut sources[at].1),
            None => moving.state().next = Next::None,
        }
        if matches!(moving.state(), state if state.whole.is_some() || matches!(state.next, Next::None))
            && let Some(at) = at
        {
            sources.swap_remove(at);
        }
    }
}

impl RasterImageData {
    /// The pixels to show now: the frame of an image that moves
    pub fn pixels(&self) -> Blob<u8> {
        self.shown().0
    }

    /// The same, and in Display P3 as [`Self::display_p3`]
    pub(crate) fn shown(&self) -> (Blob<u8>, Option<Blob<u8>>) {
        match &self.moving {
            Some(moving) => moving.shown(),
            None => (self.data.clone(), self.display_p3.clone()),
        }
    }
}

/// An image that moves
enum Mover {
    Raster(Arc<Moving>),
    #[cfg(feature = "svg")]
    Svg(Arc<crate::svg::SvgDocument>),
}

impl Mover {
    fn of(image: &ImageData) -> Option<Self> {
        match image {
            ImageData::Raster(raster) => raster.moving.clone().map(Self::Raster),
            #[cfg(feature = "svg")]
            ImageData::Svg(svg) => {
                let document = svg.as_document().filter(|document| document.moves())?;
                Some(Self::Svg(document.clone()))
            }
            ImageData::None => None,
        }
    }

    /// What tells it from others
    fn key(&self) -> usize {
        match self {
            Self::Raster(moving) => Arc::as_ptr(moving).addr(),
            #[cfg(feature = "svg")]
            Self::Svg(document) => Arc::as_ptr(document).addr(),
        }
    }

    fn advance(&self, now: f64) -> (bool, Option<f64>) {
        match self {
            Self::Raster(moving) => moving.advance(now),
            #[cfg(feature = "svg")]
            Self::Svg(document) => document.advance(now),
        }
    }
}

/// The images that move that `element` shows
fn movers(element: &ElementData) -> impl Iterator<Item = Mover> + '_ {
    let layers = [
        &element.background_images,
        &element.mask_images,
        &element.border_images,
        &element.first_line_images,
    ];
    let layers = layers
        .into_iter()
        .flatten()
        .flatten()
        .map(|layer| &layer.image);
    element
        .shown_image()
        .map(|(image, _)| image)
        .into_iter()
        .chain(layers)
        .filter_map(Mover::of)
}

/// Whether this is a \<progress\> without a value that is drawn natively
fn is_moving_bar(node: &Node) -> bool {
    let gauge = node.element_data().and_then(|element| element.gauge());
    gauge == Some(Gauge::Progress(None)) && node.has_native_appearance()
}

impl BaseDocument {
    /// `node` shows other images than before
    pub(crate) fn note_moving_images(&mut self, node: NodeId) {
        let element = self.nodes.get(node).and_then(|node| node.element_data());
        if element.is_some_and(|element| movers(element).next().is_some()) {
            self.moving_images.insert(node);
        }
    }

    /// `node` may be a progress bar without a value now, which moves as images do
    pub(crate) fn note_moving_bar(&mut self, node: NodeId) {
        if self.nodes.get(node).is_some_and(is_moving_bar) {
            self.moving_images.insert(node);
        }
    }

    /// How far from its start what moves in a progress bar without a value is now, from 0 to 1
    pub fn moving_bar_position(&self) -> f64 {
        let at = (self.animation_clock / THERE_AND_BACK).rem_euclid(1.0) * 2.0;
        at.min(2.0 - at)
    }

    /// Whether there are images that move, on the screen or not
    pub fn has_moving_images(&self) -> bool {
        !self.moving_images.is_empty()
    }

    /// Brings the images on the screen that move to `now`, in seconds of the clock of the document
    pub(crate) fn move_images(&mut self, now: f64) {
        self.images_move_at = None;
        if self.moving_images.is_empty() {
            return;
        }
        let mut nodes = std::mem::take(&mut self.moving_images);
        let mut known: HashMap<usize, (bool, Option<f64>)> = HashMap::default();
        nodes.retain(|&node| {
            let Some(element) = self.nodes.get(node).and_then(|node| node.element_data()) else {
                return false;
            };
            let movers: Vec<Mover> = movers(element).collect();
            let bar = is_moving_bar(&self.nodes[node]);
            if movers.is_empty() && !bar {
                return false;
            }
            if !self.is_on_screen(node) {
                return true;
            }
            let mut changed = bar;
            let moved = movers
                .into_iter()
                .map(|mover| *(known.entry(mover.key())).or_insert_with(|| mover.advance(now)));
            for (moved, next) in moved.chain(bar.then_some((true, Some(now + BAR_FRAME)))) {
                changed |= moved;
                let earliest = self.images_move_at.into_iter().chain(next);
                self.images_move_at = earliest.reduce(f64::min);
            }
            if changed {
                self.repaint_image(node);
            }
            true
        });
        self.moving_images = nodes;
    }

    fn repaint_image(&mut self, node: NodeId) {
        #[cfg(feature = "svg")]
        let node = self.outermost_svg(node).unwrap_or(node);
        if let Some(element) = self.nodes[node].element_data_mut() {
            element.repaint();
        }
    }

    /// Whether something of the box of `node` is in the viewport
    fn is_on_screen(&self, node: NodeId) -> bool {
        #[cfg(feature = "svg")]
        let node = self.outermost_svg(node).unwrap_or(node);
        if !self.nodes[node].flags.is_in_document() || self.nodes[node].style().is_none() {
            return false;
        }
        // the canvas has the background of the root and of the body, and nobody says here where a box with a transform is
        let root = self.root_element().id;
        if node == root || self.nodes[node].parent == Some(root) {
            return true;
        }
        let mut current = Some(node);
        while let Some(node) = current.and_then(|id| self.nodes.get(id)) {
            if node.transform().is_some() {
                return true;
            }
            current = node.parent;
        }
        let Some(rect) = self.get_client_bounding_rect(node) else {
            return false;
        };
        let (width, height) = self.viewport.window_size;
        let scale = self.viewport.scale_f64();
        let (width, height) = (f64::from(width) / scale, f64::from(height) / scale);
        rect.width > 0.0
            && rect.height > 0.0
            && rect.x < width
            && rect.y < height
            && rect.x + rect.width > 0.0
            && rect.y + rect.height > 0.0
    }
}

#[cfg(test)]
pub(crate) mod tests;
