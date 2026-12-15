use crate::traits::node_id::NodeId;
use std::sync::atomic::Ordering as Ao;
use std::{
    io::Cursor,
    sync::{Arc, atomic::AtomicUsize, mpsc::Sender},
};

use crate::traits::net::{AbortSignal, Bytes, NetHandler, NetProvider, Request};
use crate::traits::shell::ShellProvider;

use url::Url;

use crate::document::DocumentEvent;
use crate::node::{ImageData, ImageKey, RasterImageData};

/// acrender: the `@font-face` sources (url + descriptors, hashed) a document has loaded a font from,
/// and the ones being fetched. A stylesheet brought again (a web app opened again) does not fetch and
/// decode them again (fontique keeps every font registered), and a face asked for again while its
/// fetch is in flight (each `@import` or inserted rule of a sheet lists the sheet's faces again) is
/// not fetched twice.
pub(crate) type FontSources = Arc<std::sync::Mutex<FontSourceSet>>;

#[derive(Default)]
pub(crate) struct FontSourceSet {
    loaded: std::collections::HashSet<u64>,
    pending: std::collections::HashSet<u64>,
}

/// acrender: one fetch of a `<link>`'s stylesheet, with the sheets it `@import`s (its critical
/// subresources), or of what a `<link rel=preload>` points to: `pending` counts the responses the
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

/// Carries `@font-face` descriptors from CSS parsing through to font
/// registration so `parley::Collection::register_fonts` can alias the bytes
/// under the `font-family` declared in CSS rather than whatever family name
/// the TTF's own `name` table reports.
///
/// All fields are `Option` because each descriptor is independently optional
/// at the CSS level. Missing fields fall back to the values parley reads
/// from the font's own metadata.
#[derive(Clone, Debug, Default)]
pub struct FontFaceOverrides {
    /// `font-family` descriptor (the alias the rest of the stylesheet uses).
    pub family_name: Option<String>,
    /// `font-weight` descriptor as a single CSS weight (100–900). The
    /// descriptor is a range; we record the lower bound, which equals the
    /// upper bound in the common single-value case.
    pub weight: Option<f32>,
    /// `font-style` descriptor mapped to fontique's `FontStyle`.
    pub style: Option<parley::fontique::FontStyle>,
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
    Font(Bytes, FontFaceOverrides),
    /// HTML fetched for an `<iframe>` element's `src`
    DocumentSrc(String),
    /// acrender: an SVG file an inline `<use>` points into (the requested URL, the text; `None`: the
    /// fetch failed or its response is opaque, see SvgSpriteHandler)
    #[cfg(feature = "svg")]
    SvgSprite(String, Option<String>),
    /// acrender: a picture an inline `<svg>`'s `<image>` links to (the requested URL, the CORS mode it was asked
    /// in, the picture as a `data:` URL; `None`: the fetch failed, see SvgPictureHandler)
    #[cfg(feature = "svg")]
    SvgPicture(String, &'static str, Option<String>),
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
        static REQUEST_ID_COUNTER: AtomicUsize = AtomicUsize::new(0);
        Self {
            request_id: REQUEST_ID_COUNTER.fetch_add(1, Ao::Relaxed),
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

impl crate::BaseDocument {
    /// acrender: whether the image of `node_id` is still being fetched (its response not yet handled)
    pub fn is_image_pending(&self, node_id: NodeId) -> bool {
        self.pending_images
            .values()
            .any(|nodes| nodes.iter().any(|(id, _)| *id == node_id))
    }
}

pub struct StylesheetHandler {
    pub source_url: Url,
    /// acrender: the link's `crossorigin` attribute (see NetHandler::cors)
    pub(crate) cors: &'static str,
    /// acrender: see SheetLoad
    pub(crate) load: Option<Arc<SheetLoad>>,
}

impl NetHandler for ResourceHandler<StylesheetHandler> {
    fn destination(&self) -> &'static str {
        "style"
    }

    // acrender
    fn cors(&self) -> &'static str {
        self.data.cors
    }

    // acrender: see NetHandler::opaque
    fn opaque(&mut self) {
        if let Some(load) = &self.data.load {
            load.opaque.store(true, Ao::Release);
        }
    }

    // acrender: see NetHandler::failed
    fn failed(self: Box<Self>, resolved_url: String) {
        self.respond(resolved_url, Err(String::from("not loaded")));
        self.settle(&self.data.load, true);
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let Ok(css) = std::str::from_utf8(&bytes) else {
            self.respond(resolved_url, Err(String::from("Invalid UTF8")));
            return self.settle(&self.data.load, true); // acrender
        };
        // acrender: acss parses the sheet on the document thread; its base URL is where it
        // came from after redirects
        let base = Url::parse(&resolved_url).unwrap_or_else(|_| self.data.source_url.clone());
        self.respond(resolved_url, Ok(Resource::Css(Arc::from(css), base)));
        self.settle(&self.data.load, false); // acrender
    }
}

/// acrender: the fetch of a `<link rel=preload>` (see `preload.rs`): its answer is not used or kept,
/// it only settles the link's fetch (see SheetLoad), so the link fires `load` or `error`
pub(crate) struct PreloadHandler {
    pub(crate) destination: &'static str,
    pub(crate) cors: &'static str,
    pub(crate) load: Option<Arc<SheetLoad>>,
}

impl NetHandler for ResourceHandler<PreloadHandler> {
    fn destination(&self) -> &'static str {
        self.data.destination
    }

