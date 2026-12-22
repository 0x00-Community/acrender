//! An SVG used as an image (`<img>`, `<image>`, a CSS image): a document of its own, laid out and
//! painted for the size it is shown at. It runs no script, and gets nothing but what is in its own
//! source: `data:` URLs

use std::fmt;
use std::sync::{Arc, Mutex, PoisonError};

use acde_scene::Scene;
use kurbo::{Affine, Rect, Size};
use markup5ever::{LocalName, ns};
use svgtypes::LengthUnit;
use usvg::roxmltree;

use super::units::{Along, Length};
use super::{AspectRatio, view_box, xml};
use crate::device::DeviceChanges;
use crate::iframe::MAX_SUBDOCUMENT_DEPTH;
use crate::layout::damage::ALL_DAMAGE;
use crate::node::{ElementState, SvgIntrinsicDimensions};
use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
use crate::traits::shell::{ColorScheme, Viewport};
use crate::util::{SVG_DATA_IMAGE_LIMIT, SvgImages, SvgzBudget};
use crate::{BaseDocument, DocumentConfig, NodeId, UserAgentStyles, UserAgentStylesheet};

/// What its relative links are resolved against: nothing is there, but a link resolves
const BASE: &str = "svg-image://document/";

/// How many sizes of one image are kept painted
const KEPT: usize = 4;

/// How deep the elements of an image may nest: what is further down is left out. An image in an image
/// is painted in the middle of painting that, so each may only be some of it deep
const DEEPEST: usize = 256;

/// An `<svg>` as an image fills what it is shown in, whatever its style says of its size (Blink's
/// `SVGImageForContainer`), and nothing in it moves
const STYLES: &str = "@namespace svg url(http://www.w3.org/2000/svg);
    svg|svg:root {
        display: block !important; box-sizing: content-box !important; overflow: hidden !important;
        width: 100vw !important; min-width: 0 !important; max-width: none !important;
        height: 100vh !important; min-height: 0 !important; max-height: none !important;
        aspect-ratio: auto !important; zoom: 1 !important;
    }
    *, *::before, *::after { animation: none !important; transition: none !important; }";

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
            size: (300.0, 150.0),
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

struct Open {
    doc: BaseDocument,
    /// it is the same picture at every size of the same ratio
    scales: bool,
    painted: Vec<(Look, Arc<Painted>)>,
}

