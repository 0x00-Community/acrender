use crate::traits::node_id::NodeId;
use std::sync::atomic::Ordering as Ao;
use std::sync::{Arc, atomic::AtomicUsize, mpsc::Sender};

use crate::traits::net::{AbortSignal, Bytes, NetHandler, Request};
use crate::traits::shell::ShellProvider;

use url::Url;

use crate::document::DocumentEvent;
use crate::node::{ImageData, ImageKey};

/// acrender: one fetch of a `<link>`'s stylesheet, or one update of a `<style>`'s, with the sheets
/// it `@import`s (its critical subresources), or of what a `<link rel=preload>` points to: `pending` counts the responses the
/// document has not handled yet, so the link's `load` / `error` waits for all of them, and a
/// response of an earlier fetch (the href changed, the link left the document) is told apart by
/// `request`. `opaque` is NetHandler::opaque for the link's own sheet
#[derive(Debug)]
pub struct SheetLoad {
    pub(crate) node: NodeId,
    pub(crate) request: usize,
    pub(crate) pending: AtomicUsize,
    pub(crate) failed: std::sync::atomic::AtomicBool,
    pub(crate) opaque: std::sync::atomic::AtomicBool,
    /// Where the link points, before redirects
    pub(crate) url: String,
}

impl SheetLoad {
    /// The fetch `request` of `node`'s sheet, which waits for one response
    pub(crate) fn new(node: NodeId, request: usize) -> Self {
        Self {
            node,
            request,
            pending: AtomicUsize::new(1),
            failed: std::sync::atomic::AtomicBool::new(false),
            opaque: std::sync::atomic::AtomicBool::new(false),
            url: String::new(),
        }
    }

    pub(crate) fn of(self, url: &Url) -> Self {
        let url = url.to_string();
        Self { url, ..self }
    }
}

/// acrender: an id no other request has
pub(crate) fn next_request_id() -> usize {
    static REQUEST_ID_COUNTER: AtomicUsize = AtomicUsize::new(0);
    REQUEST_ID_COUNTER.fetch_add(1, Ao::Relaxed)
}

/// acrender: what `BaseDocument::stylesheet_load` reports for a `<link>`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SheetLoadState {
    Loading,
    Loaded,
    Failed,
}

pub(crate) fn stamped_request(url: Url, signal: Option<&AbortSignal>) -> Request {
    let mut req = Request::get(url);
    if let Some(sig) = signal {
        req = req.signal(sig.clone());
    }
    req
}

#[derive(Clone, Debug)]
pub enum Resource {
    /// acrender: an image response for the requests waiting on its key: the decoded image (raster or
    /// SVG, origin-clean or not) or why it could not be decoded
    Image(ImageKey, Result<ImageData, String>),
    /// acrender: a `<link>`'s stylesheet text and the URL it came from (its base URL)
    Css(Arc<str>, Url),
    /// acrender: the text of an `@import` of `sheet` at rule path `path` (`None`: the fetch
    /// failed), and the URL it came from
    ImportedCss {
        sheet: acss::SheetId,
        path: Vec<usize>,
        url: String,
        text: Option<String>,
        final_url: Option<String>,
        /// The response was not opaque: the page may read the imported rules (cssom-1
        /// origin-clean)
        origin_clean: bool,
        load: Option<Arc<SheetLoad>>,
    },
    /// acrender: the file of a font a face waits for (the requested URL, the decoded font; `None`: the
    /// fetch failed), see `web_fonts.rs`
    Font(String, Option<Bytes>),
    /// HTML fetched for an `<iframe>` element's `src`
    DocumentSrc(String),
    /// acrender: an SVG file that something in the document refers to (the requested URL, the text; `None`: the
    /// fetch failed or its response is opaque, see SvgFileHandler)
    #[cfg(feature = "svg")]
    SvgFile(String, Option<String>),
    None,
}

pub(crate) struct ResourceHandler<T: Send + Sync + 'static> {
    request_id: usize,
    node_id: Option<NodeId>,
    tx: Sender<DocumentEvent>,
    shell_provider: Arc<dyn ShellProvider>,
    pub(crate) data: T,
}

impl<T: Send + Sync + 'static> ResourceHandler<T> {
    pub(crate) fn new(
        tx: Sender<DocumentEvent>,
        node_id: Option<NodeId>,
        shell_provider: Arc<dyn ShellProvider>,
        data: T,
    ) -> Self {
        Self {
            request_id: next_request_id(),
            node_id,
            tx,
            shell_provider,
            data,
        }
    }

    pub(crate) fn boxed(
        tx: Sender<DocumentEvent>,
        node_id: Option<NodeId>,
        shell_provider: Arc<dyn ShellProvider>,
        data: T,
    ) -> Box<dyn NetHandler>
    where
        ResourceHandler<T>: NetHandler,
    {
        Box::new(Self::new(tx, node_id, shell_provider, data)) as _
    }

    pub(crate) fn request_id(&self) -> usize {
        self.request_id
    }

    fn respond(&self, resolved_url: String, result: Result<Resource, String>) {
        let response = ResourceLoadResponse {
            request_id: self.request_id,
            node_id: self.node_id,
            resolved_url: Some(resolved_url),
            result,
        };
        let _ = self.tx.send(DocumentEvent::ResourceLoad(response));
        self.shell_provider.request_redraw();
    }

    /// acrender: after `respond`, one response of `load` is done (see SheetLoad)
    fn settle(&self, load: &Option<Arc<SheetLoad>>, failed: bool) {
        if let Some(load) = load {
            let _ = self.tx.send(DocumentEvent::SheetResponse {
                load: load.clone(),
                failed,
            });
        }
    }
}

