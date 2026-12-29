//! An SVG used as an image (`<img>`, `<image>`, a CSS image): a document of its own, laid out and
//! painted for the size it is shown at. It runs no script, and gets nothing but what is in its own
//! source: `data:` URLs

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use acde_scene::Scene;
use kurbo::{Affine, Rect, Size};
use markup5ever::ns;
use svgtypes::LengthUnit;

use super::units::{Along, Length};
use super::{AspectRatio, view_box, xml};
use crate::device::DeviceChanges;
use crate::iframe::MAX_SUBDOCUMENT_DEPTH;
use crate::layout::damage::ALL_DAMAGE;
use crate::node::{ElementState, SvgIntrinsicDimensions};
use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
use crate::traits::shell::{ColorScheme, Viewport};
use crate::util::{SVG_DATA_IMAGE_LIMIT, SvgImages, SvgzBudget};
use crate::{BaseDocument, DocumentConfig, UserAgentStyles, UserAgentStylesheet};

/// What its relative links are resolved against: nothing is there, but a link resolves
const BASE: &str = "svg-image://document/";

/// How many sizes of one image are kept painted
const KEPT: usize = 4;

/// How deep the elements of an image may nest: what is further down is left out. An image in an image
/// is painted in the middle of painting that, so each may only be some of it deep
const DEEPEST: usize = 256;

/// An `<svg>` as an image fills what it is shown in, whatever its style says of its size (Blink's
/// `SVGImageForContainer`), and its styles do not change
const STYLES: &str = "@namespace svg url(http://www.w3.org/2000/svg);
    svg|svg:root {
        display: block !important; box-sizing: content-box !important; overflow: hidden !important;
        width: 100% !important; min-width: 0 !important; max-width: none !important;
        height: 100% !important; min-height: 0 !important; max-height: none !important;
        aspect-ratio: auto !important; zoom: 1 !important;
    }
    *, *::before, *::after { transition: none !important; }";

/// What an image is painted for
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Look {
    /// the size it is shown at, in CSS px
    pub size: (f32, f32),
    /// what shows it has a dark color scheme
    pub dark: bool,
    /// what shows it has fitted it into its place: what is in it fills that size, whatever its root
    /// says of its ratio
    pub fitted: bool,
}

impl Look {
    /// What an image is laid out for before it is known how it is shown
    const UNKNOWN: Self = Self {
        size: (300.0, 150.0),
        dark: false,
        fitted: false,
    };

    fn has_area(self) -> bool {
        let is_side = |side: f32| side > 0.0 && side.is_finite();
        is_side(self.size.0) && is_side(self.size.1)
    }

    fn close(a: f32, b: f32) -> bool {
        (a - b).abs() <= 1e-4 * a.abs().max(b.abs())
    }

    /// Whether what is painted for `self` is right for `other` too, `scales` when it is the same
    /// picture larger or smaller
    fn serves(self, other: Self, scales: bool) -> bool {
        let ((w, h), (ow, oh)) = (self.size, other.size);
        let same = match scales {
            true => Self::close(w * oh, h * ow),
            false => Self::close(w, ow) && Self::close(h, oh),
        };
        same && self.dark == other.dark && self.fitted == other.fitted
    }
}

/// An image as painted, from the origin
#[derive(Debug)]
pub struct Painted {
    pub scene: Scene,
    /// the size it was painted for, in its px
    pub size: Size,
    /// it paints past that, where nothing is to show
    pub spills: bool,
    /// what painting it again takes, by the measure of who painted it
    pub work: u64,
}

/// How the document of an image is shown, instead of as its root says
#[derive(Debug)]
pub(crate) struct View {
    /// the size of its viewport
    pub size: (f32, f32),
    /// what the fragment of its URL asks for (SVG 2 §16.2)
    shows: Option<Part>,
    aspect: Option<AspectRatio>,
    transform: Affine,
    /// [`Look::fitted`]
    fitted: bool,
}

/// The part of an image to show
#[derive(Clone, Copy, Debug)]
enum Part {
    /// a view box; without a side, nothing is shown
    ViewBox(Rect),
    /// of what is there (`#xywh=`, Media Fragments 1.0 §4.2.2)
    Within(Rect),
    /// the same in fractions of it
    Fraction(Rect),
}