/// The document of an SVG image
pub struct SvgDocument {
    dimensions: SvgIntrinsicDimensions,
    bytes: usize,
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

impl SvgDocument {
    /// The document whose source is `text`, shown as `fragment` (of its URL, without the `#`) says;
    /// none when it is not an SVG document
    pub(crate) fn open(
        text: &str,
        fragment: Option<&str>,
        images: &SvgImages,
        svgz: &SvgzBudget,
    ) -> Result<Self, String> {
        if images.depth >= MAX_SUBDOCUMENT_DEPTH {
            return Err("SVG images nest too deep".into());
        }
        let options = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        let source = roxmltree::Document::parse_with_options(text, options)
            .map_err(|error| error.to_string())?;
        let root = source.root_element();
        if !(root.has_tag_name((&*ns!(svg), "svg"))) {
            return Err("the root element is not an SVG <svg>".into());
        }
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
            subdocument_depth: images.depth + 1,
            default_lang: images.lang.clone(),
            svg_native: true,
            skip_iframe_content: true,
            ..Default::default()
        });
        doc.svgz = Some(svgz.clone());
        doc.svg_image = Some(Box::default());
        let document = doc.root_node().id;
        let nodes = xml::append(
            &mut doc.mutate(),
            document,
            root,
            DEEPEST / (images.depth + 1),
        );
        let root = doc.root_element().id;
        if let Some(fragment) = fragment.filter(|f| !f.is_empty()) {
            show_fragment(&mut doc, fragment);
        }
        let dimensions = dimensions(&mut doc, root);
        let fixed = ["@media", "non-scaling", "foreignObject"];
        let scales =
            !fixed.iter().any(|word| text.contains(word)) && !has_viewport_units(text) && {
                let shows = doc.svg_image.as_ref().and_then(|view| view.shows);
                let absolute = |side: Option<svgtypes::Length>| {
                    side.is_some_and(|l| l.unit != LengthUnit::Percent)
                };
                matches!(shows, Some(Part::ViewBox(_)))
                    || doc.nodes[root]
                        .attr(LocalName::from("viewBox"))
                        .is_some_and(|text| matches!(view_box(Some(text)), Ok(Some(_))))
                    || (absolute(dimensions.width) && absolute(dimensions.height))
            };
        Ok(Self {
            dimensions,
            bytes: text.len() + nodes * 512,
            open: Mutex::new(Open {
                doc,
                scales,
                painted: Vec::new(),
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

    /// It painted for `look`, by `paint` (the scene, and whether it paints past the size) from its
    /// document laid out for that; none for no size
    pub fn painted(
        &self,
        look: Look,
        paint: impl FnOnce(&BaseDocument) -> (Scene, bool),
    ) -> Option<Arc<Painted>> {
        let (w, h) = look.size;
        if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite()) {
            return None;
        }
        let mut open = self.open.lock().unwrap_or_else(PoisonError::into_inner);
        let Open {
            doc,
            scales,
            painted,
        } = &mut *open;
        if let Some(at) = (painted.iter()).position(|(known, _)| known.serves(look, *scales)) {
            let known = painted.remove(at);
            let picture = known.1.clone();
            painted.push(known);
            return Some(picture);
        }
        doc.resolve_as_image(look);
        *scales &= root_scales(doc);
        let (scene, spills) = paint(doc);
        let picture = Arc::new(Painted {
            scene,
            size: Size::new(w.into(), h.into()),
            spills,
        });
        if painted.len() == KEPT {
            painted.remove(0);
        }
        painted.push((look, picture.clone()));
        Some(picture)
    }
}

impl BaseDocument {
    fn resolve_as_image(&mut self, look: Look) {
        let (w, h) = look.size;
        let color_scheme = match look.dark {
            true => ColorScheme::Dark,
            false => ColorScheme::Light,
        };
        if let Some(view) = &mut self.svg_image {
            view.size = look.size;
            view.fitted = look.fitted;
        }
        self.set_viewport(Viewport::new(
            w.ceil() as u32,
            h.ceil() as u32,
            1.0,
            color_scheme,
        ));
        self.queue_device_changes(DeviceChanges::VIEWPORT_SIZE);
        // it may be shown otherwise at the same size
        let root = self.root_element().id;
        self.nodes[root].insert_damage(ALL_DAMAGE);
        self.resolve(0.0);
        // pictures its styles ask for are asked for while it is laid out
        for _ in 0..4 {
            if !self.handle_messages() {
                break;
            }
            self.resolve(0.0);
        }
    }
}

/// Makes the element `fragment` names the target, and shows the document as it says
fn show_fragment(doc: &mut BaseDocument, fragment: &str) {
    let decoded = percent_encoding::percent_decode_str(fragment)
        .decode_utf8()
        .unwrap_or(fragment.into());
    let target = (doc.get_element_by_id(fragment)).or_else(|| doc.get_element_by_id(&decoded));
    let Some(target) = target else {
        doc.svg_image = Some(Box::new(view_of(&decoded)));
        return;
    };
    doc.change_state(target, |node| {
        if let Some(element) = node.element_data_mut() {
            element.element_state.insert(ElementState::URLTARGET);
        }
    });
    let Some(element) = doc.nodes[target].element_data() else {
        return;
    };
    if element.name.ns == ns!(svg) && &*element.name.local == "view" {
        let aspect = element.attr(LocalName::from("preserveAspectRatio"));
        doc.svg_image = Some(Box::new(View {
            shows: part_of(element.attr(LocalName::from("viewBox"))),
            aspect: aspect.map(|text| AspectRatio::parse(Some(text))),
            ..View::default()
        }));
    }
}

fn dimensions(doc: &mut BaseDocument, root: NodeId) -> SvgIntrinsicDimensions {
    let attr = |doc: &BaseDocument, name: &str| {
        let text = doc.nodes[root].attr(LocalName::from(name))?;
        Some(text.to_owned())
    };
    let sides = ["width", "height"].map(|name| Length::parse(&attr(doc, name)?));
    if sides.iter().flatten().any(|side| side.is_of_font()) {
        doc.resolve_as_image(Look {
            size: View::default().size,
            dark: false,
            fitted: false,
        });
    }
    let builder = super::build::Builder::new(doc);
    let metrics = builder.metrics(Rect::ZERO);
    let style = builder.own_style(root);
    let [width, height] = sides.map(|side| {
        let side = side?;
        let (number, unit) = match (side.absolute(), side.as_percent()) {
            (Some(px), _) => (px, LengthUnit::Px),
            (_, Some(percent)) => (percent, LengthUnit::Percent),
            _ => (
                side.resolve(0.0, &metrics, style.as_deref()?),
                LengthUnit::Px,
            ),
        };
        (number >= 0.0).then(|| svgtypes::Length::new(number, unit))
    });
    let own = view_box(attr(doc, "viewBox").as_deref());
    let shows = doc.svg_image.as_ref().and_then(|view| view.shows);
    let stretched =
        AspectRatio::parse(attr(doc, "preserveAspectRatio").as_deref()) == AspectRatio::STRETCH;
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
        view_box: shown.filter(|_| !stretched).and_then(|r| {
            let [x, y, w, h] = [r.x0, r.y0, r.width(), r.height()].map(|v| v as f32);
            usvg::NonZeroRect::from_xywh(x, y, w, h)
        }),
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
            .all(|image| matches!(image, acss::values::image::ImageOf::None))
}

#[cfg(test)]
mod tests;