#[allow(unused)]
pub struct ResourceLoadResponse {
    pub request_id: usize,
    pub node_id: Option<NodeId>,
    pub resolved_url: Option<String>,
    pub result: Result<Resource, String>,
}

/// acrender: the CORS settings a `crossorigin` attribute stands for
/// (https://html.spec.whatwg.org/#cors-settings-attributes): absent is no-cors (""), the empty
/// string and any unknown value are "anonymous"
pub fn cors_setting(value: Option<&str>) -> &'static str {
    match value {
        None => "",
        Some(value) if value.eq_ignore_ascii_case("use-credentials") => "use-credentials",
        Some(_) => "anonymous",
    }
}

/// acrender: the referrer policy a `referrerpolicy` attribute names
/// (https://html.spec.whatwg.org/#referrer-policy-attributes); "" when it names none
pub(crate) fn referrer_policy(value: Option<&str>) -> &'static str {
    const POLICIES: [&str; 8] = [
        "no-referrer",
        "no-referrer-when-downgrade",
        "same-origin",
        "origin",
        "strict-origin",
        "origin-when-cross-origin",
        "strict-origin-when-cross-origin",
        "unsafe-url",
    ];
    let named = |policy: &&str| value.is_some_and(|value| value.eq_ignore_ascii_case(policy));
    POLICIES.into_iter().find(named).unwrap_or_default()
}

impl crate::BaseDocument {
    /// acrender: whether an `<img loading=lazy>`, or the poster of a `<video loading=lazy>`, is fetched only once the embedder says the page
    /// comes near it (`load_lazy_image`); off at first, when it is fetched like any other
    pub fn set_defers_lazy_images(&mut self, defers: bool) {
        self.defers_lazy_images = defers;
    }

    /// acrender: the `<img>`s and `<video>`s with `loading=lazy` whose picture is not fetched yet
    pub fn lazy_images(&self) -> impl ExactSizeIterator<Item = NodeId> {
        self.lazy_images.iter().copied()
    }

    pub fn is_lazy_image(&self, node_id: NodeId) -> bool {
        self.lazy_images.contains(&node_id)
    }

    /// acrender: fetch the picture that a `loading=lazy` has waiting
    pub fn load_lazy_image(&mut self, node_id: NodeId) {
        if self.lazy_images.contains(&node_id) {
            self.update_image(node_id, crate::image_request::ImageUpdate::Wanted);
        }
    }

    pub(crate) fn is_loading_lazy(&self, node_id: NodeId) -> bool {
        self.nodes[node_id].element_data().is_some_and(|e| {
            matches!(&*e.name.local, "img" | "video")
                && e.attr(crate::local_name!("loading"))
                    .is_some_and(|loading| loading.eq_ignore_ascii_case("lazy"))
        })
    }
}

pub struct StylesheetHandler {
    pub source_url: Url,
    /// acrender: the link's `crossorigin` attribute (see NetHandler::cors)
    pub(crate) cors: &'static str,
    /// acrender: the link's `referrerpolicy` attribute (see NetHandler::referrer_policy)
    pub(crate) referrer_policy: &'static str,
    /// acrender: the link's `integrity` attribute (see NetHandler::integrity)
    pub(crate) integrity: Box<str>,
    /// acrender: the sheet is of another origin than the page, and asked for without CORS
    pub(crate) foreign: bool,
    /// acrender: see SheetLoad
    pub(crate) load: Option<Arc<SheetLoad>>,
}

impl ResourceHandler<StylesheetHandler> {
    fn base_of(&self, resolved_url: &str) -> Url {
        Url::parse(resolved_url).unwrap_or_else(|_| self.data.source_url.clone())
    }
}

impl NetHandler for ResourceHandler<StylesheetHandler> {
    fn destination(&self) -> &'static str {
        "style"
    }

    // acrender
    fn cors(&self) -> &'static str {
        self.data.cors
    }

    // acrender
    fn referrer_policy(&self) -> &'static str {
        self.data.referrer_policy
    }

    // acrender
    fn integrity(&self) -> &str {
        &self.data.integrity
    }

    // acrender: see NetHandler::opaque
    fn opaque(&mut self) {
        if let Some(load) = &self.data.load {
            load.opaque.store(true, Ao::Release);
        }
    }

    // acrender: see NetHandler::failed
    // The link has an empty sheet then, one the page may not read when it is of another origin
    fn failed(self: Box<Self>, resolved_url: String) {
        let base = self.base_of(&resolved_url);
        if let Some(load) = &self.data.load
            && self.data.foreign
        {
            load.opaque.store(true, Ao::Release);
        }
        self.respond(resolved_url, Ok(Resource::Css(Arc::from(""), base)));
        self.settle(&self.data.load, true);
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        // acrender: bytes that are no UTF-8 are replacement characters, as in browsers
        let css = String::from_utf8_lossy(&bytes);
        // acrender: acss parses the sheet on the document thread; its base URL is where it
        // came from after redirects
        let base = self.base_of(&resolved_url);
        self.respond(resolved_url, Ok(Resource::Css(Arc::from(&*css), base)));
        self.settle(&self.data.load, false); // acrender
    }
}

/// acrender: the fetch of a `<link rel=preload>` (see `preload.rs`): its answer is not used or kept,
/// it only settles the link's fetch (see SheetLoad), so the link fires `load` or `error`
pub(crate) struct PreloadHandler {
    pub(crate) destination: &'static str,
    pub(crate) cors: &'static str,
    pub(crate) referrer_policy: &'static str,
    pub(crate) integrity: Box<str>,
    pub(crate) load: Option<Arc<SheetLoad>>,
}

