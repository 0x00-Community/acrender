use crate::node::{Node, NodeData};
use color::{AlphaColor, Srgb};

pub type Color = AlphaColor<Srgb>;

#[cfg(feature = "svg")]
use std::sync::{Arc, LazyLock};
#[cfg(feature = "svg")]
use usvg::fontdb;
#[cfg(feature = "svg")]
pub(crate) static FONT_DB: LazyLock<Arc<fontdb::Database>> = LazyLock::new(|| {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    // acrender: fontdb's generic families default to Windows fonts ("Courier New" ...); when those are not
    // installed usvg drops the whole <text> ("No match for Geist Mono, ui-monospace, monospace").
    // Use the families fontconfig picks (via fontique, as for HTML text).
    use parley::fontique::{Collection, CollectionOptions, GenericFamily};
    let mut collection = Collection::new(CollectionOptions {
        shared: false,
        system_fonts: true,
    });
    let mut name = |g| {
        let id = collection.generic_families(g).next()?;
        collection.family_name(id).map(str::to_owned)
    };
    if let Some(f) = name(GenericFamily::Monospace) {
        db.set_monospace_family(f);
    }
    if let Some(f) = name(GenericFamily::SansSerif) {
        db.set_sans_serif_family(f);
    }
    if let Some(f) = name(GenericFamily::Serif) {
        db.set_serif_family(f);
    }
    if let Some(f) = name(GenericFamily::Cursive) {
        db.set_cursive_family(f);
    }
    if let Some(f) = name(GenericFamily::Fantasy) {
        db.set_fantasy_family(f);
    }
    Arc::new(db)
});

/// acrender: parsed SVGs by source text, one cache per document (BaseDocument::svg_cache). An inline <svg>
/// is re-serialized and re-parsed on every style change in its subtree (an animated Dopa face: every
/// frame); the same source parses to the same tree, so reuse it. Bounded: cleared when it grows past
/// this many entries.
#[cfg(feature = "svg")]
const SVG_CACHE_LIMIT: usize = 512;

/// acrender: SVG source (+ font database identity) -> parsed SVG and its estimated bytes. It is never
/// shared between documents: a process-wide cache let one origin time a parse and learn whether another
/// had parsed the same SVG. An ImageHandler made without the document's cache parses into one of its own.
#[cfg(feature = "svg")]
#[derive(Clone, Default)]
pub(crate) struct SvgCache(Arc<std::sync::Mutex<SvgEntries>>);

/// SVG source (+ font database identity) -> parsed SVG and its estimated bytes
#[cfg(feature = "svg")]
type SvgEntries = std::collections::HashMap<Vec<u8>, (crate::node::SvgImageData, usize)>;

#[cfg(feature = "svg")]
impl SvgCache {
    fn get(&self, key: &[u8]) -> Option<crate::node::SvgImageData> {
        let cache = self.0.lock().ok()?;
        cache.get(key).map(|(svg, _)| svg.clone())
    }

    fn insert(&self, key: Vec<u8>, svg: &crate::node::SvgImageData) {
        if let Ok(mut cache) = self.0.lock() {
            if cache.len() >= SVG_CACHE_LIMIT {
                cache.clear();
            }
            cache.insert(key, (svg.clone(), svg_bytes(svg)));
        }
    }

    /// entries and their estimated bytes (source text + parsed tree, see svg_bytes)
    pub(crate) fn stats(&self) -> (usize, usize) {
        self.0.lock().map_or((0, 0), |c| {
            (c.len(), c.iter().map(|(k, (_, b))| k.len() + b).sum())
        })
    }
}