    fn cors(&self) -> &'static str {
        self.data.cors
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
    /// The `<link>` fetch this sheet belongs to (see SheetLoad); None for a `<style>`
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
        match std::str::from_utf8(&bytes) {
            Ok(css) => {
                self.imported(resolved_url, Some(css.to_owned()));
                self.settle(&self.data.load, false);
            }
            Err(_) => {
                self.imported(resolved_url, None);
                self.settle(&self.data.load, true);
            }
        }
    }
}

/// acrender: the font file formats `@font-face` sources name (`format()`), or sniffed
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FontFormat {
    None,
    Woff,
    Woff2,
    Opentype,
    Truetype,
    Svg,
    EmbeddedOpentype,
}

impl FontFormat {
    fn from_hint(hint: &str) -> FontFormat {
        match hint.to_ascii_lowercase().as_str() {
            "woff" => FontFormat::Woff,
            "woff2" => FontFormat::Woff2,
            "opentype" | "otf" => FontFormat::Opentype,
            "truetype" | "ttf" => FontFormat::Truetype,
            "svg" => FontFormat::Svg,
            "embedded-opentype" | "eot" => FontFormat::EmbeddedOpentype,
            _ => FontFormat::None,
        }
    }
}

struct FontFaceHandler {
    format: FontFormat,
    overrides: FontFaceOverrides,
    /// acrender: see FontSources
    source: u64,
    font_sources: FontSources,
}
impl NetHandler for ResourceHandler<FontFaceHandler> {
    fn destination(&self) -> &'static str {
        "font"
    }

    // acrender: a failed fetch is no font (not an empty one registered as loaded): the source
    // stops being in flight and may be fetched again
    fn failed(self: Box<Self>, resolved_url: String) {
        self.data
            .font_sources
            .lock()
            .unwrap()
            .pending
            .remove(&self.data.source);
        self.respond(resolved_url, Err(String::from("not loaded")));
    }

    fn bytes(mut self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let result = self.data.parse(bytes);
        {
            let mut sources = self.data.font_sources.lock().unwrap();
            sources.pending.remove(&self.data.source);
            if let Ok(Resource::Font(..)) = result {
                sources.loaded.insert(self.data.source);
            }
        }
        self.respond(resolved_url, result)
    }
}
impl FontFaceHandler {
    fn parse(&mut self, bytes: Bytes) -> Result<Resource, String> {
        if self.format == FontFormat::None && bytes.len() >= 4 {
            self.format = match &bytes.as_ref()[0..4] {
                // WOFF (v1) files begin with 0x774F4646 ('wOFF' in ascii)
                // See: <https://w3c.github.io/woff/woff1/spec/Overview.html#WOFFHeader>
                #[cfg(feature = "woff")]
                b"wOFF" => FontFormat::Woff,
                // WOFF2 files begin with 0x774F4632 ('wOF2' in ascii)
                // See: <https://w3c.github.io/woff/woff2/#woff20Header>
                #[cfg(feature = "woff")]
                b"wOF2" => FontFormat::Woff2,
                // Opentype fonts with CFF data begin with 0x4F54544F ('OTTO' in ascii)
                // See: <https://learn.microsoft.com/en-us/typography/opentype/spec/otff#organization-of-an-opentype-font>
                b"OTTO" => FontFormat::Opentype,
                // Opentype fonts truetype outlines begin with 0x00010000
                // See: <https://learn.microsoft.com/en-us/typography/opentype/spec/otff#organization-of-an-opentype-font>
                &[0x00, 0x01, 0x00, 0x00] => FontFormat::Truetype,
                // Truetype fonts begin with 0x74727565 ('true' in ascii)
                // See: <https://developer.apple.com/fonts/TrueType-Reference-Manual/RM06/Chap6.html#ScalerTypeNote>
                b"true" => FontFormat::Truetype,
                _ => FontFormat::None,
            }
        }

        // Satisfy rustc's mutability linting with woff feature both enabled/disabled
        #[cfg(feature = "woff")]
        let mut bytes = bytes;

        match self.format {
            #[cfg(feature = "woff")]
            FontFormat::Woff => {
                #[cfg(feature = "tracing")]
                tracing::info!("Decompressing woff1 font");

                // Use wuff crate to decompress font
                let decompressed = wuff::decompress_woff1(&bytes).ok();

                if let Some(decompressed) = decompressed {
                    bytes = Bytes::from(decompressed);
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!("Failed to decompress woff1 font");
                }
            }
            #[cfg(feature = "woff")]
            FontFormat::Woff2 => {
                #[cfg(feature = "tracing")]
                tracing::info!("Decompressing woff2 font");

                // Use wuff crate to decompress font
                let decompressed = wuff::decompress_woff2(&bytes).ok();

                if let Some(decompressed) = decompressed {
                    bytes = Bytes::from(decompressed);
                } else {
                    #[cfg(feature = "tracing")]
                    tracing::warn!("Failed to decompress woff2 font");
                }
            }
            FontFormat::None => {
                // Should this be an error?
                return Ok(Resource::None);
            }
            _ => {}
        }

        Ok(Resource::Font(bytes, std::mem::take(&mut self.overrides)))
    }
}