impl Part {
    /// `x,y,w,h`, `pixel:x,y,w,h` or `percent:x,y,w,h`
    fn spatial(text: &str) -> Option<Self> {
        let (text, of_percent) = match text.strip_prefix("percent:") {
            Some(text) => (text, true),
            None => (text.strip_prefix("pixel:").unwrap_or(text), false),
        };
        let mut numbers = text.split(',').map(|n| {
            // whole numbers, without a sign
            let plain = n.bytes().all(|c| c.is_ascii_digit());
            plain.then(|| n.parse::<f64>().ok()).flatten()
        });
        let mut next = || numbers.next().flatten();
        let (x, y, w, h) = (next()?, next()?, next()?, next()?);
        if numbers.next().is_some() || w <= 0.0 || h <= 0.0 {
            return None;
        }
        let rect = Rect::new(x, y, x + w, y + h);
        Some(match of_percent {
            true => Self::Fraction(rect.scale_from_origin(0.01)),
            false => Self::Within(rect),
        })
    }

    /// It as a view box, `whole` being all there is
    fn of(self, whole: Rect) -> Rect {
        let rect = match self {
            Self::ViewBox(rect) => return rect,
            Self::Within(rect) => rect,
            Self::Fraction(part) => {
                Affine::scale_non_uniform(whole.width(), whole.height()).transform_rect_bbox(part)
                    + whole.origin().to_vec2()
            }
        };
        match rect.intersect(whole) {
            // nothing of it is there: all is shown (Media Fragments 1.0 §4.3.1)
            clamped if clamped.is_zero_area() => whole,
            clamped => clamped,
        }
    }
}

impl View {
    /// The view box and what fits it in `viewport`, for a root that says `own`. A root without a
    /// view box has the one its `width` and `height` make, stretched over the viewport
    pub(super) fn frame(
        &self,
        own: (Option<Rect>, AspectRatio),
        viewport: Rect,
        side: impl Fn(&str, Along) -> Option<f64>,
    ) -> (Rect, Affine) {
        let whole = own.0.unwrap_or_else(|| {
            let size = Size::new(
                side("width", Along::X).unwrap_or(viewport.width()),
                side("height", Along::Y).unwrap_or(viewport.height()),
            );
            size.to_rect()
        });
        let view_box = self.shows.map_or(whole, |part| part.of(whole));
        let has_view_box = self.shows.is_some() || own.0.is_some();
        let aspect = match has_view_box && !self.fitted {
            true => self.aspect.unwrap_or(own.1),
            false => AspectRatio::STRETCH,
        };
        (view_box, aspect.fit(view_box, viewport) * self.transform)
    }
}

/// The part a `viewBox` shows
fn part_of(text: Option<&str>) -> Option<Part> {
    match view_box(text) {
        Ok(view_box) => view_box.map(Part::ViewBox),
        Err(()) => Some(Part::ViewBox(Rect::ZERO)),
    }
}

/// What a fragment that names no element says: `svgView(...)` and media fragments
fn view_of(fragment: &str) -> View {
    let (first, rest) = fragment.split_once('&').unwrap_or((fragment, ""));
    if let Some(spec) = first.strip_prefix("svgView(") {
        // only a time may follow it
        let alone = rest.is_empty() || rest.starts_with("t=") && !rest.contains('&');
        let spec = spec.strip_suffix(')').filter(|_| alone);
        return spec.and_then(view_of_spec).unwrap_or_default();
    }
    let spatial = |piece: &str| Part::spatial(piece.strip_prefix("xywh=")?);
    View {
        shows: fragment.split('&').filter_map(spatial).next_back(),
        ..View::default()
    }
}