impl NetHandler for ResourceHandler<PreloadHandler> {
    fn destination(&self) -> &'static str {
        self.data.destination
    }

    fn cors(&self) -> &'static str {
        self.data.cors
    }

    fn referrer_policy(&self) -> &'static str {
        self.data.referrer_policy
    }

    fn integrity(&self) -> &str {
        &self.data.integrity
    }

    fn preload(&self) -> bool {
        true
    }

    fn failed(self: Box<Self>, _resolved_url: String) {
        self.settle(&self.data.load, true);
    }

    fn bytes(self: Box<Self>, _resolved_url: String, _bytes: Bytes) {
        self.settle(&self.data.load, false);
    }
}

/// acrender: the fetch of one `@import` (see `sheets.rs`). A failed fetch answers too (with no
/// text), so acss stops waiting for it.
pub(crate) struct ImportHandler {
    pub(crate) sheet: acss::SheetId,
    pub(crate) path: Vec<usize>,
    pub(crate) url: String,
    /// The fetch or update this sheet belongs to (see SheetLoad); None for one a script inserted
    pub(crate) load: Option<Arc<SheetLoad>>,
    /// The response is opaque (see NetHandler::opaque)
    pub(crate) opaque: bool,
}

impl ResourceHandler<ImportHandler> {
    fn imported(&self, resolved_url: String, text: Option<String>) {
        let resource = Resource::ImportedCss {
            sheet: self.data.sheet,
            path: self.data.path.clone(),
            url: self.data.url.clone(),
            text,
            final_url: Some(resolved_url.clone()),
            origin_clean: !self.data.opaque,
            load: self.data.load.clone(),
        };
        self.respond(resolved_url, Ok(resource));
    }
}

impl NetHandler for ResourceHandler<ImportHandler> {
    fn asked_by_styles(&self) -> bool {
        true
    }

    fn destination(&self) -> &'static str {
        "style"
    }

    // acrender: see NetHandler::opaque; the imported rules stay unreadable
    fn opaque(&mut self) {
        self.data.opaque = true;
    }

    // acrender: see NetHandler::failed
    fn failed(self: Box<Self>, resolved_url: String) {
        self.imported(resolved_url, None);
        self.settle(&self.data.load, true);
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        self.imported(
            resolved_url,
            Some(String::from_utf8_lossy(&bytes).into_owned()),
        );
        self.settle(&self.data.load, false);
    }
}

/// acrender: the font file formats `@font-face` sources name
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FontFormat {
    /// Not told: the file says it
    Unknown,
    Woff,
    OpenType,
    /// One fonts are not read in
    Other,
}

impl FontFormat {
    /// The one `format()` names, or else the one the URL ends in
    pub(crate) fn of(url: &str, hint: Option<&str>) -> Self {
        let named = |name: &str| match name.to_ascii_lowercase().as_str() {
            "woff" | "woff2" | "woff-variations" | "woff2-variations" => Self::Woff,
            "opentype"
            | "otf"
            | "truetype"
            | "ttf"
            | "ttc"
            | "collection"
            | "opentype-variations"
            | "truetype-variations" => Self::OpenType,
            "svg" | "embedded-opentype" | "eot" => Self::Other,
            _ => Self::Unknown,
        };
        match hint {
            // One that is not known is not fetched (css-fonts-4 "font-face-src-parsing")
            Some(hint) => match named(hint) {
                Self::Unknown => Self::Other,
                format => format,
            },
            None => url
                .rsplit_once('.')
                .map_or(Self::Unknown, |(_, end)| named(end)),
        }
    }

    pub(crate) fn is_read(self) -> bool {
        match self {
            Self::Woff => cfg!(feature = "woff"),
            Self::OpenType | Self::Unknown => true,
            Self::Other => false,
        }
    }
}

/// acrender: the fetch of a font file (see `web_fonts.rs`), decoded where the answer comes in
struct FontHandler {
    /// The URL as it was asked for
    url: String,
}

impl NetHandler for ResourceHandler<FontHandler> {
    fn asked_by_styles(&self) -> bool {
        true
    }

    fn destination(&self) -> &'static str {
        "font"
    }

    fn failed(self: Box<Self>, resolved_url: String) {
        let url = self.data.url.clone();
        self.respond(resolved_url, Ok(Resource::Font(url, None)));
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let url = self.data.url.clone();
        let font = match crate::decode_font_bytes(&bytes) {
            std::borrow::Cow::Owned(decoded) => Bytes::from(decoded),
            std::borrow::Cow::Borrowed(_) => bytes,
        };
        self.respond(resolved_url, Ok(Resource::Font(url, Some(font))));
    }
}

/// acrender: what a `data:` URL holds
pub(crate) fn data_url_bytes(url: &Url) -> Option<Vec<u8>> {
    let data = data_url::DataUrl::process(url.as_str()).ok()?;
    Some(data.decode_to_vec().ok()?.0)
}

impl crate::BaseDocument {
    /// acrender: fetches a font file; the answer is `Resource::Font`
    pub(crate) fn request_font(&self, url: Url) {
        let handler = FontHandler {
            url: url.to_string(),
        };
        self.net_provider.fetch(
            self.id(),
            stamped_request(url, self.abort_signal.as_ref()),
            ResourceHandler::boxed(self.tx.clone(), None, self.shell_provider.clone(), handler),
        );
    }
}

/// Handles HTML fetched for an `<iframe>` element's `src`
pub(crate) struct DocumentSrcHandler;

impl NetHandler for ResourceHandler<DocumentSrcHandler> {
    fn destination(&self) -> &'static str {
        "iframe"
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let html = String::from_utf8_lossy(&bytes).into_owned();
        self.respond(resolved_url, Ok(Resource::DocumentSrc(html)));
    }
}