/// Fetch the font of an `@font-face` rule (the first source of a format blitz reads)
#[allow(clippy::too_many_arguments)]
pub(crate) fn fetch_font_face(
    tx: Sender<DocumentEvent>,
    doc_id: usize,
    node_id: Option<NodeId>,
    face: &acss::FontFaceRule,
    network_provider: &Arc<dyn NetProvider>,
    shell_provider: &Arc<dyn ShellProvider>,
    abort_signal: Option<&AbortSignal>,
    font_sources: &FontSources,
) {
    let Some(family) = face.family.as_ref() else {
        return;
    };
    // Capture the @font-face descriptors so parley can register the font under the CSS-declared
    // family name (and weight / style) rather than whatever metadata the font file reports.
    let overrides = FontFaceOverrides {
        family_name: Some(family.clone()),
        weight: face.weight.map(|(min, _)| min),
        style: face.style.map(|style| match style {
            acss::FontFaceStyle::Normal => parley::fontique::FontStyle::Normal,
            acss::FontFaceStyle::Italic => parley::fontique::FontStyle::Italic,
            acss::FontFaceStyle::Oblique(min, max) if min == 0.0 && max == 0.0 => {
                parley::fontique::FontStyle::Normal
            }
            acss::FontFaceStyle::Oblique(min, _) => parley::fontique::FontStyle::Oblique(Some(min)),
        }),
    };
    // The first source in the source list that specifies a font of a type blitz supports
    let preferred = face.sources.iter().find_map(|source| {
        let acss::FontFaceSource::Url { url, format, .. } = source else {
            // TODO: support local fonts in @font-face
            return None;
        };
        let mut format = format
            .as_deref()
            .map_or(FontFormat::None, FontFormat::from_hint);
        // A url with no extension, such as a `data:` url, is sniffed from its bytes once fetched.
        if format == FontFormat::None
            && let Some((_, end)) = url.rsplit_once('.')
        {
            format = FontFormat::from_hint(end);
        }
        if matches!(format, FontFormat::Svg | FontFormat::EmbeddedOpentype) {
            return None;
        }
        #[cfg(not(feature = "woff"))]
        if matches!(format, FontFormat::Woff | FontFormat::Woff2) {
            return None;
        }
        Some((Url::parse(url).ok()?, format))
    });
    let Some((url, format)) = preferred else {
        return;
    };
    // acrender: skip sources a font was loaded from or is being fetched from (see FontSources)
    let source = {
        use std::hash::{Hash, Hasher};
        let mut h = std::collections::hash_map::DefaultHasher::new();
        url.as_str().hash(&mut h);
        format!("{overrides:?}").hash(&mut h);
        h.finish()
    };
    {
        let mut sources = font_sources.lock().unwrap();
        if sources.loaded.contains(&source) || !sources.pending.insert(source) {
            return;
        }
    }
    network_provider.fetch(
        doc_id,
        stamped_request(url, abort_signal),
        ResourceHandler::boxed(
            tx,
            node_id,
            shell_provider.clone(),
            FontFaceHandler {
                format,
                overrides,
                source,
                font_sources: font_sources.clone(),
            },
        ),
    );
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

/// acrender: an SVG file that inline `<use>` elements point into. Its elements are copied into the page's
/// own inline `<svg>`, which the page may read back (getBBox, elementFromPoint, its pixels), so only a
/// response the page could read itself is used: the request is a CORS one without credentials to other
/// origins (same-origin requests keep them), and a response reported opaque (another origin's without
/// CORS approval, or a redirect that went there) is never copied in, whatever mode was asked for.
#[cfg(feature = "svg")]
pub(crate) struct SvgSpriteHandler {
    url: String,
    opaque: bool,
}

#[cfg(feature = "svg")]
impl SvgSpriteHandler {
    pub(crate) fn new(url: String) -> Self {
        Self { url, opaque: false }
    }
}

/// acrender: what a document has of an SVG file inline `<use>`s point into (see SvgSpriteHandler)
#[cfg(feature = "svg")]
#[derive(Clone, Debug)]
pub(crate) enum SvgSprite {
    Loading,
    Loaded(Arc<str>),
    /// the fetch failed or its response was opaque: nothing is copied in, and it is not fetched again
    Unusable,
}

#[cfg(feature = "svg")]
impl NetHandler for ResourceHandler<SvgSpriteHandler> {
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
        self.respond(resolved_url, Ok(Resource::SvgSprite(url, None)));
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        let text = (!self.data.opaque).then(|| String::from_utf8_lossy(&bytes).into_owned());
        let url = self.data.url.clone();
        self.respond(resolved_url, Ok(Resource::SvgSprite(url, text)));
    }
}