/// acrender: what the SVG images of a document are read with
#[cfg(feature = "svg")]
#[derive(Clone, Default)]
pub(crate) struct SvgImages {
    pub(crate) cache: SvgCache,
    /// they are documents of their own ([`crate::svg::SvgDocument`]), not usvg trees
    pub(crate) native: bool,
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
        let mut key = b"document\0".to_vec();
        key.extend(fragment.unwrap_or_default().bytes());
        key.push(0);
        key.extend(text.bytes());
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
            native: self.svg_native,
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

/// Which kind of CSS image layer list (`background-image` or `mask-image`) to
/// flush from style to dedicated storage on the node.
#[derive(Clone, Copy, Debug)]
pub enum ImageLayerKind {
    Background,
    Mask,
}

impl ImageLayerKind {
    pub fn image_type(self, idx: usize) -> ImageType {
        match self {
            Self::Background => ImageType::Background(idx),
            Self::Mask => ImageType::Mask(idx),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub enum ImageType {
    Image,
    Background(usize),
    Mask(usize),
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

/// Parse an SVG image.
/// acrender: fonts: the document's database for SVG `<text>` (see BaseDocument::svg_fonts); None: the system one
/// acrender: cache: the parsing document's (see SvgCache)
#[cfg(feature = "svg")]
pub(crate) fn parse_svg_image(
    source: &[u8],
    fonts: Option<Arc<fontdb::Database>>,
    cache: &SvgCache,
) -> Result<crate::node::SvgImageData, usvg::Error> {
    parse_svg_image_within(source, fonts, cache, &SvgzBudget::new())
}

/// acrender: parse_svg_image for an image some of whose SVGZ budget is spent already (see SvgzBudget)
#[cfg(feature = "svg")]
pub(crate) fn parse_svg_image_within(
    source: &[u8],
    fonts: Option<Arc<fontdb::Database>>,
    cache: &SvgCache,
    budget: &SvgzBudget,
) -> Result<crate::node::SvgImageData, usvg::Error> {
    // acrender: simple SVGs skip usvg (see simple_svg.rs); their root-only "shell" goes through the cache too
    let simple = std::str::from_utf8(source).ok().and_then(|text| {
        crate::node::SvgImageData::simple(text, |s| {
            parse_svg_with_within(s, fonts.clone(), cache, budget)
        })
    });
    // acrender: ACRENDER_SVG_PATH=1 prints which path each inline SVG took (to check what stays on usvg)
    if std::env::var_os("ACRENDER_SVG_PATH").is_some() {
        let head = String::from_utf8_lossy(&source[..source.len().min(120)]);
        eprintln!(
            "acrender svg path: {} {} bytes {head}",
            if simple.is_some() { "simple" } else { "usvg" },
            source.len()
        );
    }
    match simple {
        Some(svg) => Ok(svg),
        None => parse_svg_with_within(source, fonts, cache, budget),
    }
}

/// acrender: rough size of a parsed SVG: nodes and path points of the usvg tree, simple-SVG ops
#[cfg(feature = "svg")]
fn svg_bytes(svg: &crate::node::SvgImageData) -> usize {
    fn group(g: &usvg::Group) -> usize {
        g.children()
            .iter()
            .map(|n| match n {
                usvg::Node::Group(g) => 256 + group(g),
                usvg::Node::Path(p) => 256 + p.data().points().len() * 8 + p.data().verbs().len(),
                usvg::Node::Image(_) | usvg::Node::Text(_) => 1024,
            })
            .sum()
    }
    let document = svg.document.as_ref().map_or(0, |d| d.bytes());
    document + group(svg.tree.root()) + svg.simple.as_ref().map_or(0, |s| s.ops.len() * 128)
}

/// usvg parse, cached by source text in `cache` (see SvgCache)
/// acrender: usvg only needs fonts for <text>. An SVG without text gets an empty database; with text, the
/// document's (fonts) or else FONT_DB, which loads every system font file (~70 ms of CPU and the reads
/// of a few hundred files on a cold start). The cache key says which database the tree was made with.
#[cfg(feature = "svg")]
pub(crate) fn parse_svg_with(
    source: &[u8],
    fonts: Option<Arc<fontdb::Database>>,
    cache: &SvgCache,
) -> Result<crate::node::SvgImageData, usvg::Error> {
    parse_svg_with_within(source, fonts, cache, &SvgzBudget::new())
}

/// acrender: parse_svg_with drawing SVGZ inflation (the source's own and its nested images') from `budget`
#[cfg(feature = "svg")]
fn parse_svg_with_within(
    source: &[u8],
    fonts: Option<Arc<fontdb::Database>>,
    cache: &SvgCache,
    budget: &SvgzBudget,
) -> Result<crate::node::SvgImageData, usvg::Error> {
    let text = has_text_element(source);
    let mut key = source.to_vec();
    if let Some(db) = fonts.as_ref().filter(|_| text) {
        key.extend(b"\0fonts:");
        key.extend((Arc::as_ptr(db) as usize).to_le_bytes());
        key.extend(db.len().to_le_bytes());
    }
    // ACRENDER_SVG_CACHE=0: no cache (A/B for memory growth)
    let enabled = std::env::var_os("ACRENDER_SVG_CACHE").is_none_or(|v| v != "0");
    if let Some(hit) = enabled.then(|| cache.get(&key)).flatten() {
        return Ok(hit);
    }
    let fontdb = match (text, fonts) {
        (false, _) => Arc::new(fontdb::Database::new()),
        (true, Some(db)) => db,
        (true, None) => Arc::clone(&*FONT_DB),
    };
    let options = image_svg_options(fontdb, budget.clone());
    let inflated;
    let data = match source.starts_with(&GZIP_MAGIC) {
        true => {
            inflated = budget.inflate(source)?;
            inflated.as_slice()
        }
        false => source,
    };
    let parsed = crate::node::SvgImageData::from_data(data, &options)?;
    if enabled {
        cache.insert(key, &parsed);
    }
    Ok(parsed)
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

/// acrender: what is left of one parse's SVGZ_INFLATED_LIMIT. Every gzip acdom inflates goes through
/// `inflate`, a bounded reader that stops one byte past what is left, so the output is never allocated
/// in full first. usvg's own decompress_svgz has no bound: it is never handed gzip (see image_svg_options).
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
    /// gzip (usvg would inflate that again, unbounded)
    pub(crate) fn inflate(&self, gzip: &[u8]) -> Result<Vec<u8>, usvg::Error> {
        use std::io::Read;
        use std::sync::atomic::Ordering;
        let left = self.0.swap(0, Ordering::AcqRel);
        let mut out = Vec::with_capacity(gzip.len().saturating_mul(4).min(left));
        let read = flate2::read::GzDecoder::new(gzip)
            .take(left as u64 + 1)
            .read_to_end(&mut out);
        self.0
            .fetch_add(left - out.len().min(left), Ordering::AcqRel);
        read.map_err(|_| usvg::Error::MalformedGZip)?;
        if out.len() > left {
            log::warn!(
                "SVGZ not decoded: it inflates past the {SVGZ_INFLATED_LIMIT} bytes one SVG may inflate"
            );
            return Err(usvg::Error::MalformedGZip);
        }
        if out.starts_with(&GZIP_MAGIC) {
            return Err(usvg::Error::MalformedGZip);
        }
        Ok(out)
    }
}

/// acrender: options for every SVG acdom parses. An SVG is page content: it loads nothing from outside its
/// own source. usvg's default string resolver reads any path an `<image>` or `<feImage>` names with
/// std::fs::read (relative to the working directory), so string hrefs are refused, `data:` images are
/// decoded only up to SVG_DATA_IMAGE_LIMIT, and there is no resources directory. A gzip `data:` image (a
/// nested SVGZ, at any depth: usvg hands nested SVGs this same resolver) is inflated here from `svgz`, the
/// parse's budget, before usvg sees it.
#[cfg(feature = "svg")]
pub(crate) fn image_svg_options(
    fontdb: Arc<fontdb::Database>,
    svgz: SvgzBudget,
) -> usvg::Options<'static> {
    let decode = usvg::ImageHrefResolver::default_data_resolver();
    usvg::Options {
        fontdb,
        resources_dir: None,
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(move |mime, data, options| {
                if data.len() > SVG_DATA_IMAGE_LIMIT {
                    return None;
                }
                let data = match data.starts_with(&GZIP_MAGIC) {
                    true => Arc::new(svgz.inflate(&data).ok()?),
                    false => data,
                };
                decode(mime, data, options)
            }),
            resolve_string: Box::new(|_, _| None),
        },
        ..Default::default()
    }
}

/// acrender: `font` (a font file or collection, as fontdb takes it) as SVG `<text>` may use it: without an `SVG `
/// table. usvg (0.50, text/cache.rs) parses a glyph's SVG document with usvg::Options::default(), whose resolver
/// reads any file an `<image>` names and which inflates SVGZ without bound, and it has no hook to change those
/// options. A page's @font-face or FontFace font is page content, so its SVG glyphs are never handed to usvg: the
/// `SVG ` record is taken out of each face's table directory. The table's bytes stay, unreferenced, and every
/// other record keeps its offset (offsets count from the start of the file). Such a face draws its outline
/// glyphs, as HTML text does (it paints no SVG glyphs either); a font whose glyphs are only in its SVG table
/// draws what its outline tables hold for them (OpenType requires glyf or CFF beside SVG), often nothing.
/// `None` when the bytes are not a font file whose table directories [`table_directories`] can read, or when a
/// directory of the result still lists an `SVG ` table: that font is left out.
#[cfg(feature = "svg")]
pub(crate) fn without_svg_glyphs(font: &[u8]) -> Option<std::borrow::Cow<'_, [u8]>> {
    const SVG: &[u8] = b"SVG ";
    let mut edited: Option<Vec<u8>> = None;
    for (directory, end) in table_directories(font)? {
        let records = directory + 12;
        let kept: Vec<&[u8; 16]> = font[records..end]
            .as_chunks::<16>()
            .0
            .iter()
            .filter(|record| &record[..4] != SVG)
            .collect();
        if kept.len() == (end - records) / 16 {
            continue;
        }
        let out = edited.get_or_insert_with(|| font.to_vec());
        let count = kept.len() as u16;
        let selector = if count == 0 {
            0
        } else {
            15 - count.leading_zeros() as u16
        };
        let range = if count == 0 { 0 } else { 16u16 << selector };
        out[directory + 4..directory + 6].copy_from_slice(&count.to_be_bytes());
        out[directory + 6..directory + 8].copy_from_slice(&range.to_be_bytes());
        out[directory + 8..directory + 10].copy_from_slice(&selector.to_be_bytes());
        out[directory + 10..directory + 12].copy_from_slice(&(count * 16 - range).to_be_bytes());
        out[records..end].fill(0);
        for (n, record) in kept.iter().enumerate() {
            out[records + 16 * n..records + 16 * (n + 1)].copy_from_slice(*record);
        }
    }
    let out = edited.map_or(std::borrow::Cow::Borrowed(font), std::borrow::Cow::Owned);
    let lists_svg = |&(directory, end): &(usize, usize)| {
        out[directory + 12..end]
            .as_chunks::<16>()
            .0
            .iter()
            .any(|record| &record[..4] == SVG)
    };
    if table_directories(&out)?.iter().any(lists_svg) {
        return None;
    }
    Some(out)
}

/// acrender: the table directories of `font` (a font file or collection) as the range of each one's header and
/// records, sorted. `None` when the bytes are not a font file or collection, when a directory runs past the end,
/// counts more than 4095 tables (its searchRange, 16 times the largest power of two not above that count, is a
/// u16), or shares bytes with another directory or with the collection's header: editing one directory would
/// then change another, or which directories there are.
#[cfg(feature = "svg")]
fn table_directories(font: &[u8]) -> Option<Vec<(usize, usize)>> {
    let u16_at = |at: usize| {
        Some(u16::from_be_bytes(
            font.get(at..at.checked_add(2)?)?.try_into().ok()?,
        ))
    };
    let u32_at = |at: usize| {
        Some(u32::from_be_bytes(
            font.get(at..at.checked_add(4)?)?.try_into().ok()?,
        ))
    };
    let (header, starts) = match font.get(..4)? {
        b"ttcf" => {
            let count = usize::try_from(u32_at(8)?).ok()?;
            let header = count.checked_mul(4)?.checked_add(12)?;
            if header > font.len() {
                return None;
            }
            let starts = (0..count)
                .map(|n| usize::try_from(u32_at(12 + 4 * n)?).ok())
                .collect::<Option<Vec<usize>>>()?;
            (header, starts)
        }
        [0, 1, 0, 0] | b"OTTO" | b"true" | b"typ1" => (0, vec![0]),
        _ => return None,
    };
    let mut directories = starts
        .into_iter()
        .map(|start| {
            let tables = u16_at(start.checked_add(4)?)?;
            if tables > 4095 {
                return None;
            }
            let end = start
                .checked_add(12)?
                .checked_add(16 * usize::from(tables))?;
            (end <= font.len()).then_some((start, end))
        })
        .collect::<Option<Vec<(usize, usize)>>>()?;
    directories.sort_unstable();
    directories.dedup();
    let mut taken = header;
    for &(start, end) in &directories {
        if start < taken {
            return None;
        }
        taken = end;
    }
    Some(directories)
}

/// acrender: whether an SVG source has a `<text>` (also `<svg:text>`) element
#[cfg(feature = "svg")]
pub(crate) fn has_text_element(source: &[u8]) -> bool {
    source
        .windows(4)
        .enumerate()
        .filter(|(_, w)| *w == b"text")
        .any(|(i, _)| {
            let before = i.checked_sub(1).map(|j| source[j]);
            let after = source.get(i + 4).copied();
            matches!(before, Some(b'<' | b':'))
                && after.is_none_or(|c| c.is_ascii_whitespace() || c == b'>' || c == b'/')
        })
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

#[cfg(all(test, feature = "svg"))]
mod svg_tests {
    use super::parse_svg_image;

    #[test]
    fn svg_without_xmlns_parses() {
        let src = br#"<svg viewBox="0 0 24 24"><path d="M0 0h24v24H0z"/></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        // acrender: a simple SVG keeps its drawing commands in `simple`, not in the usvg tree
        assert!(svg.simple.is_some() || !svg.tree.root().children().is_empty());
    }

    #[test]
    fn missing_height_is_computed_from_width_and_viewbox_ratio() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 100 100" width="200"><rect width="100%" height="100%" fill="green"/></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        assert_eq!(svg.intrinsic_width(), Some(200.0));
        assert_eq!(svg.intrinsic_height(), None);
        assert_eq!(svg.viewbox_aspect_ratio(), Some(1.0));
        assert_eq!(svg.tree.size().width(), 200.0);
        assert_eq!(svg.intrinsic_size(), (200.0, 200.0));
    }

    #[test]
    fn viewbox_only_has_no_intrinsic_dimensions() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 485 58"></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        assert_eq!(svg.intrinsic_width(), None);
        assert_eq!(svg.intrinsic_height(), None);
        // The aspect ratio is still available from the viewBox.
        assert!((svg.aspect_ratio() - (485.0 / 58.0)).abs() < 1e-3);
    }