/// What the `name(argument)`s in `svgView(...)` say
fn view_of_spec(spec: &str) -> Option<View> {
    let mut view = View::default();
    let mut rest = spec.trim();
    while !rest.is_empty() {
        let (name, after) = rest.split_once('(')?;
        let mut depth = 1;
        let end = after.find(|c| {
            depth += i32::from(c == '(') - i32::from(c == ')');
            depth == 0
        })?;
        let argument = &after[..end];
        match name.trim() {
            "viewBox" => view.shows = part_of(Some(argument)),
            "preserveAspectRatio" => view.aspect = Some(AspectRatio::parse(Some(argument))),
            "transform" => {
                let t: svgtypes::Transform = argument.parse().ok()?;
                view.transform = Affine::new([t.a, t.b, t.c, t.d, t.e, t.f]);
            }
            _ => {}
        }
        rest = after[end + 1..].trim_start_matches([';', ' ']);
    }
    Some(view)
}

impl Default for View {
    fn default() -> Self {
        Self {
            size: Look::UNKNOWN.size,
            shows: None,
            aspect: None,
            transform: Affine::IDENTITY,
            fitted: false,
        }
    }
}

/// Serves `data:` URLs, before `fetch` returns
struct Embedded;

impl NetProvider for Embedded {
    fn fetch(&self, _doc_id: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        let body = data_url::DataUrl::process(&url)
            .ok()
            .and_then(|data| data.decode_to_vec().ok())
            .filter(|(body, _)| body.len() <= SVG_DATA_IMAGE_LIMIT);
        match body {
            Some((body, _)) => handler.bytes(url, Bytes::from(body)),
            None => handler.failed(url),
        }
    }
}

/// What a document is made from
struct Source {
    text: Arc<str>,
    fragment: Option<Box<str>>,
    /// how deep the document that shows it is in others
    depth: usize,
    lang: Option<String>,
    /// what is left to inflate for what it embeds
    svgz: SvgzBudget,
}

struct Open {
    source: Source,
    /// none until it is painted, and when it was let go after that: see [`SvgDocument::painted`]
    doc: Option<BaseDocument>,
    /// how often it was made
    made: usize,
    /// it is the same picture at every size of the same ratio
    scales: bool,
    painted: Vec<(Look, Arc<Painted>)>,
    /// for an image that moves, when it was first on a screen, in seconds of the clock of the document that shows it
    since: Option<f64>,
    /// how long it is shown, in seconds
    time: f64,
    /// when it changes next, of the same
    next: Option<f64>,
}

impl Open {
    /// Its document laid out for `look`, the copies in it taking `room` at most
    fn laid_out(&mut self, look: Look, room: usize) -> Option<&BaseDocument> {
        let doc = match &mut self.doc {
            Some(doc) => doc,
            doc => {
                self.made += 1;
                doc.insert(self.source.document().ok()?)
            }
        };
        doc.svg_ledger.get_mut().limit(room);
        doc.resolve_as_image(look, self.time);
        self.scales &= root_scales(doc);
        Some(doc)
    }
}

/// The document of an SVG image
pub struct SvgDocument {
    dimensions: SvgIntrinsicDimensions,
    bytes: usize,
    /// it may have animations, or images that move
    moves: bool,
    open: Mutex<Open>,
}

impl fmt::Debug for SvgDocument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SvgDocument")
            .field("dimensions", &self.dimensions)
            .finish_non_exhaustive()
    }
}

/// Whether `text` may have a length in viewport units
fn has_viewport_units(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(3).enumerate().any(|(at, window)| {
        let [before, v, unit] = window else {
            return false;
        };
        let small = matches!(before, b's' | b'l' | b'd' | b'S' | b'L' | b'D')
            && at > 0
            && (bytes[at - 1].is_ascii_digit() || bytes[at - 1] == b'.');
        (before.is_ascii_digit() || *before == b'.' || small)
            && v.eq_ignore_ascii_case(&b'v')
            && matches!(unit.to_ascii_lowercase(), b'w' | b'h' | b'i' | b'b' | b'm')
    })
}

/// Whether something in `text` may move by itself
fn may_move(text: &str) -> bool {
    let words = ["animate", "<set", ":set", "@keyframes"];
    let files = [
        "data:image/gif",
        "data:image/webp",
        "data:image/apng",
        "data:image/png",
        "data:image/svg",
    ];
    (words.iter().chain(&files)).any(|word| text.contains(word))
}

