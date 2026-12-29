use crate::node::{Node, NodeData};
use color::{AlphaColor, Srgb};

pub type Color = AlphaColor<Srgb>;

#[cfg(feature = "svg")]
use std::sync::Arc;

/// acrender: the most SVG images a document's cache holds; it is cleared when it grows past this
#[cfg(feature = "svg")]
const SVG_CACHE_LIMIT: usize = 512;

/// acrender: the most bytes they may take, roughly; the same goes for that
#[cfg(feature = "svg")]
const SVG_CACHE_BYTES: usize = 64 << 20;

/// acrender: a document's SVG images (BaseDocument::svg_cache) by their source and the fragment they are
/// shown with, so that the same icon in many places is one document. It is never
/// shared between documents: a process-wide cache let one origin time a parse and learn whether another
/// had parsed the same SVG. An ImageHandler made without the document's cache parses into one of its own.
#[cfg(feature = "svg")]
#[derive(Clone, Default)]
pub(crate) struct SvgCache(Arc<std::sync::Mutex<SvgEntries>>);

/// The source and the fragment of an image. The text is the one the image has, not another one
#[cfg(feature = "svg")]
type SvgKey = (Arc<str>, Option<Box<str>>);

#[cfg(feature = "svg")]
#[derive(Default)]
struct SvgEntries {
    /// the images and their estimated bytes
    images: std::collections::HashMap<SvgKey, (crate::node::SvgImageData, usize)>,
    /// all of those
    bytes: usize,
}

#[cfg(feature = "svg")]
impl SvgCache {
    fn get(&self, key: &SvgKey) -> Option<crate::node::SvgImageData> {
        let cache = self.0.lock().ok()?;
        cache.images.get(key).map(|(svg, _)| svg.clone())
    }

    fn insert(&self, key: SvgKey, svg: &crate::node::SvgImageData) {
        if let Ok(mut cache) = self.0.lock() {
            let bytes = svg.as_document().map_or(0, |document| document.bytes());
            if cache.images.len() >= SVG_CACHE_LIMIT || cache.bytes + bytes > SVG_CACHE_BYTES {
                *cache = SvgEntries::default();
            }
            let before = cache.images.insert(key, (svg.clone(), bytes));
            cache.bytes = cache.bytes + bytes - before.map_or(0, |(_, bytes)| bytes);
        }
    }

    /// entries and their estimated bytes (source text and document)
    pub(crate) fn stats(&self) -> (usize, usize) {
        self.0.lock().map_or((0, 0), |c| (c.images.len(), c.bytes))
    }
}

/// acrender: what the SVG images of a document are read with
#[cfg(feature = "svg")]
#[derive(Clone, Default)]
pub(crate) struct SvgImages {
    pub(crate) cache: SvgCache,
    /// what is left to inflate, when the document is an SVG image itself
    pub(crate) svgz: Option<SvgzBudget>,
    /// how deep the document is in others
    pub(crate) depth: usize,
    /// the language of what does not say one
    pub(crate) lang: Option<String>,
}

#[cfg(feature = "svg")]
impl SvgImages {
    /// The image whose source is `text`, shown as `fragment` of its URL says
    pub(crate) fn open(
        &self,
        text: &str,
        fragment: Option<&str>,
        svgz: &SvgzBudget,
    ) -> Result<crate::node::SvgImageData, String> {
        let text: Arc<str> = text.into();
        let key = (
            text.clone(),
            fragment.filter(|f| !f.is_empty()).map(Into::into),
        );
        if let Some(known) = self.cache.get(&key) {
            return Ok(known);
        }
        let document = crate::svg::SvgDocument::open(text, fragment, self, svgz)?;
        let image = crate::node::SvgImageData::of_document(document);
        self.cache.insert(key, &image);
        Ok(image)
    }
}

#[cfg(feature = "svg")]
impl crate::BaseDocument {
    pub(crate) fn svg_images(&self) -> SvgImages {
        SvgImages {
            cache: self.svg_cache.clone(),
            svgz: self.svgz.clone(),
            depth: self.subdocument_depth,
            lang: self.nodes.default_lang.clone(),
        }
    }
}