/// acrender: an SVG file that something in a document refers to (a `<use>`, a `url()` with a fragment). What is
/// shown of it becomes part of the page's own inline `<svg>`, which the page may read back (getBBox,
/// elementFromPoint, its pixels), so only a response the page could read itself is used: the request is a CORS
/// one without credentials to other origins (same-origin requests keep them), and a response reported opaque
/// (another origin's without CORS approval, or a redirect that went there) is never used, whatever mode was
/// asked for.
#[cfg(feature = "svg")]
pub(crate) struct SvgFileHandler {
    url: String,
    opaque: bool,
}

#[cfg(feature = "svg")]
impl SvgFileHandler {
    pub(crate) fn new(url: String) -> Self {
        Self { url, opaque: false }
    }
}

#[cfg(feature = "svg")]
impl NetHandler for ResourceHandler<SvgFileHandler> {
    /// (or an element does, a `<use>`: there is no telling them apart here)
    fn asked_by_styles(&self) -> bool {
        true
    }

    fn destination(&self) -> &'static str {
        "image"
    }

    fn cors(&self) -> &'static str {
        "anonymous"
    }

    fn opaque(&mut self) {
        self.data.opaque = true;
    }

    fn failed(self: Box<Self>, resolved_url: String) {
        let url = self.data.url.clone();
        self.respond(resolved_url, Ok(Resource::SvgFile(url, None)));
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let text = (!self.data.opaque).then(|| String::from_utf8_lossy(&bytes).into_owned());
        let url = self.data.url.clone();
        self.respond(resolved_url, Ok(Resource::SvgFile(url, text)));
    }
}

pub struct ImageHandler {
    /// acrender: the requests this response answers (see ImageKey)
    key: ImageKey,
    /// acrender: see NetHandler::opaque
    opaque: bool,
    /// acrender: see NetHandler::asked_by_styles
    by_styles: bool,
    /// acrender: see NetHandler::referrer_policy
    referrer_policy: &'static str,
    /// acrender: the fragment of the image's URL, percent-decoded, which says what an SVG shows
    #[cfg(feature = "svg")]
    fragment: Option<String>,
    /// acrender: how the document it loads for reads SVGs (see util::SvgImages; a cache of its own until
    /// `parsing_into`)
    #[cfg(feature = "svg")]
    images: crate::util::SvgImages,
}
impl ImageHandler {
    /// acrender: `url` is the image's URL (its fragment applies to an SVG); `cors`: the request's CORS mode
    /// (see ImageKey)
    pub fn new(url: &Url, cors: &'static str) -> Self {
        Self {
            key: ImageKey::new(url.as_str(), cors),
            opaque: false,
            by_styles: false,
            referrer_policy: "",
            #[cfg(feature = "svg")]
            fragment: (url.fragment().filter(|fragment| !fragment.is_empty())).map(|fragment| {
                let decoded = percent_encoding::percent_decode_str(fragment);
                decoded.decode_utf8_lossy().into_owned()
            }),
            #[cfg(feature = "svg")]
            images: Default::default(),
        }
    }

    /// acrender: the element that asks for it has this `referrerpolicy`
    pub(crate) fn referred(self, value: Option<&str>) -> Self {
        Self {
            referrer_policy: referrer_policy(value),
            ..self
        }
    }

    /// acrender: an SVG this loads is read as `images` says, which is its document's
    pub(crate) fn parsing_into(self, images: crate::util::SvgImages) -> Self {
        #[cfg(not(feature = "svg"))]
        let _ = images;
        Self {
            #[cfg(feature = "svg")]
            images,
            ..self
        }
    }

    /// acrender: a property names the image
    pub(crate) fn of_styles(self) -> Self {
        Self {
            by_styles: true,
            ..self
        }
    }

    /// acrender: the document of an SVG image
    #[cfg(feature = "svg")]
    fn open_svg(
        &self,
        bytes: &[u8],
        svgz: &crate::util::SvgzBudget,
    ) -> Result<crate::node::SvgImageData, String> {
        let inflated = match bytes.starts_with(&[0x1f, 0x8b]) {
            true => Some(svgz.inflate(bytes)?),
            false => None,
        };
        let text = std::str::from_utf8(inflated.as_deref().unwrap_or(bytes))
            .map_err(|error| error.to_string())?;
        (self.images).open(text, self.fragment.as_deref(), svgz)
    }
}

impl NetHandler for ResourceHandler<ImageHandler> {
    fn destination(&self) -> &'static str {
        "image"
    }

    // acrender: see ImageKey
    fn cors(&self) -> &'static str {
        self.data.key.cors
    }

    fn referrer_policy(&self) -> &'static str {
        self.data.referrer_policy
    }

    fn asked_by_styles(&self) -> bool {
        self.data.by_styles
    }

    // acrender: see NetHandler::opaque; the decoded image is not origin-clean
    fn opaque(&mut self) {
        self.data.opaque = true;
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let clean = !self.data.opaque;
        let image = self
            .data
            .parse(bytes)
            .map(|image| image.with_origin_clean(clean));
        let resource = Resource::Image(self.data.key.clone(), image);
        self.respond(resolved_url, Ok(resource))
    }
}