impl Source {
    fn xml(&self) -> Result<roxmltree::Document<'_>, String> {
        xml::parse(&self.text)
    }

    /// The document as the fragment says it is shown
    fn document(&self) -> Result<BaseDocument, String> {
        let xml = self.xml()?;
        let root = xml.root_element();
        static SHEETS: std::sync::LazyLock<UserAgentStyles> = std::sync::LazyLock::new(|| {
            UserAgentStyles::new(vec![
                UserAgentStylesheet::default_sheet(),
                UserAgentStylesheet::parse(STYLES),
            ])
        });
        let mut doc = BaseDocument::new(DocumentConfig {
            ua_styles: Some(SHEETS.clone()),
            base_url: Some(BASE.into()),
            net_provider: Some(Arc::new(Embedded)),
            subdocument_depth: self.depth + 1,
            default_lang: self.lang.clone(),
            skip_iframe_content: true,
            ..Default::default()
        });
        doc.svgz = Some(self.svgz.clone());
        doc.svg_image = Some(Box::new(self.view(root)));
        let document = doc.root_node().id;
        xml::append(
            &mut doc.mutate(),
            document,
            root,
            DEEPEST / (self.depth + 1),
        );
        let named = self.fragment.as_deref().and_then(|fragment| {
            doc.get_element_by_id(fragment)
                .or_else(|| doc.get_element_by_id(&decoded(fragment)))
        });
        if let Some(target) = named {
            doc.change_state(target, |node| {
                if let Some(element) = node.element_data_mut() {
                    element.element_state.insert(ElementState::URLTARGET);
                }
            });
        }
        Ok(doc)
    }

    /// What the fragment says is shown of the document whose root element is `root`
    fn view(&self, root: roxmltree::Node<'_, '_>) -> View {
        let Some(fragment) = self.fragment.as_deref() else {
            return View::default();
        };
        let decoded = decoded(fragment);
        let named = |id: &str| {
            root.descendants()
                .find(|node| node.attribute("id") == Some(id))
        };
        match named(fragment).or_else(|| named(&decoded)) {
            Some(view) if view.has_tag_name((&*ns!(svg), "view")) => View {
                shows: part_of(view.attribute("viewBox")),
                aspect: (view.attribute("preserveAspectRatio"))
                    .map(|text| AspectRatio::parse(Some(text))),
                ..View::default()
            },
            Some(_) => View::default(),
            None => view_of(&decoded),
        }
    }
}

/// `fragment` without its percent signs
fn decoded(fragment: &str) -> std::borrow::Cow<'_, str> {
    percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .unwrap_or(fragment.into())
}

impl SvgDocument {
    /// The document whose source is `text`, shown as `fragment` (of its URL, without the `#`) says;
    /// none when it is not an SVG document
    pub(crate) fn open(
        text: Arc<str>,
        fragment: Option<&str>,
        images: &SvgImages,
        svgz: &SvgzBudget,
    ) -> Result<Self, String> {
        let source = Source {
            text: text.clone(),
            fragment: fragment.filter(|f| !f.is_empty()).map(Into::into),
            depth: images.depth,
            lang: images.lang.clone(),
            svgz: svgz.clone(),
        };
        if source.depth >= MAX_SUBDOCUMENT_DEPTH {
            return Err("SVG images nest too deep".into());
        }
        let xml = source.xml()?;
        let root = xml.root_element();
        if !(root.has_tag_name((&*ns!(svg), "svg"))) {
            return Err("the root element is not an SVG <svg>".into());
        }
        let shows = source.view(root).shows;
        let (sides, doc) = sides(&source, root)?;
        let dimensions = dimensions(root, sides, shows);
        let fixed = ["@media", "non-scaling", "foreignObject"];
        let scales =
            !fixed.iter().any(|word| text.contains(word)) && !has_viewport_units(&text) && {
                let absolute = |side: Option<svgtypes::Length>| {
                    side.is_some_and(|l| l.unit != LengthUnit::Percent)
                };
                matches!(shows, Some(Part::ViewBox(_)))
                    || matches!(view_box(root.attribute("viewBox")), Ok(Some(_)))
                    || (absolute(dimensions.width) && absolute(dimensions.height))
            };
        let bytes = text.len() + root.descendants().count() * 512;
        let moves = may_move(&text);
        drop(xml);
        Ok(Self {
            dimensions,
            bytes,
            moves,
            open: Mutex::new(Open {
                source,
                made: usize::from(doc.is_some()),
                doc,
                scales,
                painted: Vec::new(),
                since: None,
                time: 0.0,
                next: Some(0.0),
            }),
        })
    }