/// acrender: without SVG support there is nothing to read them with
#[cfg(not(feature = "svg"))]
#[derive(Clone, Default)]
pub(crate) struct SvgImages;

#[cfg(not(feature = "svg"))]
impl crate::BaseDocument {
    pub(crate) fn svg_images(&self) -> SvgImages {
        SvgImages
    }
}

/// acrender: without SVG support there is nothing to cache
#[cfg(not(feature = "svg"))]
#[derive(Clone, Debug, Default)]
pub(crate) struct SvgCache;

#[cfg(not(feature = "svg"))]
impl SvgCache {
    pub(crate) fn stats(&self) -> (usize, usize) {
        (0, 0)
    }
}

#[cfg(feature = "svg")]
impl std::fmt::Debug for SvgCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SvgCache({} entries)", self.stats().0)
    }
}

/// Which kind of CSS image layer list (`background-image`, `mask-image` or, of one image,
/// `border-image-source` and `shape-outside`) to
/// flush from style to dedicated storage on the node.
#[derive(Clone, Copy, Debug)]
pub enum ImageLayerKind {
    Background,
    Mask,
    Border,
    /// (the background of the element's first line)
    FirstLine,
    /// (that of `shape-outside`)
    Shape,
}

impl ImageLayerKind {
    pub fn image_type(self, idx: usize) -> ImageType {
        match self {
            Self::Background => ImageType::Background(idx),
            Self::Mask => ImageType::Mask(idx),
            Self::Border => ImageType::Border(idx),
            Self::FirstLine => ImageType::FirstLine(idx),
            Self::Shape => ImageType::Shape(idx),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ImageType {
    Image,
    Background(usize),
    Mask(usize),
    Border(usize),
    FirstLine(usize),
    Shape(usize),
    /// (the one that `content` replaces what is in the element with)
    Content,
}

/// A point
#[derive(Clone, Debug, Copy, Eq, PartialEq)]
pub struct Point<T> {
    /// The x coordinate
    pub x: T,
    /// The y coordinate
    pub y: T,
}

impl Point<f64> {
    pub const ZERO: Self = Point { x: 0.0, y: 0.0 };
}

// Debug print an RcDom
pub fn walk_tree(indent: usize, node: &Node) {
    // Skip all-whitespace text nodes entirely
    if let NodeData::Text(data) = &node.data {
        if data.content.chars().all(|c| c.is_ascii_whitespace()) {
            return;
        }
    }

    print!("{}", " ".repeat(indent));
    let id = node.id;
    match &node.data {
        NodeData::Document(_) => println!("#Document {id}"),

        NodeData::Text(data) => {
            if data.content.chars().all(|c| c.is_ascii_whitespace()) {
                println!("{id} #text: <whitespace>");
            } else {
                let content = data.content.trim();
                if content.len() > 10 {
                    println!(
                        "#text {id}: {}...",
                        content
                            .split_at(content.char_indices().take(10).last().unwrap().0)
                            .0
                            .escape_default()
                    )
                } else {
                    println!("#text {id}: {}", data.content.trim().escape_default())
                }
            }
        }

        NodeData::Comment { .. } => println!("<!-- COMMENT {id} -->"),

        NodeData::AnonymousBlock(_) => println!("{id} AnonymousBlock"),

        NodeData::Element(data) => {
            print!("<{} {id}", data.name.local);
            for attr in data.attrs.iter() {
                print!(" {}=\"{}\"", attr.name.local, attr.value);
            }
            if !node.children.is_empty() {
                println!(">");
            } else {
                println!("/>");
            }
        } // NodeData::Doctype {
          //     ref name,
          //     ref public_id,
          //     ref system_id,
          // } => println!("<!DOCTYPE {} \"{}\" \"{}\">", name, public_id, system_id),
          // NodeData::ProcessingInstruction { .. } => unreachable!(),
    }

    if !node.children.is_empty() {
        for child_id in node.children.iter() {
            walk_tree(indent + 2, node.with(*child_id));
        }

        if let NodeData::Element(data) = &node.data {
            println!("{}</{}>", " ".repeat(indent), data.name.local);
        }
    }
}

/// acrender: the largest decoded `data:` image an SVG may embed
#[cfg(feature = "svg")]
pub(crate) const SVG_DATA_IMAGE_LIMIT: usize = 32 << 20;

/// acrender: the most SVG text one parse may inflate from gzip (SVGZ): the image's own source and every
/// nested `data:` SVGZ image in it, together. SVG_DATA_IMAGE_LIMIT counts compressed bytes and gzip
/// inflates up to about 1000:1, so a few MB of SVGZ (or many small nested ones) became GBs. The same
/// 32 MiB as a `data:` image: far more SVG text than any real image has.
#[cfg(feature = "svg")]
pub(crate) const SVGZ_INFLATED_LIMIT: usize = SVG_DATA_IMAGE_LIMIT;

#[cfg(feature = "svg")]
const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];

/// acrender: how many times its size a gzip may inflate to, past what any small one may. SVG text is a tenth of its
/// size or so as gzip; one written to be large is a thousandth, and pages can have many of those
#[cfg(feature = "svg")]
const SVGZ_RATIO: usize = 100;
#[cfg(feature = "svg")]
const SVGZ_SMALL: usize = 1 << 20;

/// acrender: what is left of one parse's SVGZ_INFLATED_LIMIT. Every gzip acdom inflates goes through
/// `inflate`, a bounded reader that stops one byte past what is left, so the output is never allocated
/// in full first.
#[cfg(feature = "svg")]
#[derive(Clone, Debug)]
pub(crate) struct SvgzBudget(Arc<std::sync::atomic::AtomicUsize>);

#[cfg(feature = "svg")]
impl SvgzBudget {
    pub(crate) fn new() -> Self {
        Self(Arc::new(std::sync::atomic::AtomicUsize::new(
            SVGZ_INFLATED_LIMIT,
        )))
    }

    /// The inflated `gzip`, spent from the budget; an error past what is left (which spends the rest, so
    /// a parse inflates at most the limit however many nested images try), or when the output is itself
    /// gzip
    pub(crate) fn inflate(&self, gzip: &[u8]) -> Result<Vec<u8>, String> {
        use std::io::Read;
        use std::sync::atomic::Ordering;
        let whole = self.0.swap(0, Ordering::AcqRel);
        let left = whole.min(gzip.len().saturating_mul(SVGZ_RATIO) + SVGZ_SMALL);
        let mut out = Vec::with_capacity(gzip.len().saturating_mul(4).min(left));
        let read = flate2::read::GzDecoder::new(gzip)
            .take(left as u64 + 1)
            .read_to_end(&mut out);
        self.0
            .fetch_add(whole - out.len().min(left), Ordering::AcqRel);
        read.map_err(|error| format!("malformed gzip: {error}"))?;
        if out.len() > left {
            let error = format!("SVGZ not decoded: it inflates past {left} bytes, the most it may");
            log::warn!("{error}");
            return Err(error);
        }
        if out.starts_with(&GZIP_MAGIC) {
            return Err("gzip in gzip".to_owned());
        }
        Ok(out)
    }
}

/// Text of `size` bytes that is nothing in XML and gets some forty times smaller as gzip
#[cfg(all(test, feature = "svg"))]
pub(crate) fn filler(size: usize) -> String {
    let mut state = 1u32;
    let mut out = String::with_capacity(size + 200);
    while out.len() < size {
        state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        out.push_str(&format!("{:<200}", state >> 8));
    }
    out.truncate(size);
    out
}

pub trait ToColorColor {
    /// Converts a color into the `AlphaColor<Srgb>` type from the `color` crate
    fn as_color_color(&self) -> Color;
}
impl ToColorColor for acss::values::color::AbsoluteColor {
    fn as_color_color(&self) -> Color {
        Color::new(self.to_srgb())
    }
}

/// Creates an markup5ever::QualName.
/// Given a local name and an optional namespace
#[macro_export]
macro_rules! qual_name {
    ($local:tt $(, $ns:ident)?) => {
        $crate::QualName {
            prefix: None,
            ns: $crate::ns!($($ns)?),
            local: $crate::local_name!($local),
        }
    };
}