impl ImageHandler {
    fn parse(&self, bytes: Bytes) -> Result<ImageData, String> {
        // acrender: an icon is decoded from its best entry alone (see `best_icon_entry`)
        let bytes = best_icon_entry(&bytes).map_or(bytes, Bytes::from);
        let image_err = match crate::image_color::decode_raster(&bytes) {
            Ok(mut raster) => {
                raster.moving = crate::moving::Moving::open(&bytes, &raster).map(Arc::new);
                return Ok(ImageData::Raster(raster));
            }
            Err(e) => e.to_string(),
        };

        #[cfg(feature = "svg")]
        let svg_err = {
            let svgz = (self.images.svgz.clone()).unwrap_or_else(crate::util::SvgzBudget::new);
            match self.open_svg(&bytes, &svgz) {
                Ok(svg) => return Ok(ImageData::Svg(svg)),
                Err(error) => error,
            }
        };
        #[cfg(not(feature = "svg"))]
        let svg_err = "svg feature disabled";

        Err(format!(
            "Could not parse image ({} bytes): image-crate error: {image_err}; svg fallback error: {svg_err}",
            bytes.len()
        ))
    }
}

/// acrender: an ICO or CUR file holds several images; browsers show the largest one, the deepest
/// colour first among the same size (the image crate prefers colour depth over size). The chosen
/// entry is copied into a one-entry icon for the image crate, which decodes PNG and BMP entries.
/// In a CUR file bytes 4-7 of an entry are the hotspot, not planes and bit depth: cursors are
/// ranked by size alone, and the copy says 1 plane and depth 0 (unknown) as an icon would (the
/// image crate refuses values over 256 there and reads the depth from the image data).
/// `None` when the bytes are not an icon or no entry lies inside them.
fn best_icon_entry(bytes: &[u8]) -> Option<Vec<u8>> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(bytes.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?));
    let cursor = match (u16_at(0)?, u16_at(2)?) {
        (0, 1) => false,
        (0, 2) => true,
        _ => return None,
    };
    let count = usize::from(u16_at(4)?);
    let best = (0..count)
        .filter_map(|i| {
            let at = 6 + 16 * i;
            let side = |b: u8| if b == 0 { 256 } else { u32::from(b) };
            let (width, height) = (side(*bytes.get(at)?), side(*bytes.get(at + 1)?));
            let (bits, size, offset) = (
                if cursor { 0 } else { u16_at(at + 6)? },
                u32_at(at + 8)? as usize,
                u32_at(at + 12)? as usize,
            );
            (size > 0 && offset.checked_add(size)? <= bytes.len()).then_some((
                (width * height, bits),
                at,
                size,
                offset,
            ))
        })
        .max_by_key(|(score, ..)| *score)?;
    let (_, at, size, offset) = best;
    let mut one = Vec::with_capacity(22 + size);
    one.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
    one.extend_from_slice(&bytes[at..at + 4]);
    one.extend_from_slice(if cursor {
        &[1, 0, 0, 0]
    } else {
        &bytes[at + 4..at + 8]
    });
    one.extend_from_slice(&bytes[at + 8..at + 12]);
    one.extend_from_slice(&22u32.to_le_bytes());
    one.extend_from_slice(&bytes[offset..offset + size]);
    Some(one)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn icon(entries: &[(u8, u8, u16, &[u8])]) -> Vec<u8> {
        let mut out = vec![0, 0, 1, 0];
        out.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        let mut offset = 6 + 16 * entries.len();
        for (width, height, bits, data) in entries {
            out.extend_from_slice(&[*width, *height, 0, 0, 1, 0]);
            out.extend_from_slice(&bits.to_le_bytes());
            out.extend_from_slice(&(data.len() as u32).to_le_bytes());
            out.extend_from_slice(&(offset as u32).to_le_bytes());
            offset += data.len();
        }
        for (.., data) in entries {
            out.extend_from_slice(data);
        }
        out
    }

    #[test]
    fn the_largest_icon_entry_is_kept_and_deeper_colour_breaks_ties() {
        let file = icon(&[
            (16, 16, 32, b"small"),
            (32, 32, 8, b"big-8"),
            (32, 32, 32, b"big32"),
            (0, 0, 4, b""),
        ]);
        let one = best_icon_entry(&file).unwrap();
        assert_eq!(&one[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(
            (one[6], one[7], u16::from_le_bytes([one[12], one[13]])),
            (32, 32, 32)
        );
        assert_eq!(u32::from_le_bytes(one[18..22].try_into().unwrap()), 22);
        assert_eq!(&one[22..], b"big32");
        assert!(best_icon_entry(b"\x89PNG\r\n\x1a\n").is_none());
        let mut truncated = icon(&[(16, 16, 32, b"data")]);
        truncated.truncate(truncated.len() - 1);
        assert!(
            best_icon_entry(&truncated).is_none(),
            "an entry past the end is skipped"
        );
    }

    #[test]
    fn a_cursor_is_ranked_by_size_and_copied_as_an_icon_without_its_hotspot() {
        let mut file = icon(&[(32, 32, 1, b"big"), (16, 16, 300, b"small")]);
        file[2] = 2;
        file[10..12].copy_from_slice(&400u16.to_le_bytes());
        let one = best_icon_entry(&file).unwrap();
        assert_eq!(&one[..6], &[0, 0, 1, 0, 1, 0], "an icon with one entry");
        assert_eq!(
            (one[6], one[7]),
            (32, 32),
            "the larger cursor, though the smaller one's hotspot y is higher"
        );
        assert_eq!(&one[10..14], &[1, 0, 0, 0], "1 plane, depth unknown");
        assert_eq!(&one[22..], b"big");
    }
}

#[cfg(test)]
mod image_origin_tests {
    use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
    use crate::traits::node_id::NodeId;
    use crate::{BaseDocument, DocumentConfig, LocalName, QualName, ns, qual_name};
    use std::sync::{Arc, Mutex};

    const PNG_1X1: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 248, 207, 80,
        15, 0, 3, 134, 1, 128, 90, 52, 125, 107, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];

    type Asked = (String, &'static str, Box<dyn NetHandler>);

    #[derive(Default)]
    struct Held(Mutex<Vec<Asked>>);
    impl NetProvider for Held {
        fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
            let cors = handler.cors();
            self.0
                .lock()
                .unwrap()
                .push((request.url.to_string(), cors, handler));
        }
    }

    impl Held {
        fn answer(&self, cors: &str, opaque: bool) {
            let mut asked = self.0.lock().unwrap();
            let at = asked
                .iter()
                .position(|(_, c, _)| *c == cors)
                .expect("asked for");
            let (url, _, mut handler) = asked.remove(at);
            if opaque {
                handler.opaque();
            }
            handler.bytes(url, Bytes::from_static(PNG_1X1));
        }

        fn modes(&self) -> Vec<(String, &'static str)> {
            self.0
                .lock()
                .unwrap()
                .iter()
                .map(|(u, c, _)| (u.clone(), *c))
                .collect()
        }
    }

    fn img(document: &mut BaseDocument, src: &str, crossorigin: Option<&str>) -> NodeId {
        let root = document.root_node().id;
        let mut mutator = document.mutate();
        let img = mutator.create_element(qual_name!("img", html), vec![]);
        if let Some(mode) = crossorigin {
            mutator.set_attribute(img, qual_name!("crossorigin"), mode);
        }
        mutator.set_attribute(img, qual_name!("src"), src);
        mutator.append_children(root, &[img]);
        img
    }

    fn html_name(local: &str) -> QualName {
        QualName::new(None, ns!(html), LocalName::from(local))
    }

    fn attr_name(local: &str) -> QualName {
        QualName::new(None, ns!(), LocalName::from(local))
    }

    fn clean(document: &BaseDocument, img: NodeId) -> Option<bool> {
        let element = document.get_node(img)?.element_data()?;
        let image = element.image_data()?;
        (!matches!(image, crate::node::ImageData::None)).then(|| image.origin_clean())
    }

    fn document() -> (BaseDocument, Arc<Held>) {
        let net = Arc::new(Held::default());
        let document = BaseDocument::new(DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("http://test.local/".into()),
            ..Default::default()
        });
        (document, net)
    }

    #[test]
    fn an_img_is_fetched_in_the_cors_mode_of_its_crossorigin_attribute() {
        let (mut document, net) = document();
        img(&mut document, "https://cdn.example/a.png", None);
        img(
            &mut document,
            "https://cdn.example/a.png",
            Some("anonymous"),
        );
        img(
            &mut document,
            "https://cdn.example/b.png",
            Some("use-credentials"),
        );
        img(&mut document, "https://cdn.example/c.png", Some(""));
        let mut modes = net.modes();
        modes.sort();
        assert_eq!(
            modes,
            [
                ("https://cdn.example/a.png".to_owned(), ""),
                ("https://cdn.example/a.png".to_owned(), "anonymous"),
                ("https://cdn.example/b.png".to_owned(), "use-credentials"),
                ("https://cdn.example/c.png".to_owned(), "anonymous"),
            ]
        );
    }

    #[test]
    fn what_an_element_loads_has_the_policy_of_its_referrerpolicy_attribute() {
        let (mut document, net) = document();
        let root = document.root_node().id;
        let mut mutator = document.mutate();
        for (tag, attrs) in [
            ("img", [("src", "a.png"), ("referrerpolicy", "NO-referrer")]),
            ("img", [("src", "b.png"), ("referrerpolicy", "never")]),
            ("link", [("rel", "stylesheet"), ("href", "c.css")]),
            ("link", [("rel", "preload"), ("href", "d.css")]),
        ] {
            let element = mutator.create_element(html_name(tag), vec![]);
            for (name, value) in attrs {
                mutator.set_attribute(element, attr_name(name), value);
            }
            if tag == "link" {
                mutator.set_attribute(element, attr_name("as"), "style");
                mutator.set_attribute(element, attr_name("referrerpolicy"), "origin");
            }
            mutator.append_children(root, &[element]);
        }
        drop(mutator);
        document.flush_image_updates();
        let asked = net.0.lock().unwrap();
        let mut policies: Vec<_> = (asked.iter())
            .map(|(url, _, handler)| (url.rsplit_once('/').unwrap().1, handler.referrer_policy()))
            .collect();
        policies.sort_unstable();
        let expected = [
            ("a.png", "no-referrer"),
            ("b.png", ""),
            ("c.css", "origin"),
            ("d.css", "origin"),
        ];
        assert_eq!(policies, expected);
    }

    #[test]
    fn an_opaque_response_decodes_to_an_image_that_is_not_origin_clean() {
        let (mut document, net) = document();
        let plain = img(&mut document, "https://cdn.example/a.png", None);
        let cors = img(
            &mut document,
            "https://cdn.example/a.png",
            Some("anonymous"),
        );
        net.answer("", true);
        net.answer("anonymous", false);
        document.handle_messages();
        assert_eq!(clean(&document, plain), Some(false));
        assert_eq!(clean(&document, cors), Some(true));

        let again = img(&mut document, "https://cdn.example/a.png", None);
        let again_cors = img(
            &mut document,
            "https://cdn.example/a.png",
            Some("anonymous"),
        );
        assert!(net.modes().is_empty(), "both are taken from the cache");
        assert_eq!(clean(&document, again), Some(false));
        assert_eq!(clean(&document, again_cors), Some(true));
    }

    #[test]
    fn changing_crossorigin_fetches_the_image_again_in_the_new_mode() {
        let (mut document, net) = document();
        let image = img(&mut document, "https://cdn.example/a.png", None);
        net.answer("", true);
        document.handle_messages();
        assert_eq!(clean(&document, image), Some(false));
        document
            .mutate()
            .set_attribute(image, qual_name!("crossorigin"), "anonymous");
        net.answer("anonymous", false);
        document.handle_messages();
        assert_eq!(clean(&document, image), Some(true));

        document
            .mutate()
            .clear_attribute(image, qual_name!("crossorigin"));
        document.handle_messages();
        assert_eq!(
            clean(&document, image),
            Some(false),
            "and the one of before once it is gone"
        );
    }
}