    /// What its root says of its size
    pub(crate) fn dimensions(&self) -> SvgIntrinsicDimensions {
        self.dimensions
    }

    /// Roughly what it takes
    pub(crate) fn bytes(&self) -> usize {
        self.bytes
    }

    /// It painted for `look`, by `paint` (the scene, whether it paints past the size, and [`Painted::work`]) from its
    /// document laid out for that; none for no size. When it is laid out for that, the copies in it may
    /// take `room` ([`BaseDocument::svg_work`])
    pub fn painted(
        &self,
        look: Look,
        room: usize,
        paint: impl FnOnce(&BaseDocument) -> (Scene, bool, u64),
    ) -> Option<Arc<Painted>> {
        if !look.has_area() {
            return None;
        }
        let (w, h) = look.size;
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let scales = open.scales;
        let painted = &mut open.painted;
        if let Some(at) = (painted.iter()).position(|(known, _)| known.serves(look, scales)) {
            let known = painted.remove(at);
            let picture = known.1.clone();
            painted.push(known);
            return Some(picture);
        }
        let (scene, spills, work) = paint(open.laid_out(look, room)?);
        let picture = Arc::new(Painted {
            scene,
            size: Size::new(w.into(), h.into()),
            spills,
            work,
        });
        if open.painted.len() == KEPT {
            open.painted.remove(0);
        }
        open.painted.push((look, picture.clone()));
        // most are icons that look the same from then on: the picture is all they need. One that is
        // shown otherwise after all may be again, and what it embeds is only read once
        if !self.moves && open.scales && open.made < 2 && !open.source.text.contains("data:") {
            open.doc = None;
        }
        Some(picture)
    }

    /// What `read` finds in its document laid out for `look`; none for no size
    #[cfg(feature = "floats")]
    pub(crate) fn read<T>(&self, look: Look, read: impl FnOnce(&BaseDocument) -> T) -> Option<T> {
        if !look.has_area() {
            return None;
        }
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        open.laid_out(look, usize::MAX).map(read)
    }

    /// Whether it may move by itself
    pub(crate) fn moves(&self) -> bool {
        self.moves
    }

    /// Brings it to `now`, in seconds of the clock of the document that shows it: whether it looks other than before,
    /// and when it changes next
    pub(crate) fn advance(&self, now: f64) -> (bool, Option<f64>) {
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let open = &mut *open;
        let since = *open.since.get_or_insert(now);
        let time = (now - since).max(open.time);
        let Some(due) = open.next else {
            return (false, None);
        };
        if time < due {
            return (false, Some(since + due));
        }
        if open.doc.is_none() {
            open.made += 1;
            open.doc = open.source.document().ok();
        }
        let Some(doc) = &mut open.doc else {
            open.next = None;
            return (false, None);
        };
        let look = open.painted.last().map_or(Look::UNKNOWN, |(look, _)| *look);
        doc.resolve_as_image(look, time);
        open.time = time;
        open.next = match doc.is_animating() {
            true => Some(time),
            false => doc.wakes_at(),
        };
        open.painted.clear();
        (true, open.next.map(|next| since + next))
    }
}

impl BaseDocument {
    fn resolve_as_image(&mut self, look: Look, time: f64) {
        let (w, h) = look.size;
        let color_scheme = match look.dark {
            true => ColorScheme::Dark,
            false => ColorScheme::Light,
        };
        let mut refitted = false;
        if let Some(view) = &mut self.svg_image {
            view.size = look.size;
            refitted = std::mem::replace(&mut view.fitted, look.fitted) != look.fitted;
        }
        self.set_viewport(Viewport::new(
            w.ceil() as u32,
            h.ceil() as u32,
            1.0,
            color_scheme,
        ));
        self.queue_device_changes(DeviceChanges::VIEWPORT_SIZE);
        if refitted {
            // what is in it is placed otherwise, even at the same size
            let root = self.root_element().id;
            self.nodes[root].insert_damage(ALL_DAMAGE);
        }
        self.resolve(time);
        // pictures its styles ask for are asked for while it is laid out
        for _ in 0..4 {
            if !self.handle_messages() {
                break;
            }
            self.resolve(time);
        }
    }
}