/// acrender: a picture an inline `<svg>`'s `<image>` links to. It is fetched as an `<img>` is: destination
/// "image", a CORS request only when the element's `crossorigin` asks for one, and an opaque response is drawn
/// all the same (the page cannot read an inline SVG's pixels). The bytes come back as a `data:` URL that
/// takes the link's place in the SVG source, so usvg decodes them as an embedded image (within
/// util::SVG_DATA_IMAGE_LIMIT, colour-managed by its profile like any SVG raster); a larger response is
/// refused.
#[cfg(feature = "svg")]
pub(crate) struct SvgPictureHandler {
    url: String,
    cors: &'static str,
}

#[cfg(feature = "svg")]
impl SvgPictureHandler {
    pub(crate) fn new(url: String, cors: &'static str) -> Self {
        Self { url, cors }
    }
}

/// acrender: what a document has of a picture inline `<image>`s link to (see SvgPictureHandler)
#[cfg(feature = "svg")]
#[derive(Clone, Debug)]
pub(crate) enum SvgPicture {
    Loading,
    /// the picture as a `data:` URL
    Loaded(Arc<str>),
    /// the fetch failed or the picture is too large: nothing is drawn, and it is not fetched again
    Unusable,
}

#[cfg(feature = "svg")]
impl NetHandler for ResourceHandler<SvgPictureHandler> {
    fn destination(&self) -> &'static str {
        "image"
    }

    fn cors(&self) -> &'static str {
        self.data.cors
    }

    fn failed(self: Box<Self>, resolved_url: String) {
        let (url, cors) = (self.data.url.clone(), self.data.cors);
        self.respond(resolved_url, Ok(Resource::SvgPicture(url, cors, None)));
    }

    fn bytes(self: Box<Self>, resolved_url: String, bytes: Bytes) {
        use base64::Engine as _;
        let usable = !bytes.is_empty() && bytes.len() <= crate::util::SVG_DATA_IMAGE_LIMIT;
        let data = usable.then(|| {
            format!(
                "data:text/plain;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&bytes)
            )
        });
        let (url, cors) = (self.data.url.clone(), self.data.cors);
        self.respond(resolved_url, Ok(Resource::SvgPicture(url, cors, data)));
    }
}

pub struct ImageHandler {
    /// acrender: the requests this response answers (see ImageKey)
    key: ImageKey,
    /// acrender: see NetHandler::opaque
    opaque: bool,
    /// acrender: what the image's document depends on if it is an SVG (see node/svg_image_css.rs)
    #[cfg(feature = "svg")]
    svg: crate::node::svg_image_css::SvgImageContext,
    /// acrender: the parsed SVGs of the document it loads for (see util::SvgCache; a cache of its own until
    /// `parsing_into`)
    #[cfg(feature = "svg")]
    svg_cache: crate::util::SvgCache,
}
impl ImageHandler {
    /// acrender: `url` is the image's URL (its fragment applies to an SVG); `cors`: the request's CORS mode
    /// (see ImageKey); `dark`: the document prefers a dark color scheme
    pub fn new(url: &Url, cors: &'static str, dark: bool) -> Self {
        #[cfg(not(feature = "svg"))]
        let _ = dark;
        Self {
            key: ImageKey::new(url.as_str(), cors),
            opaque: false,
            #[cfg(feature = "svg")]
            svg: crate::node::svg_image_css::SvgImageContext::new(url, dark),
            #[cfg(feature = "svg")]
            svg_cache: Default::default(),
        }
    }