#[cfg(all(test, feature = "svg"))]
mod svgz_limit_tests {
    use super::ImageHandler;
    use crate::traits::net::Bytes;
    use std::io::Write as _;

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn parsed(bytes: Vec<u8>) -> Result<(), String> {
        let url = url::Url::parse("https://page.example/a.svgz").unwrap();
        let handler = ImageHandler::new(&url, "");
        handler.parse(Bytes::from(bytes)).map(|_| ())
    }

    // (what is embedded in an image shares its limit: svg/document/tests.rs)
    #[test]
    fn an_svgz_image_inflates_to_a_limit_and_once() {
        let svg = |size: usize, filler: &dyn Fn(usize) -> String| {
            let (open, close) = (r#"<svg xmlns="http://www.w3.org/2000/svg">"#, "</svg>");
            let filler = filler(size - open.len() - close.len());
            gzip(format!("{open}{filler}{close}").as_bytes())
        };
        let spaces = |size: usize| " ".repeat(size);
        let filler = &crate::util::filler;
        let limit = crate::util::SVGZ_INFLATED_LIMIT;
        assert_eq!(parsed(svg(4096, filler)), Ok(()));
        assert_eq!(parsed(svg(limit, filler)), Ok(()));
        let bomb = svg(limit + 1, filler);
        assert!(bomb.len() < 2 << 20, "{} compressed bytes", bomb.len());
        assert!(parsed(bomb).is_err());
        // and to no more than a hundred times its size, but for a small one
        assert_eq!(parsed(svg(1 << 20, &spaces)), Ok(()));
        assert!(parsed(svg(4 << 20, &spaces)).is_err());
        assert!(parsed(gzip(&svg(4096, filler))).is_err(), "gzip in gzip");
    }
}

#[cfg(all(test, feature = "svg"))]
mod svg_cache_scope_tests {
    use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
    use crate::traits::node_id::NodeId;
    use crate::{BaseDocument, DocumentConfig, qual_name};
    use std::sync::{Arc, Mutex};