type Sides = [Option<svgtypes::Length>; 2];

/// The `width` and `height` of `root`, and the document of `source` when they depend on a font
fn sides(
    source: &Source,
    root: roxmltree::Node<'_, '_>,
) -> Result<(Sides, Option<BaseDocument>), String> {
    let sides = ["width", "height"].map(|name| Length::parse(root.attribute(name)?));
    let known = |side: Length| match (side.absolute(), side.as_percent()) {
        (Some(px), _) => Some(svgtypes::Length::new(px, LengthUnit::Px)),
        (_, percent) => Some(svgtypes::Length::new(percent?, LengthUnit::Percent)),
    };
    let not_negative = |side: Option<svgtypes::Length>| side.filter(|side| side.number >= 0.0);
    if sides
        .into_iter()
        .flatten()
        .all(|side| known(side).is_some())
    {
        return Ok((sides.map(|side| not_negative(side.and_then(known))), None));
    }
    let mut doc = source.document()?;
    doc.resolve_as_image(Look::UNKNOWN, 0.0);
    let builder = super::build::Builder::new(&doc);
    let metrics = builder.metrics(Rect::ZERO);
    let style = builder.own_style(doc.root_element().id);
    let sides = sides.map(|side| {
        let side = side?;
        not_negative(known(side).or_else(|| {
            let px = side.resolve(0.0, &metrics, style.as_deref()?);
            Some(svgtypes::Length::new(px, LengthUnit::Px))
        }))
    });
    drop(style);
    drop(builder);
    Ok((sides, Some(doc)))
}

fn dimensions(
    root: roxmltree::Node<'_, '_>,
    [width, height]: Sides,
    shows: Option<Part>,
) -> SvgIntrinsicDimensions {
    let own = view_box(root.attribute("viewBox"));
    let whole = own.ok().flatten().or_else(|| match (width, height) {
        (Some(w), Some(h)) if (w.unit, h.unit) == (LengthUnit::Px, LengthUnit::Px) => {
            Some(Rect::new(0.0, 0.0, w.number, h.number))
        }
        _ => None,
    });
    let shown = match (shows, whole) {
        (Some(Part::ViewBox(part)), _) => Some(part),
        (Some(part), Some(whole)) => Some(part.of(whole)),
        (Some(Part::Within(part)), None) => Some(part),
        (Some(Part::Fraction(_)), None) => None,
        (None, _) => own.ok().flatten(),
    };
    let empty = match shows {
        Some(Part::ViewBox(part)) => part.is_zero_area(),
        _ => own.is_err(),
    };
    SvgIntrinsicDimensions {
        width,
        height,
        view_box: shown.filter(|r| r.width() > 0.0 && r.height() > 0.0),
        preserve_aspect_ratio: Default::default(),
        degenerate_view_box: empty,
    }
}

/// Whether the box of the root element has nothing of its own, which would not grow with the image
fn root_scales(doc: &BaseDocument) -> bool {
    let root = doc.root_element();
    let Some(style) = root.style() else {
        return true;
    };
    let layout = root.unrounded_layout();
    let edges = [layout.border, layout.padding, layout.margin];
    let none = |r: taffy::Rect<f32>| [r.left, r.right, r.top, r.bottom] == [0.0; 4];
    let groups = &style.groups;
    edges.into_iter().all(none)
        && (layout.location.x, layout.location.y) == (0.0, 0.0)
        && root.transform().is_none()
        && groups.filter().0.is_empty()
        && (groups.background_image().0.iter())
            .chain(&groups.mask_image().0)
            .chain([groups.border_image_source()])
            .all(|image| matches!(image, acss::values::image::ImageOf::None))
}

#[cfg(test)]
mod tests;