    /// acrender: an SVG this loads is parsed into (and may be taken from) `cache`, its document's
    pub(crate) fn parsing_into(self, cache: &crate::util::SvgCache) -> Self {
        #[cfg(not(feature = "svg"))]
        let _ = cache;
        Self {
            #[cfg(feature = "svg")]
            svg_cache: cache.clone(),
            ..self
        }
    }

    /// acrender: the SVG source as this image's document means it, inflated if it is SVGZ (`None`: the
    /// bytes as they are), spending `svgz` (see util.rs SvgzBudget)
    #[cfg(feature = "svg")]
    fn svg_source(
        &self,
        bytes: &[u8],
        svgz: &crate::util::SvgzBudget,
    ) -> Result<Option<Vec<u8>>, usvg::Error> {
        let inflated = match bytes.starts_with(&[0x1f, 0x8b]) {
            true => Some(svgz.inflate(bytes)?),
            false => None,
        };
        let text = inflated.as_deref().unwrap_or(bytes);
        let prepared = std::str::from_utf8(text)
            .ok()
            .and_then(|text| self.svg.prepare(text))
            .map(String::into_bytes);
        Ok(prepared.or(inflated))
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
        let image_err = match decode_with_profile(&bytes) {
            Ok((image, icc)) => {
                let width = image.width();
                let height = image.height();
                let rgb = image.color().has_color();
                let raw_rgba8_data = image.into_rgba8().into_raw();
                // acrender: draw the pixels by their embedded colour profile (see image_color)
                let managed = icc
                    .filter(|_| rgb)
                    .and_then(|icc| crate::image_color::managed(&raw_rgba8_data, &icc));
                let raster = match managed {
                    None => RasterImageData::new(width, height, Arc::new(raw_rgba8_data)),
                    Some(managed) => {
                        let raster = RasterImageData::new(width, height, Arc::new(managed.srgb))
                            .with_display_p3(managed.display_p3.map(Arc::new));
                        if let Some(p3) = &raster.display_p3 {
                            crate::image_color::note_wide_raster(&raster.data, p3, width, height);
                        }
                        raster
                    }
                };
                return Ok(ImageData::Raster(raster));
            }
            Err(e) => e.to_string(),
        };

        #[cfg(feature = "svg")]
        let svg_err = {
            use crate::util::{SvgzBudget, parse_svg_image_within};
            let svgz = SvgzBudget::new();
            let parsed = self.svg_source(&bytes, &svgz).and_then(|prepared| {
                let source = prepared.as_deref().unwrap_or(&bytes);
                parse_svg_image_within(source, None, &self.svg_cache, &svgz)
            });
            match parsed {
                Ok(svg) => return Ok(ImageData::Svg(svg)),
                Err(e) => e.to_string(),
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

/// acrender: decodes a raster image and reads its embedded ICC profile, which the decoder only
/// gives before the pixels are taken; the allocation check is `ImageReader::decode`'s.
fn decode_with_profile(bytes: &[u8]) -> image::ImageResult<(image::DynamicImage, Option<Vec<u8>>)> {
    use image::ImageDecoder as _;
    let mut decoder = image::ImageReader::new(Cursor::new(bytes))
        .with_guessed_format()
        .expect("IO errors impossible with Cursor")
        .into_decoder()?;
    image::Limits::default().reserve(decoder.total_bytes())?;
    let icc = decoder.icc_profile().ok().flatten();
    Ok((image::DynamicImage::from_decoder(decoder)?, icc))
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
    use crate::{BaseDocument, DocumentConfig, qual_name};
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
    }
}

#[cfg(all(test, feature = "svg"))]
mod sprite_origin_tests {
    use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
    use crate::{BaseDocument, DocumentConfig, qual_name};
    use std::sync::{Arc, Mutex};

    const SPRITE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg"><symbol id="s" viewBox="0 0 8 8"><rect id="hidden-shape" width="8" height="8" fill="#123456"/></symbol></svg>"##;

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
        fn asked(&self) -> Vec<(String, &'static str)> {
            let asked = self.0.lock().unwrap();
            asked.iter().map(|(u, c, _)| (u.clone(), *c)).collect()
        }

        fn answer(&self, opaque: bool) {
            let (url, _, mut handler) = self.0.lock().unwrap().remove(0);
            if opaque {
                handler.opaque();
            }
            handler.bytes(url, Bytes::from_static(SPRITE.as_bytes()));
        }
    }

    fn document() -> (BaseDocument, Arc<Held>) {
        let net = Arc::new(Held::default());
        let document = BaseDocument::new(DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("https://page.example/".into()),
            ..Default::default()
        });
        (document, net)
    }

    fn inline_svg(
        document: &mut BaseDocument,
        href: &str,
    ) -> (crate::traits::node_id::NodeId, String) {
        let root = document.root_node().id;
        let mut mutator = document.mutate();
        let svg = mutator.create_element(qual_name!("svg", svg), vec![]);
        mutator.append_children(root, &[svg]);
        drop(mutator);
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 8 8"><use href="{href}"/></svg>"#
        );
        (svg, source)
    }