    const SVG: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><defs><linearGradient id="g"><stop offset="0" stop-color="#123456"/><stop offset="1" stop-color="#654321"/></linearGradient></defs><rect width="8" height="8" fill="url(#g)"/></svg>"##;

    #[derive(Default)]
    struct Held(Mutex<Vec<(String, Box<dyn NetHandler>)>>);
    impl NetProvider for Held {
        fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
            self.0
                .lock()
                .unwrap()
                .push((request.url.to_string(), handler));
        }
    }

    fn images_of(origin: &str, srcs: &[&str]) -> Vec<Arc<crate::svg::SvgDocument>> {
        let net = Arc::new(Held::default());
        let mut document = BaseDocument::new(DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some(origin.into()),
            ..Default::default()
        });
        let root = document.root_node().id;
        let imgs: Vec<NodeId> = srcs
            .iter()
            .map(|src| {
                let mut mutator = document.mutate();
                let img = mutator.create_element(qual_name!("img", html), vec![]);
                mutator.set_attribute(img, qual_name!("src"), src);
                mutator.append_children(root, &[img]);
                img
            })
            .collect();
        for (url, handler) in std::mem::take(&mut *net.0.lock().unwrap()) {
            handler.bytes(url, Bytes::from_static(SVG.as_bytes()));
        }
        document.handle_messages();
        imgs.iter()
            .map(|img| {
                let element = document.get_node(*img).unwrap().element_data().unwrap();
                match element.image_data().unwrap() {
                    crate::node::ImageData::Svg(svg) => svg.as_document().unwrap().clone(),
                    other => panic!("not an SVG: {other:?}"),
                }
            })
            .collect()
    }

    #[test]
    fn documents_of_two_origins_do_not_share_a_parsed_svg() {
        let a = images_of("https://a.example/", &["https://a.example/one.svg"]);
        let b = images_of("https://b.example/", &["https://b.example/one.svg"]);
        assert!(
            !Arc::ptr_eq(&a[0], &b[0]),
            "the second parse found the first one's document"
        );
    }

    #[test]
    fn one_document_parsing_the_same_svg_again_reuses_its_document() {
        let images = images_of(
            "https://a.example/",
            &["https://a.example/one.svg", "https://a.example/two.svg"],
        );
        assert!(Arc::ptr_eq(&images[0], &images[1]));
    }
}

#[cfg(test)]
mod colour_profile_tests {
    use super::ImageHandler;
    use crate::node::ImageData;
    use crate::traits::net::Bytes;
    use image::ImageEncoder as _;

    fn png(icc: Option<Vec<u8>>) -> Bytes {
        let mut out = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
        if let Some(icc) = icc {
            encoder.set_icc_profile(icc).unwrap();
        }
        let pixels = [0, 255, 0, 255, 200, 120, 80, 255];
        encoder
            .write_image(&pixels, 2, 1, image::ExtendedColorType::Rgba8)
            .unwrap();
        Bytes::from(out)
    }