    #[test]
    fn absolute_dimensions_are_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24" height="16" viewBox="0 0 48 32"></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        assert_eq!(svg.intrinsic_width(), Some(24.0));
        assert_eq!(svg.intrinsic_height(), Some(16.0));
    }

    #[test]
    fn percentage_dimensions_are_not_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="100%" height="50%" viewBox="0 0 200 100"></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        assert_eq!(svg.intrinsic_width(), None);
        assert_eq!(svg.intrinsic_height(), None);
    }

    #[test]
    fn unit_lengths_are_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="24px" height="1.5em" viewBox="0 0 48 32"></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        assert!(svg.intrinsic_width().is_some());
        assert!(svg.intrinsic_height().is_some());
    }

    #[test]
    fn clip_path_and_mask_cycles_parse_without_overflowing_the_stack() {
        // acrender: WPT css-masking/clip-path-svg-content/clip-path-recursion-001.svg; usvg 0.48 recursed
        // through clip0 -> clip -> clip2 -> clip0 until the stack overflowed and the runtime aborted
        let src = br##"<svg xmlns="http://www.w3.org/2000/svg"><defs>
            <clipPath id="clip0"><rect width="1" height="1" clip-path="url(#clip)"/></clipPath>
            <clipPath id="clip2"><rect width="100" height="100" clip-path="url(#clip0)"/></clipPath>
            <clipPath id="clip"><rect width="1" height="1" clip-path="url(#clip2)"/></clipPath>
            <mask id="mask1" x="0" y="0" width="1" height="1" maskContentUnits="objectBoundingBox">
            <rect width="1" height="1" clip-path="url(#clip)"/></mask></defs>
            <circle r="500" mask="url(#mask1)"/></svg>"##;
        assert!(super::parse_svg_with(src, None, &Default::default()).is_ok());
    }

    #[test]
    fn non_numeric_dimensions_are_not_intrinsic() {
        let src = br#"<svg xmlns="http://www.w3.org/2000/svg" width="auto" height="foo" viewBox="0 0 200 100"></svg>"#;
        let svg = parse_svg_image(src, None, &Default::default()).unwrap();
        assert_eq!(svg.intrinsic_width(), None);
        assert_eq!(svg.intrinsic_height(), None);
    }
}