    fn loaded(
        href: &str,
        opaque: bool,
    ) -> (String, Vec<(String, &'static str)>, Arc<Held>, BaseDocument) {
        let (mut document, net) = document();
        let (svg, source) = inline_svg(&mut document, href);
        document.svg_with_sprites(svg, source.clone());
        let asked = net.asked();
        net.answer(opaque);
        document.handle_messages();
        let built = document.svg_with_sprites(svg, source);
        (built, asked, net, document)
    }

    #[test]
    fn a_sprite_is_fetched_as_a_cors_request_without_credentials_to_other_origins() {
        let (_, asked, ..) = loaded("https://other.example/sprite.svg#s", false);
        assert_eq!(
            asked,
            [("https://other.example/sprite.svg".to_owned(), "anonymous")]
        );
    }

    #[test]
    fn an_opaque_sprite_response_is_never_copied_into_the_page() {
        let (built, _, net, mut document) = loaded("https://other.example/sprite.svg#s", true);
        assert!(!built.contains("hidden-shape"), "{built}");
        assert!(!built.contains("#123456"), "{built}");
        let (svg, source) = inline_svg(&mut document, "https://other.example/sprite.svg#s");
        let again = document.svg_with_sprites(svg, source);
        assert!(!again.contains("#123456"), "{again}");
        assert!(
            net.asked().is_empty(),
            "a refused sprite is not fetched again on every rebuild"
        );
    }

    #[test]
    fn a_same_origin_or_cors_approved_sprite_is_copied_in() {
        let (same, ..) = loaded("/sprite.svg#s", false);
        assert!(same.contains("#123456"), "{same}");
        let (approved, ..) = loaded("https://other.example/sprite.svg#s", false);
        assert!(approved.contains("#123456"), "{approved}");
    }
}

#[cfg(all(test, feature = "svg"))]
mod svgz_limit_tests {
    use super::ImageHandler;
    use crate::traits::net::Bytes;
    use std::io::Write;

    const MIB: usize = 1 << 20;

    fn gzip(bytes: &[u8]) -> Vec<u8> {
        let mut encoder = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        encoder.write_all(bytes).unwrap();
        encoder.finish().unwrap()
    }

    fn svg_of(size: usize, fill: &str) -> Vec<u8> {
        let head = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8"><rect width="8" height="8" fill="{fill}"/>"#
        );
        let mut svg = head.into_bytes();
        svg.resize(size.saturating_sub(6).max(svg.len()), b' ');
        svg.extend_from_slice(b"</svg>");
        svg
    }

    fn data_url(bytes: &[u8]) -> String {
        let mut url = String::from("data:image/svg+xml,");
        for byte in bytes {
            url.push_str(&format!("%{byte:02X}"));
        }
        url
    }