    fn decoded(bytes: Bytes) -> crate::node::RasterImageData {
        let url = url::Url::parse("https://page.example/p3.png").unwrap();
        let handler = ImageHandler::new(&url, "");
        match handler.parse(bytes).unwrap() {
            ImageData::Raster(raster) => raster,
            _ => panic!("a PNG decodes to a raster"),
        }
    }

    #[test]
    fn a_display_p3_png_is_drawn_by_its_profile_and_keeps_its_p3_pixels() {
        let p3 = moxcms::ColorProfile::new_display_p3().encode().unwrap();
        let raster = decoded(png(Some(p3)));
        let data = raster.data.data();
        assert!(
            data[4].abs_diff(213) <= 1 && data[5].abs_diff(115) <= 1 && data[6].abs_diff(70) <= 1,
            "{data:?}"
        );
        let wide = raster.display_p3.expect("P3 green is outside sRGB");
        let want = [0, 255, 0, 255, 200, 120, 80, 255];
        assert!(
            wide.data()
                .iter()
                .zip(want)
                .all(|(g, w)| g.abs_diff(w) <= 1),
            "{:?}",
            wide.data()
        );
    }

    #[test]
    fn a_png_without_a_profile_keeps_its_bytes() {
        let raster = decoded(png(None));
        assert_eq!(raster.data.data(), &[0, 255, 0, 255, 200, 120, 80, 255]);
        assert!(raster.display_p3.is_none());
    }
}

#[cfg(all(test, feature = "svg"))]
mod svg_picture_tests {
    use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
    use crate::{BaseDocument, DocumentConfig};
    use std::sync::{Arc, Mutex};

    type Asked = (String, &'static str, Box<dyn NetHandler>);

    #[derive(Default)]
    struct Held(Mutex<Vec<Asked>>);
    impl NetProvider for Held {
        fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
            assert_eq!(handler.destination(), "image");
            let cors = handler.cors();
            (self.0.lock().unwrap()).push((request.url.to_string(), cors, handler));
        }
    }

    impl Held {
        fn asked(&self) -> Vec<(String, &'static str)> {
            let asked = self.0.lock().unwrap();
            asked.iter().map(|(u, c, _)| (u.clone(), *c)).collect()
        }

        fn answer(&self, bytes: Option<Vec<u8>>, opaque: bool) {
            let (url, _, mut handler) = self.0.lock().unwrap().remove(0);
            if opaque {
                handler.opaque();
            }
            match bytes {
                Some(bytes) => handler.bytes(url, Bytes::from(bytes)),
                None => handler.failed(url),
            }
        }
    }

    fn png() -> Vec<u8> {
        let mut out = std::io::Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(2, 1, image::Rgba([0, 255, 0, 255]))
            .write_to(&mut out, image::ImageFormat::Png)
            .unwrap();
        out.into_inner()
    }

    struct Page {
        doc: BaseDocument,
        net: Arc<Held>,
    }

    impl Page {
        fn new(content: &str) -> Self {
            let net = Arc::new(Held::default());
            let config = DocumentConfig {
                net_provider: Some(net.clone()),
                base_url: Some("https://page.example/dir/".into()),
                ..Default::default()
            };
            let html = format!("<svg width=100 height=100>{content}</svg>");
            let mut doc = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            Self { doc, net }
        }

        /// How many pictures the `<svg>` shows, built again
        fn shown(&mut self) -> usize {
            let svg = self.doc.query_selector("svg").unwrap().unwrap();
            let name = crate::qual_name!("width");
            self.doc.mutate().set_attribute(svg, name, "90");
            self.doc.resolve(0.0);
            let image = self.doc.nodes[svg].element_data().unwrap().image_data();
            let Some(crate::node::ImageData::Svg(data)) = image else {
                panic!("the <svg> is not built");
            };
            let items = &data.as_inline().unwrap().tree.items;
            let picture =
                |item: &&crate::svg::Item| matches!(item.kind, crate::svg::Kind::Image(_));
            items.iter().filter(picture).count()
        }
    }

    #[test]
    fn a_linked_picture_is_fetched_as_an_img_is_and_drawn_once_it_arrives() {
        let mut page = Page::new("<image href='p.png' width=2 height=1 />");
        assert_eq!(page.shown(), 0, "nothing is drawn before it loads");
        let url = "https://page.example/dir/p.png".to_owned();
        assert_eq!(page.net.asked(), [(url, "")]);
        page.net.answer(Some(png()), false);
        assert_eq!(page.shown(), 1);
        assert!(page.net.asked().is_empty(), "it is not fetched again");
    }

    #[test]
    fn another_origins_picture_is_drawn_without_cors_unless_crossorigin_asks_for_it() {
        let mut page = Page::new(
            "<image xlink:href='https://cdn.example/a.png' width=2 height=1 />\
             <image crossorigin=anonymous href='https://cdn.example/b.png' width=2 height=1 />",
        );
        assert_eq!(
            page.net.asked(),
            [
                ("https://cdn.example/a.png".to_owned(), ""),
                ("https://cdn.example/b.png".to_owned(), "anonymous"),
            ]
        );
        page.net.answer(Some(png()), true);
        page.net.answer(Some(png()), false);
        assert_eq!(page.shown(), 2, "an opaque one too, as an <img> draws it");
    }

    #[test]
    fn a_picture_that_fails_draws_nothing_and_is_not_fetched_again() {
        let mut page = Page::new("<image href='/gone.png' width=2 height=1 />");
        page.net.answer(None, false);
        assert_eq!(page.shown(), 0);
        assert!(page.net.asked().is_empty());
    }

    #[test]
    fn a_link_to_a_fragment_is_not_fetched() {
        let page = Page::new("<image id=i href='#i' width=2 height=1 />");
        assert_eq!(page.net.asked(), []);
    }
}