#[cfg(all(test, feature = "svg"))]
mod svg_href_tests {
    use super::parse_svg_image;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    const PNG_1X1: &[u8] = &[
        137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 6,
        0, 0, 0, 31, 21, 196, 137, 0, 0, 0, 13, 73, 68, 65, 84, 120, 218, 99, 100, 248, 207, 80,
        15, 0, 3, 134, 1, 128, 90, 52, 125, 107, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130,
    ];
    const PNG_1X1_BASE64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

    fn images(group: &usvg::Group) -> usize {
        let mut count = 0;
        for node in group.children() {
            match node {
                usvg::Node::Group(g) => count += images(g),
                usvg::Node::Image(image) => {
                    count += 1;
                    if let usvg::ImageKind::SVG(tree) = image.kind() {
                        count += images(tree.root());
                    }
                }
                usvg::Node::Text(text) => count += images(text.flattened()),
                _ => {}
            }
            if let usvg::Node::Group(g) = node {
                for filter in g.filters() {
                    for primitive in filter.primitives() {
                        if let usvg::filter::Kind::Image(fe) = primitive.kind() {
                            count += images(fe.root());
                        }
                    }
                }
            }
        }
        count
    }

    fn images_in(source: &str) -> usize {
        let svg = parse_svg_image(source.as_bytes(), None, &Default::default()).unwrap();
        images(svg.tree.root())
    }