    fn nesting(images: &[Vec<u8>]) -> Vec<u8> {
        let mut svg =
            String::from(r#"<svg xmlns="http://www.w3.org/2000/svg" width="8" height="8">"#);
        for (n, image) in images.iter().enumerate() {
            svg.push_str(&format!(
                r#"<image id="i{n}" width="8" height="8" href="{}"/>"#,
                data_url(image)
            ));
        }
        svg.push_str("</svg>");
        svg.into_bytes()
    }

    fn images_in(group: &usvg::Group) -> usize {
        group
            .children()
            .iter()
            .map(|node| match node {
                usvg::Node::Group(g) => images_in(g),
                usvg::Node::Image(_) => 1,
                _ => 0,
            })
            .sum()
    }

    fn handler() -> ImageHandler {
        ImageHandler::new(
            &url::Url::parse("https://page.example/a.svgz").unwrap(),
            "",
            false,
        )
    }

    #[test]
    fn a_small_svgz_image_still_decodes() {
        let small = gzip(&svg_of(4096, "#00ff00"));
        assert!(handler().parse(Bytes::from(small.clone())).is_ok());
        let nested =
            crate::util::parse_svg_image(&nesting(&[small]), None, &Default::default()).unwrap();
        assert_eq!(images_in(nested.tree.root()), 1);
    }

    #[test]
    fn an_svgz_image_that_inflates_past_the_limit_fails() {
        let bomb = gzip(&svg_of(40 * MIB, "#ff0000"));
        assert!(bomb.len() < MIB, "{} compressed bytes", bomb.len());
        assert!(handler().parse(Bytes::from(bomb.clone())).is_err());
        let options = usvg::Options::default();
        assert!(crate::node::SvgImageData::from_data(&bomb, &options).is_err());
    }

    #[test]
    fn a_nested_svgz_image_that_inflates_past_the_limit_is_left_out() {
        let bomb = gzip(&svg_of(40 * MIB, "#ff0000"));
        let outer = crate::util::parse_svg_image(
            &nesting(std::slice::from_ref(&bomb)),
            None,
            &Default::default(),
        )
        .unwrap();
        assert_eq!(images_in(outer.tree.root()), 0);
        let twice = gzip(&bomb);
        let outer =
            crate::util::parse_svg_image(&nesting(&[twice]), None, &Default::default()).unwrap();
        assert_eq!(
            images_in(outer.tree.root()),
            0,
            "gzip inside gzip is not inflated again"
        );
    }

    #[test]
    fn nested_svgz_images_share_one_inflation_budget_per_parse() {
        let parts: Vec<Vec<u8>> = ["#ff0000", "#00ff00", "#0000ff"]
            .iter()
            .map(|fill| gzip(&svg_of(12 * MIB, fill)))
            .collect();
        let outer =
            crate::util::parse_svg_image(&nesting(&parts), None, &Default::default()).unwrap();
        assert_eq!(
            images_in(outer.tree.root()),
            2,
            "36 MiB inflated in one parse is past the limit"
        );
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

    fn tree_of(origin: &str, srcs: &[&str]) -> Vec<Arc<usvg::Tree>> {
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
                    crate::node::ImageData::Svg(svg) => svg.tree.clone(),
                    other => panic!("not an SVG: {other:?}"),
                }
            })
            .collect()
    }

    #[test]
    fn documents_of_two_origins_do_not_share_a_parsed_svg() {
        let a = tree_of("https://a.example/", &["https://a.example/one.svg"]);
        let b = tree_of("https://b.example/", &["https://b.example/one.svg"]);
        assert!(
            !Arc::ptr_eq(&a[0], &b[0]),
            "the second parse found the first one's tree"
        );
    }

    #[test]
    fn one_document_parsing_the_same_svg_again_reuses_its_tree() {
        let trees = tree_of(
            "https://a.example/",
            &["https://a.example/one.svg", "https://a.example/two.svg"],
        );
        assert!(Arc::ptr_eq(&trees[0], &trees[1]));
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
        let handler = ImageHandler::new(
            &url::Url::parse("https://page.example/p3.png").unwrap(),
            "",
            false,
        );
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
    use crate::{BaseDocument, DocumentConfig, qual_name};
    use std::sync::{Arc, Mutex};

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

    fn page(
        image: &str,
    ) -> (
        BaseDocument,
        Arc<Held>,
        crate::traits::node_id::NodeId,
        String,
    ) {
        let net = Arc::new(Held::default());
        let mut document = BaseDocument::new(DocumentConfig {
            net_provider: Some(net.clone()),
            base_url: Some("https://page.example/dir/".into()),
            ..Default::default()
        });
        let root = document.root_node().id;
        let mut mutator = document.mutate();
        let svg = mutator.create_element(qual_name!("svg", svg), vec![]);
        mutator.append_children(root, &[svg]);
        drop(mutator);
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" viewBox="0 0 2 1">{image}</svg>"#
        );
        (document, net, svg, source)
    }

    fn pictures(source: &str) -> Vec<Vec<u8>> {
        fn walk(group: &usvg::Group, out: &mut Vec<Vec<u8>>) {
            for node in group.children() {
                match node {
                    usvg::Node::Group(g) => walk(g, out),
                    usvg::Node::Image(image) => match image.kind() {
                        usvg::ImageKind::PNG(bytes) => out.push(bytes.to_vec()),
                        _ => out.push(Vec::new()),
                    },
                    _ => {}
                }
            }
        }
        let svg =
            crate::util::parse_svg_image(source.as_bytes(), None, &Default::default()).unwrap();
        let mut out = Vec::new();
        walk(svg.tree.root(), &mut out);
        out
    }

    #[test]
    fn a_linked_picture_is_fetched_as_an_img_is_and_drawn_once_it_arrives() {
        let (mut document, net, svg, source) =
            page(r#"<image href="p3.png" width="2" height="1"/>"#);
        let first = document.svg_with_sprites(svg, source.clone());
        assert!(
            pictures(&first).is_empty(),
            "nothing is drawn before it loads"
        );
        assert_eq!(
            net.asked(),
            [("https://page.example/dir/p3.png".to_owned(), "")]
        );
        net.answer(Some(png()), false);
        document.handle_messages();
        let built = document.svg_with_sprites(svg, source);
        assert_eq!(
            pictures(&built),
            [png()],
            "the picture's own bytes are drawn"
        );
        assert!(
            net.asked().is_empty(),
            "a loaded picture is not fetched again"
        );
    }

    #[test]
    fn another_origins_picture_is_drawn_without_cors_unless_crossorigin_asks_for_it() {
        let (mut document, net, svg, source) = page(
            r#"<image xlink:href="https://cdn.example/a.png" width="2" height="1"/><image crossorigin="anonymous" href="https://cdn.example/b.png" width="2" height="1"/>"#,
        );
        document.svg_with_sprites(svg, source.clone());
        assert_eq!(
            net.asked(),
            [
                ("https://cdn.example/a.png".to_owned(), ""),
                ("https://cdn.example/b.png".to_owned(), "anonymous"),
            ]
        );
        net.answer(Some(png()), true);
        net.answer(Some(png()), false);
        document.handle_messages();
        let built = document.svg_with_sprites(svg, source);
        assert_eq!(
            pictures(&built).len(),
            2,
            "an opaque picture is drawn, as an <img> draws it: {built}"
        );
    }

    #[test]
    fn a_picture_that_fails_draws_nothing_and_is_not_fetched_again() {
        let (mut document, net, svg, source) =
            page(r#"<image href="/gone.png" width="2" height="1"/>"#);
        document.svg_with_sprites(svg, source.clone());
        net.answer(None, false);
        document.handle_messages();
        let built = document.svg_with_sprites(svg, source);
        assert!(pictures(&built).is_empty(), "{built}");
        assert!(net.asked().is_empty());
    }

    fn kinds(source: &str) -> Vec<&'static str> {
        fn walk(group: &usvg::Group, out: &mut Vec<&'static str>) {
            for node in group.children() {
                match node {
                    usvg::Node::Group(g) => walk(g, out),
                    usvg::Node::Image(image) => out.push(match image.kind() {
                        usvg::ImageKind::JPEG(_) => "jpeg",
                        usvg::ImageKind::PNG(_) => "png",
                        usvg::ImageKind::GIF(_) => "gif",
                        usvg::ImageKind::WEBP(_) => "webp",
                        usvg::ImageKind::SVG(_) => "svg",
                    }),
                    _ => {}
                }
            }
        }
        let svg =
            crate::util::parse_svg_image(source.as_bytes(), None, &Default::default()).unwrap();
        let mut out = Vec::new();
        walk(svg.tree.root(), &mut out);
        out
    }

    #[test]
    fn a_linked_jpeg_or_svg_picture_is_drawn_as_what_its_bytes_are() {
        let (mut document, net, svg, source) = page(
            r#"<image href="photo.jpg" width="2" height="1"/><image href="logo.svg" width="2" height="1"/>"#,
        );
        document.svg_with_sprites(svg, source.clone());
        let jpeg = [
            0xFF, 0xD8, 0xFF, 0xC0, 0x00, 0x11, 0x08, 0x00, 0x01, 0x00, 0x02, 0x03, 0x01, 0x22,
            0x00, 0x02, 0x11, 0x01, 0x03, 0x11, 0x01, 0xFF, 0xD9,
        ];
        let logo = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"><rect width="2" height="1" fill="lime"/></svg>"#;
        net.answer(Some(jpeg.to_vec()), false);
        net.answer(Some(logo.to_vec()), false);
        document.handle_messages();
        let built = document.svg_with_sprites(svg, source);
        assert_eq!(kinds(&built), ["jpeg", "svg"], "{built}");
    }

    #[test]
    fn data_and_fragment_links_are_not_fetched() {
        let (mut document, net, svg, source) = page(
            r##"<image href="#nothing" width="2" height="1"/><image href="data:image/png;base64,AAAA" width="2" height="1"/>"##,
        );
        document.svg_with_sprites(svg, source);
        assert!(net.asked().is_empty(), "{:?}", net.asked());
    }
}