    fn local_png(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("acdom-svg-href-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(name);
        std::fs::write(&path, PNG_1X1).unwrap();
        path
    }

    fn relative_to_cwd(path: &Path) -> String {
        let cwd = std::env::current_dir().unwrap();
        let ups = cwd.components().count() - 1;
        format!(
            "{}{}",
            "../".repeat(ups),
            path.strip_prefix("/").unwrap().display()
        )
    }

    fn percent(svg: &str) -> String {
        svg.replace('%', "%25")
            .replace('<', "%3C")
            .replace('>', "%3E")
            .replace('"', "%22")
            .replace('#', "%23")
            .replace(' ', "%20")
    }

    #[test]
    fn an_svg_image_loads_no_local_file_by_absolute_path() {
        let png = local_png("absolute.png");
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            png.display()
        );
        assert_eq!(images_in(&source), 0);
    }

    #[test]
    fn an_svg_image_loads_no_local_file_by_relative_path() {
        let png = local_png("relative.png");
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="4" height="4"><image xlink:href="{}" width="4" height="4"/></svg>"#,
            relative_to_cwd(&png)
        );
        assert_eq!(images_in(&source), 0);
    }

    #[test]
    fn an_svg_fe_image_loads_no_local_file() {
        let png = local_png("filter.png");
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><filter id="f" x="0" y="0" width="4" height="4" filterUnits="userSpaceOnUse"><feImage href="{}" width="4" height="4"/></filter><rect width="4" height="4" filter="url(#f)"/></svg>"#,
            png.display()
        );
        assert_eq!(images_in(&source), 0);
    }

    #[test]
    fn an_svg_nested_as_data_loads_no_local_file_either() {
        let png = local_png("nested.png");
        let inner = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            png.display()
        );
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="data:image/svg+xml,{}" width="4" height="4"/></svg>"#,
            percent(&inner)
        );
        assert_eq!(images_in(&source), 1);
    }

    #[test]
    fn an_svg_image_does_not_open_a_named_pipe() {
        let dir = std::env::temp_dir().join(format!("acdom-svg-fifo-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fifo = dir.join("pipe.png");
        let _ = std::fs::remove_file(&fifo);
        assert!(
            std::process::Command::new("mkfifo")
                .arg(&fifo)
                .status()
                .unwrap()
                .success()
        );
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="{}" width="4" height="4"/></svg>"#,
            fifo.display()
        );
        let (done, parsed) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(images_in(&source)).unwrap());
        let answer = parsed.recv_timeout(Duration::from_secs(5));
        if answer.is_err() {
            drop(std::fs::OpenOptions::new().write(true).open(&fifo));
        }
        let _ = std::fs::remove_file(&fifo);
        assert_eq!(answer, Ok(0));
    }

    /// assets/test-fonts/svg-glyph-image.ttf (made by svg-glyph-image.py): family AcdeSvgGlyphProbe, whose
    /// "A" has an outline and an SVG glyph that is an `<image>` of SVG_GLYPH_MARKER
    const SVG_GLYPH_FONT: &[u8] = include_bytes!("../assets/test-fonts/svg-glyph-image.ttf");
    const SVG_GLYPH_MARKER: &str = "/tmp/j8probe/acdom-svg-glyph-marker.png";
    const SVG_GLYPH_TEXT: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="100"><text x="10" y="80" font-family="AcdeSvgGlyphProbe" font-size="50">A</text></svg>"#;

    fn paths(group: &usvg::Group) -> usize {
        group
            .children()
            .iter()
            .map(|node| match node {
                usvg::Node::Group(g) => paths(g),
                usvg::Node::Text(text) => paths(text.flattened()),
                usvg::Node::Path(_) => 1,
                usvg::Node::Image(_) => 0,
            })
            .sum()
    }

    /// `font` (a TrueType font) as the only font of a collection
    fn collection_of(font: &[u8]) -> Vec<u8> {
        let mut out = b"ttcf".to_vec();
        out.extend_from_slice(&[0, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 16]);
        let tables = u16::from_be_bytes([font[4], font[5]]) as usize;
        let mut moved = font.to_vec();
        for record in 0..tables {
            let at = 12 + 16 * record + 8;
            let offset = u32::from_be_bytes(moved[at..at + 4].try_into().unwrap()) + 16;
            moved[at..at + 4].copy_from_slice(&offset.to_be_bytes());
        }
        out.extend_from_slice(&moved);
        out
    }

    fn svg_text_with(font: &[u8], faces: usize) -> crate::node::SvgImageData {
        std::fs::create_dir_all("/tmp/j8probe").unwrap();
        std::fs::write(SVG_GLYPH_MARKER, PNG_1X1).unwrap();
        let mut document = crate::BaseDocument::new(crate::DocumentConfig::default());
        assert!(document.register_font_face(1, font, "Probe", Default::default()));
        let fonts = document.svg_fonts();
        let probe = fonts.faces().filter(|face| {
            face.families
                .iter()
                .any(|(name, _)| name == "AcdeSvgGlyphProbe")
        });
        assert_eq!(
            probe.count(),
            faces,
            "the page's font is still there for <text>"
        );
        super::parse_svg_with(SVG_GLYPH_TEXT.as_bytes(), Some(fonts), &Default::default()).unwrap()
    }

    #[test]
    fn only_a_font_with_svg_glyphs_is_copied() {
        let plain = include_bytes!("../assets/test-fonts/go-regular.ttf");
        assert!(matches!(
            super::without_svg_glyphs(plain),
            Some(std::borrow::Cow::Borrowed(_))
        ));
        assert!(matches!(
            super::without_svg_glyphs(SVG_GLYPH_FONT),
            Some(std::borrow::Cow::Owned(_))
        ));
        assert!(super::without_svg_glyphs(b"wOF2 not decoded").is_none());
        let mut cut = SVG_GLYPH_FONT[..20].to_vec();
        cut[4..6].copy_from_slice(&12u16.to_be_bytes());
        assert!(
            super::without_svg_glyphs(&cut).is_none(),
            "a directory past the end"
        );
    }

    /// The tags of the table records of the directory at `start` of `font`
    fn tags_at(font: &[u8], start: usize) -> Vec<[u8; 4]> {
        let tables = u16::from_be_bytes([font[start + 4], font[start + 5]]) as usize;
        (0..tables)
            .map(|n| font[start + 12 + 16 * n..][..4].try_into().unwrap())
            .collect()
    }

    #[test]
    fn a_collection_whose_directories_overlap_is_left_out() {
        // Face A's directory at 32 has four records (44..108), face B's at 52 starts inside A's
        // first record: B's numTables is the high half of that record's length, and B's records
        // (64..128) are the checksums of A's records shifted down once A loses its SVG record.
        // Cleaning A then B, each in the other's bytes, moves the "SVG " at 108 into A's records.
        let mut font = vec![0u8; 140];
        font[..4].copy_from_slice(b"ttcf");
        font[4..8].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        font[8..12].copy_from_slice(&2u32.to_be_bytes());
        font[12..16].copy_from_slice(&32u32.to_be_bytes());
        font[16..20].copy_from_slice(&52u32.to_be_bytes());
        font[32..36].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        font[36..38].copy_from_slice(&4u16.to_be_bytes());
        font[44..48].copy_from_slice(b"AAAA");
        font[52..56].copy_from_slice(&0x0001_0000u32.to_be_bytes());
        font[56..60].copy_from_slice(&0x0004_0000u32.to_be_bytes());
        font[60..64].copy_from_slice(b"SVG ");
        font[76..84].copy_from_slice(b"BBBBSVG ");
        font[92..100].copy_from_slice(b"CCCCSVG ");
        font[108..116].copy_from_slice(b"SVG ZZZZ");
        let out = super::without_svg_glyphs(&font);
        assert!(
            out.is_none(),
            "directories that share bytes; the copy's directories list SVG: {:?}",
            out.as_deref().map(|out| [32, 52].map(|start| {
                (start, tags_at(out, start).contains(b"SVG "))
            }))
        );
    }

    #[test]
    fn a_collection_loses_the_svg_record_of_each_face() {
        let tables = u16::from_be_bytes([SVG_GLYPH_FONT[4], SVG_GLYPH_FONT[5]]) as usize;
        let directory = 12 + 16 * tables;
        let shift = 20 + 2 * directory;
        let mut font = b"ttcf".to_vec();
        font.extend_from_slice(&0x0001_0000u32.to_be_bytes());
        font.extend_from_slice(&2u32.to_be_bytes());
        font.extend_from_slice(&20u32.to_be_bytes());
        font.extend_from_slice(&(20 + directory as u32).to_be_bytes());
        for _ in 0..2 {
            let mut moved = SVG_GLYPH_FONT[..directory].to_vec();
            for record in 0..tables {
                let at = 12 + 16 * record + 8;
                let offset = u32::from_be_bytes(moved[at..at + 4].try_into().unwrap());
                moved[at..at + 4].copy_from_slice(&(offset + shift as u32).to_be_bytes());
            }
            font.extend_from_slice(&moved);
        }
        font.extend_from_slice(SVG_GLYPH_FONT);
        let out = super::without_svg_glyphs(&font).expect("a well-formed collection");
        for start in [20, 20 + directory] {
            let before = tags_at(&font, start);
            assert!(before.contains(b"SVG "));
            assert_eq!(tags_at(&out, start).len(), tables - 1);
            let kept: Vec<&[u8; 16]> = font[start + 12..start + directory]
                .as_chunks::<16>()
                .0
                .iter()
                .filter(|record| &record[..4] != b"SVG ")
                .collect();
            let now: Vec<&[u8; 16]> = out[start + 12..start + directory - 16]
                .as_chunks::<16>()
                .0
                .iter()
                .collect();
            assert_eq!(now, kept, "the other records, unchanged and in order");
        }
        let mut fonts = usvg::fontdb::Database::new();
        fonts.load_font_data(out.into_owned());
        let faces = fonts.faces().filter(|face| {
            face.families
                .iter()
                .any(|(name, _)| name == "AcdeSvgGlyphProbe")
        });
        assert_eq!(faces.count(), 2);
        let svg = svg_text_with(&font, 2);
        assert_eq!(images(svg.tree.root()), 0, "in a two-face collection");
        assert!(paths(svg.tree.root()) > 0);
    }

    #[test]
    fn a_directory_of_more_tables_than_its_header_can_count_is_left_out() {
        let tables = 4097;
        let mut font = vec![0u8; 12 + 16 * tables];
        font[..4].copy_from_slice(&[0, 1, 0, 0]);
        font[4..6].copy_from_slice(&(tables as u16).to_be_bytes());
        for record in font[12..].as_chunks_mut::<16>().0 {
            record[..4].copy_from_slice(b"AAAA");
        }
        font[12..16].copy_from_slice(b"SVG ");
        assert!(super::without_svg_glyphs(&font).is_none());
    }

    #[test]
    fn a_page_font_svg_glyph_reads_no_local_file() {
        let svg = svg_text_with(SVG_GLYPH_FONT, 1);
        assert_eq!(
            images(svg.tree.root()),
            0,
            "the glyph's <image> of a local file"
        );
        assert!(
            paths(svg.tree.root()) > 0,
            "the glyph is drawn from its outline"
        );
        let svg = svg_text_with(&collection_of(SVG_GLYPH_FONT), 1);
        assert_eq!(images(svg.tree.root()), 0, "in a font collection");
        assert!(paths(svg.tree.root()) > 0);
    }

    #[test]
    fn an_svg_image_still_draws_a_data_url_raster() {
        let source = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><image href="data:image/png;base64,{PNG_1X1_BASE64}" width="4" height="4"/></svg>"#
        );
        assert_eq!(images_in(&source), 1);
    }

    #[test]
    fn an_svg_image_refuses_a_data_url_past_the_limit() {
        let options = super::image_svg_options(
            std::sync::Arc::new(usvg::fontdb::Database::new()),
            super::SvgzBudget::new(),
        );
        let resolve = &options.image_href_resolver.resolve_data;
        let mut within = PNG_1X1.to_vec();
        within.resize(super::SVG_DATA_IMAGE_LIMIT, 0);
        assert!(resolve("image/png", std::sync::Arc::new(within), &options).is_some());
        let mut past = PNG_1X1.to_vec();
        past.resize(super::SVG_DATA_IMAGE_LIMIT + 1, 0);
        assert!(resolve("image/png", std::sync::Arc::new(past), &options).is_none());
        assert!((options.image_href_resolver.resolve_string)("/etc/hosts", &options).is_none());
        assert!(options.resources_dir.is_none());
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
