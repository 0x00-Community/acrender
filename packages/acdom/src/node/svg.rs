//! SVG image data and CSS intrinsic sizing for SVG.

use std::sync::Arc;

use crate::svg::Takes;
use crate::traits::node_id::NodeId;
use usvg::roxmltree;

/// Dimensions declared on the root `<svg>` element, before any resolution.
///
/// Unlike [`usvg::Tree::size`], which always produces a concrete size, this
/// preserves what the SVG actually declared: absent attributes are `None` and
/// percentage lengths are kept unresolved.
#[derive(Debug, Clone, Copy, Default)]
pub struct SvgIntrinsicDimensions {
    /// The root `width` attribute, if declared. Percentages are unresolved.
    pub width: Option<svgtypes::Length>,
    /// The root `height` attribute, if declared. Percentages are unresolved.
    pub height: Option<svgtypes::Length>,
    /// The root `viewBox`, if declared and valid.
    pub view_box: Option<usvg::NonZeroRect>,
    /// The root `preserveAspectRatio` (default `xMidYMid meet`).
    pub preserve_aspect_ratio: svgtypes::AspectRatio,
    /// Whether the root declared a `viewBox` with a zero width or height,
    /// which disables rendering of the element per the SVG spec.
    pub degenerate_view_box: bool,
}

impl SvgIntrinsicDimensions {
    /// Extract the `width`/`height`/`viewBox` attributes declared on the root
    /// element of an already-parsed SVG document, with absent attributes as
    /// `None` and percentages unresolved. [`usvg::Tree`] does not preserve
    /// these (it always resolves to a concrete size), so they are read from
    /// the XML document here.
    pub fn from_xmltree(doc: &roxmltree::Document) -> Self {
        let root = doc.root_element();
        Self::from_attributes(|name| root.attribute(name))
    }

    /// acrender: the same, from the attributes themselves
    fn from_attributes<'v>(attr: impl Fn(&str) -> Option<&'v str>) -> Self {
        let parse_length = |name: &str| -> Option<svgtypes::Length> {
            attr(name)?.parse::<svgtypes::Length>().ok()
        };
        // Parsed manually rather than via `svgtypes::ViewBox`, which rejects
        // zero sizes: a zero `viewBox` width/height is distinguished from an
        // invalid `viewBox` as it disables rendering of the element.
        let view_box_dims = attr("viewBox").and_then(|s| {
            let mut numbers = svgtypes::NumberListParser::from(s);
            let x = numbers.next()?.ok()? as f32;
            let y = numbers.next()?.ok()? as f32;
            let w = numbers.next()?.ok()? as f32;
            let h = numbers.next()?.ok()? as f32;
            (numbers.next().is_none() && w.is_finite() && h.is_finite() && w >= 0.0 && h >= 0.0)
                .then_some((x, y, w, h))
        });
        let view_box =
            view_box_dims.and_then(|(x, y, w, h)| usvg::NonZeroRect::from_xywh(x, y, w, h));
        let degenerate_view_box = view_box_dims.is_some_and(|(_, _, w, h)| w == 0.0 || h == 0.0);
        let preserve_aspect_ratio = attr("preserveAspectRatio")
            .and_then(|s| s.parse().ok())
            .unwrap_or_default();

        Self {
            width: parse_length("width"),
            height: parse_length("height"),
            view_box,
            preserve_aspect_ratio,
            degenerate_view_box,
        }
    }
}

/// A parsed SVG image.
///
/// usvg always resolves the root `<svg>` to a concrete [`usvg::Tree::size`],
/// falling back to the `viewBox` size when `width`/`height` are absent or given
/// as percentages. For CSS sizing purposes, however, such an SVG has *no*
/// intrinsic width/height (only an intrinsic aspect ratio). The accessors on
/// this type resolve the CSS intrinsic dimensions from the declared root
/// attributes, which are captured at parse time.
#[derive(Debug, Clone)]
pub struct SvgImageData {
    /// The parsed SVG tree. acrender: for a `simple` SVG this is only the root (size and viewBox).
    pub tree: Arc<usvg::Tree>,
    /// acrender: drawing commands for a simple SVG, painted instead of `tree` (see simple_svg.rs)
    pub simple: Option<Arc<super::simple_svg::SimpleSvg>>,
    /// acrender: an inline `<svg>` built from its DOM and acss styles (see [`crate::svg`]), painted instead of `tree`,
    /// which is then empty
    pub native: Option<Arc<NativeSvg>>,
    /// acrender: an image drawn from a document of its own, painted instead of `tree`, which is then empty (but for
    /// its size)
    pub document: Option<Arc<crate::svg::SvgDocument>>,
    /// The dimensions declared on the root `<svg>` element.
    pub intrinsic_dimensions: SvgIntrinsicDimensions,
    pub foreign_objects: Vec<ForeignObject>, // acrender
    /// acrender: set on an inline `<svg>` whose tree depends on its viewport (see [`SvgFit`])
    pub fit: Option<Arc<SvgFit>>,
    /// acrender: see RasterImageData::origin_clean
    pub origin_clean: bool,
}

/// acrender: the tree of an inline `<svg>` and the content box it was made for
#[derive(Debug)]
pub struct NativeSvg {
    pub tree: crate::svg::SvgTree,
    made_for: (f32, f32),
}

impl NativeSvg {
    pub(crate) fn build(doc: &mut crate::BaseDocument, svg: NodeId, content: (f32, f32)) -> Self {
        loop {
            let (tree, links) = crate::svg::build(doc, svg, content);
            // a file that is there may have to be opened first; each only once
            if links.is_empty() || !doc.use_svg_files(svg, links) {
                return Self {
                    tree,
                    made_for: content,
                };
            }
        }
    }

    pub(crate) fn is_for(&self, (w, h): (f32, f32)) -> bool {
        let (own_w, own_h) = self.made_for;
        (own_w - w).abs() < 0.01 && (own_h - h).abs() < 0.01
    }
}

/// acrender: an inline `<svg>` without a `viewBox` and with a missing or percentage `width`/`height` is drawn in
/// its CSS content box, in CSS px: percentages, and a `<use>`d `<symbol>` (100% x 100% by default), resolve against
/// that box. usvg (0.50) knows no box and resolves them against 100 x 100, so the tree is made again with the root's
/// `width`/`height` set to the box whenever the box changes (libacde-next #55: the react template's 22px sprite icons
/// were drawn 100px wide, only a corner of each showing).
#[derive(Debug)]
pub struct SvgFit {
    /// the serialized `<svg>` (sprites inlined) without its root `width`/`height`, so it is made again without
    /// touching the DOM or the network
    source: Arc<str>,
    /// where the root's `width`/`height` go in `source` (just after its tag name)
    at: usize,
    fonts: Option<Arc<usvg::fontdb::Database>>,
    /// the document's parsed SVGs, which a fit parses into too
    cache: crate::util::SvgCache,
    /// what the root declared: the box is never the `<svg>`'s intrinsic size
    declared: SvgIntrinsicDimensions,
    /// the tree's size before any fit: the CSS fallbacks for an `<svg>` with no intrinsic size read this one, so
    /// laying out a box never changes the size the box is laid out from
    natural: usvg::Size,
    /// the content box the tree was made for; `None`: not laid out yet
    made_for: Option<(f32, f32)>,
}

impl SvgFit {
    /// `source` without the root `width`/`height`, and where to put them back; `None` if it does not parse
    fn strip(source: &str) -> Option<(String, usize)> {
        let doc = parse_xml(source)?;
        let root = doc.root_element();
        let start = root.range().start + 1;
        let at =
            start + source[start..].find(|c: char| c.is_whitespace() || c == '>' || c == '/')?;
        let mut cut: Vec<std::ops::Range<usize>> = root
            .attributes()
            .filter(|a| a.namespace().is_none() && matches!(a.name(), "width" | "height"))
            .map(|a| a.range())
            .collect();
        cut.sort_by_key(|r| std::cmp::Reverse(r.start));
        let mut out = source.to_owned();
        for range in cut {
            // the attribute and the space before it
            let from = out[..range.start].trim_end().len();
            out.replace_range(from..range.end, "");
        }
        Some((out, at))
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ForeignObject {
    pub node: crate::traits::node_id::NodeId,
    pub size: (f32, f32),
    pub transform: usvg::Transform,
}

impl ForeignObject {
    fn collect(group: &usvg::Group, out: &mut Vec<Self>) {
        for child in group.children() {
            let usvg::Node::Group(g) = child else {
                continue;
            };
            let marked = g
                .id()
                .strip_prefix(super::SVG_FOREIGN_ID)
                .and_then(|id| id.parse().ok());
            let Some(node) = marked.map(crate::traits::node_id::NodeId::from_u64) else {
                Self::collect(g, out);
                continue;
            };
            if out.iter().any(|known| known.node == node) {
                continue;
            }
            let bounds = g.children().iter().filter_map(|child| match child {
                usvg::Node::Path(path) => Some(path.data().bounds()),
                _ => None,
            });
            let edges = bounds.map(|r| [r.left(), r.top(), r.right(), r.bottom()]);
            let joined = edges.reduce(|a, b| {
                [
                    a[0].min(b[0]),
                    a[1].min(b[1]),
                    a[2].max(b[2]),
                    a[3].max(b[3]),
                ]
            });
            let Some([left, top, right, bottom]) = joined else {
                continue;
            };
            out.push(Self {
                node,
                size: (right - left, bottom - top),
                transform: g.abs_transform().pre_translate(left, top),
            });
        }
    }
}

impl SvgImageData {
    /// Parse an SVG image from raw data, capturing both the rendered
    /// [`usvg::Tree`] and the declared root dimensions from a single XML
    /// parse.
    ///
    /// Like [`usvg::Tree::from_data`], gzip-compressed data (SVGZ) is
    /// decompressed first.
    pub fn from_data(data: &[u8], options: &usvg::Options) -> Result<Self, usvg::Error> {
        // Gzip magic bytes, matching the SVGZ detection in `usvg::Tree::from_data`.
        let decompressed;
        let data = if data.starts_with(&[0x1f, 0x8b]) {
            // acrender: inflated through a bounded reader (see util.rs SvgzBudget), not usvg's unbounded one
            decompressed = crate::util::SvgzBudget::new().inflate(data)?;
            decompressed.as_slice()
        } else {
            data
        };

        let text = std::str::from_utf8(data).map_err(|_| usvg::Error::NotAnUtf8Str)?;
        let xml_options = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        let doc = roxmltree::Document::parse_with_options(text, xml_options)
            .map_err(usvg::Error::ParsingFailed)?;
        let tree = usvg::Tree::from_xmltree(&doc, options)?;
        let mut foreign_objects = Vec::new();
        ForeignObject::collect(tree.root(), &mut foreign_objects);
        Ok(Self {
            tree: Arc::new(tree),
            simple: None,
            native: None,
            document: None,
            intrinsic_dimensions: SvgIntrinsicDimensions::from_xmltree(&doc),
            foreign_objects,
            fit: None,
            origin_clean: true,
        })
    }

    /// acrender: whether usvg resolves this root against its viewport (no `viewBox`, and a `width` or `height`
    /// missing or a percentage); only a tree parsed by usvg, a simple SVG has no `<use>` and no percentages
    fn depends_on_viewport(&self) -> bool {
        let relative = |len: Option<svgtypes::Length>| {
            len.is_none_or(|len| len.unit == svgtypes::LengthUnit::Percent)
        };
        let dims = &self.intrinsic_dimensions;
        self.simple.is_none()
            && dims.view_box.is_none()
            && !dims.degenerate_view_box
            && (relative(dims.width) || relative(dims.height))
    }

    /// acrender: an inline `<svg>` parsed from `source` (`self`) and made for its content box `content` (`None` or
    /// empty: not laid out yet); unchanged unless it depends on its viewport (see [`SvgFit`])
    pub(crate) fn for_inline(
        self,
        source: &str,
        fonts: Option<Arc<usvg::fontdb::Database>>,
        cache: &crate::util::SvgCache,
        content: Option<(f32, f32)>,
    ) -> Self {
        if !self.depends_on_viewport() {
            return self;
        }
        let Some((stripped, at)) = SvgFit::strip(source) else {
            return self;
        };
        let fit = SvgFit {
            source: Arc::from(stripped),
            at,
            fonts,
            cache: cache.clone(),
            declared: self.intrinsic_dimensions,
            natural: self.tree.size(),
            made_for: None,
        };
        let unfitted = Self {
            fit: Some(Arc::new(fit)),
            ..self
        };
        unfitted.fitted(content).unwrap_or(unfitted)
    }

    /// acrender: the same `<svg>` made for the content box `content`; `None` when nothing changes (no fit, the
    /// tree was already made for that box, the box is empty)
    pub(crate) fn fitted(&self, content: Option<(f32, f32)>) -> Option<Self> {
        let fit = self.fit.as_ref()?;
        let (w, h) =
            content.filter(|&(w, h)| w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite())?;
        if fit
            .made_for
            .is_some_and(|(mw, mh)| (mw - w).abs() < 0.01 && (mh - h).abs() < 0.01)
        {
            return None;
        }
        let source = format!(
            "{} width=\"{w}\" height=\"{h}\"{}",
            &fit.source[..fit.at],
            &fit.source[fit.at..]
        );
        let parsed =
            crate::util::parse_svg_with(source.as_bytes(), fit.fonts.clone(), &fit.cache).ok()?;
        let fit = SvgFit {
            source: fit.source.clone(),
            at: fit.at,
            fonts: fit.fonts.clone(),
            cache: fit.cache.clone(),
            declared: fit.declared,
            natural: fit.natural,
            made_for: Some((w, h)),
        };
        Some(Self {
            intrinsic_dimensions: fit.declared,
            fit: Some(Arc::new(fit)),
            ..parsed
        })
    }

    /// acrender: the size the CSS fallbacks use for an `<svg>` with no intrinsic size: the tree's own, or for a
    /// fitted inline `<svg>` the one it had before any fit (see [`SvgFit::natural`])
    fn natural_size(&self) -> usvg::Size {
        self.fit
            .as_ref()
            .map_or_else(|| self.tree.size(), |fit| fit.natural)
    }

    /// acrender: a simple SVG (see simple_svg.rs) without parsing it with usvg. `shell` parses just the
    /// root element (`width`/`height`/`viewBox`/`preserveAspectRatio`) for the size, and each `<text>` on
    /// its own; `parse` is the caller's cached usvg parse. `None` when the SVG is not simple.
    pub fn simple(
        source: &str,
        parse: impl Fn(&[u8]) -> Result<SvgImageData, usvg::Error>,
    ) -> Option<Self> {
        let doc = roxmltree::Document::parse(source).ok()?;
        let root = doc.root_element();
        let shell = Self::shell(|name| root.attribute(name), &parse)?;
        let size = shell.tree.size();
        let text = |mini: &str| parse(mini.as_bytes()).ok().map(|svg| svg.tree);
        let simple = super::simple_svg::SimpleSvg::parse(
            source,
            (size.width().into(), size.height().into()),
            &text,
        )?;
        Some(Self {
            simple: Some(Arc::new(simple)),
            ..shell
        })
    }

    /// acrender: [`Self::simple`] straight from the DOM (`node` is the root `<svg>`): the same pairs, without
    /// serializing and re-parsing the text. `None` when the SVG is not simple or might come out differently
    pub(crate) fn simple_dom(
        node: &crate::Node,
        viewport: (f32, f32),
        parse: impl Fn(&[u8]) -> Result<SvgImageData, usvg::Error>,
    ) -> Option<Self> {
        let element = node.svg_element(true, viewport)?;
        let attr = |name: &str| {
            let (_, v) = element.attrs.iter().find(|(n, _)| n == name)?;
            Some(v.as_str())
        };
        let shell = Self::shell(attr, &parse)?;
        let size = shell.tree.size();
        let text = |mini: &str| parse(mini.as_bytes()).ok().map(|svg| svg.tree);
        let simple = super::simple_svg::SimpleSvg::from_dom(
            node,
            viewport,
            (size.width().into(), size.height().into()),
            &text,
        )?;
        Some(Self {
            simple: Some(Arc::new(simple)),
            ..shell
        })
    }

    /// acrender: the root element alone (the attributes that size it), parsed with `parse`
    fn shell<'v>(
        attr: impl Fn(&str) -> Option<&'v str>,
        parse: impl Fn(&[u8]) -> Result<SvgImageData, usvg::Error>,
    ) -> Option<Self> {
        let mut root_only = String::from("<svg xmlns=\"http://www.w3.org/2000/svg\"");
        for name in ["width", "height", "viewBox", "preserveAspectRatio"] {
            if let Some(v) = attr(name) {
                root_only.push_str(&format!(
                    " {name}=\"{}\"",
                    v.replace('&', "&amp;")
                        .replace('"', "&quot;")
                        .replace('<', "&lt;")
                ));
            }
        }
        root_only.push_str("/>");
        parse(root_only.as_bytes()).ok()
    }

    /// acrender: an inline `<svg>` drawn by [`crate::svg`], from its element
    pub(crate) fn native(element: &super::ElementData, native: NativeSvg) -> Self {
        let dimensions = SvgIntrinsicDimensions::from_attributes(|name| {
            element.attr(markup5ever::LocalName::from(name))
        });
        Self {
            tree: empty_tree(300.0, 150.0),
            simple: None,
            native: Some(Arc::new(native)),
            document: None,
            intrinsic_dimensions: dimensions,
            foreign_objects: Vec::new(),
            fit: None,
            origin_clean: true,
        }
    }

    /// acrender: an image drawn from `document`
    pub(crate) fn of_document(document: crate::svg::SvgDocument) -> Self {
        let dimensions = document.dimensions();
        let mut image = Self {
            tree: empty_tree(300.0, 150.0),
            simple: None,
            native: None,
            document: Some(Arc::new(document)),
            intrinsic_dimensions: dimensions,
            foreign_objects: Vec::new(),
            fit: None,
            origin_clean: true,
        };
        let (w, h) = image.natural_size_in((300.0, 150.0));
        image.tree = empty_tree(w, h);
        image
    }

    /// acrender: the size it has where it may be `area` large (css-images-3 §4.3, "default sizing"): what it does not
    /// say comes from its ratio, then from the area
    pub fn natural_size_in(&self, area: (f32, f32)) -> (f32, f32) {
        let ratio = self.viewbox_aspect_ratio();
        match (self.intrinsic_width(), self.intrinsic_height(), ratio) {
            (Some(w), Some(h), _) => (w, h),
            (Some(w), None, Some(ratio)) => (w, w / ratio),
            (None, Some(h), Some(ratio)) => (h * ratio, h),
            (None, None, Some(ratio)) => {
                let w = area.0.min(area.1 * ratio);
                (w, w / ratio)
            }
            (w, h, None) => (w.unwrap_or(area.0), h.unwrap_or(area.1)),
        }
    }

    /// acrender: whether its sizes are only what it says of them
    pub(crate) fn has_own_dimensions(&self) -> bool {
        self.native.is_some() || self.document.is_some()
    }

    /// acrender: [`Self::natural_size`] as (width, height), for layout's fallback size
    pub(crate) fn natural_wh(&self) -> (f32, f32) {
        let size = self.natural_size();
        (size.width(), size.height())
    }

    /// The intrinsic width in CSS px, present only when the root `<svg>`
    /// declared an absolute (non-percentage) `width`.
    pub fn intrinsic_width(&self) -> Option<f32> {
        use svgtypes::LengthUnit;
        let declared = self
            .intrinsic_dimensions
            .width
            .is_some_and(|len| len.unit != LengthUnit::Percent);
        declared.then(|| match self.has_own_dimensions() {
            true => absolute_px(self.intrinsic_dimensions.width),
            false => self.tree.size().width(),
        })
    }

    /// The intrinsic height in CSS px, present only when the root `<svg>`
    /// declared an absolute (non-percentage) `height`.
    pub fn intrinsic_height(&self) -> Option<f32> {
        use svgtypes::LengthUnit;
        let declared = self
            .intrinsic_dimensions
            .height
            .is_some_and(|len| len.unit != LengthUnit::Percent);
        declared.then(|| match self.has_own_dimensions() {
            true => absolute_px(self.intrinsic_dimensions.height),
            false => self.tree.size().height(),
        })
    }

    /// The aspect ratio of the root `<svg>`'s `viewBox`, if it declares one.
    pub fn viewbox_aspect_ratio(&self) -> Option<f32> {
        self.intrinsic_dimensions
            .view_box
            .map(|view_box| view_box.width() / view_box.height())
    }

    /// The transform from the rendered tree (in [`usvg::Tree::size`] units) to a
    /// viewport of the given size, applying the root `viewBox` and
    /// `preserveAspectRatio`. Without a `viewBox` the tree is stretched to fill it.
    pub fn viewport_transform(&self, width: f32, height: f32) -> usvg::Transform {
        let size = self.tree.size();
        let stretch = usvg::Transform::from_scale(width / size.width(), height / size.height());
        let Some(view_box) = self.intrinsic_dimensions.view_box else {
            return stretch;
        };
        let aspect = self.intrinsic_dimensions.preserve_aspect_ratio;
        // usvg has already mapped the `viewBox` onto `Tree::size`, so undo that first.
        let view_box_to_tree = view_box_transform(view_box, aspect, size.width(), size.height());
        match view_box_to_tree.invert() {
            Some(tree_to_view_box) => {
                view_box_transform(view_box, aspect, width, height).pre_concat(tree_to_view_box)
            }
            None => stretch,
        }
    }

    /// acrender: the transform from the rendered tree to the content box (`width` x `height`) of an inline `<svg>`. Without
    /// a `viewBox` its user units are CSS pixels from the box's origin, as in browsers (an image's SVG is stretched to its
    /// box instead, see [`Self::viewport_transform`]); with one, the same as [`Self::viewport_transform`].
    pub fn inline_viewport_transform(&self, width: f32, height: f32) -> usvg::Transform {
        match self.intrinsic_dimensions.view_box {
            None => usvg::Transform::identity(),
            Some(_) => self.viewport_transform(width, height),
        }
    }

    /// The root `width` attribute resolved against a containing block width:
    /// percentages resolve against the containing block (`None` if it is
    /// indefinite) and an absent attribute is `None`.
    ///
    /// This is only appropriate for an inline `<svg>` element, where the
    /// attributes behave as presentation attributes. SVG used as an image
    /// (e.g. `<img src>` or a background) must use [`Self::intrinsic_width`],
    /// as its intrinsic dimensions are context-free per CSS.
    pub fn resolved_width(&self, container_width: Option<f32>) -> Option<f32> {
        use svgtypes::LengthUnit;
        match self.intrinsic_dimensions.width {
            Some(len) if len.unit != LengthUnit::Percent => Some(self.tree.size().width()),
            Some(len) => container_width.map(|cw| cw * (len.number as f32) / 100.0),
            None => None,
        }
    }

    /// The root `height` attribute resolved against a containing block height.
    /// See [`Self::resolved_width`].
    pub fn resolved_height(&self, container_height: Option<f32>) -> Option<f32> {
        use svgtypes::LengthUnit;
        match self.intrinsic_dimensions.height {
            Some(len) if len.unit != LengthUnit::Percent => Some(self.tree.size().height()),
            Some(len) => container_height.map(|ch| ch * (len.number as f32) / 100.0),
            None => None,
        }
    }

    /// The intrinsic aspect ratio of the SVG: the ratio of its declared
    /// `width`/`height` when both are absolute lengths, otherwise the
    /// `viewBox` ratio, otherwise the ratio of the resolved
    /// [`usvg::Tree::size`] (which is always non-zero).
    pub fn aspect_ratio(&self) -> f32 {
        match (self.intrinsic_width(), self.intrinsic_height()) {
            (Some(w), Some(h)) => w / h,
            _ => self.viewbox_aspect_ratio().unwrap_or_else(|| {
                let size = self.natural_size();
                size.width() / size.height()
            }),
        }
    }

    /// The intrinsic dimensions of the SVG resolved per CSS replaced element
    /// sizing: a missing dimension is computed from the declared one and the
    /// intrinsic aspect ratio; if neither is declared, the resolved
    /// [`usvg::Tree::size`] is used as a fallback.
    pub fn intrinsic_size(&self) -> (f32, f32) {
        if self.document.is_some() {
            return self.natural_size_in((300.0, 150.0));
        }
        let aspect_ratio = self.aspect_ratio();
        match (self.intrinsic_width(), self.intrinsic_height()) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, w / aspect_ratio),
            (None, Some(h)) => (h * aspect_ratio, h),
            (None, None) => {
                // No intrinsic dimensions. If there is an intrinsic aspect ratio, apply
                // the CSS default sizing algorithm: contain within the default object
                // size of 300x150. Otherwise fall back to the resolved tree size.
                if self.viewbox_aspect_ratio().is_some() {
                    let scale = (300.0 / aspect_ratio).min(150.0);
                    (scale * aspect_ratio, scale)
                } else {
                    let size = self.natural_size();
                    (size.width(), size.height())
                }
            }
        }
    }
}

/// acrender: a tree of this size with nothing in it; 300x150 for no size
fn empty_tree(width: f32, height: f32) -> Arc<usvg::Tree> {
    static DEFAULT: std::sync::LazyLock<Option<Arc<usvg::Tree>>> =
        std::sync::LazyLock::new(|| sized(300.0, 150.0));
    fn sized(width: f32, height: f32) -> Option<Arc<usvg::Tree>> {
        let text = format!(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" width=\"{width}\" height=\"{height}\"/>"
        );
        let tree = usvg::Tree::from_str(&text, &usvg::Options::default()).ok()?;
        Some(Arc::new(tree))
    }
    let default = || DEFAULT.clone().expect("an empty <svg> is an SVG");
    match (width, height) {
        (300.0, 150.0) => default(),
        _ => sized(width, height).unwrap_or_else(default),
    }
}

/// acrender: a declared length in CSS px, font-relative ones at the initial font size (an inline `<svg>` gets its used
/// size from CSS, where the attributes are presentation attributes)
fn absolute_px(length: Option<svgtypes::Length>) -> f32 {
    use svgtypes::LengthUnit as U;
    let Some(length) = length else { return 0.0 };
    let one = match length.unit {
        U::None | U::Px | U::Percent => 1.0,
        U::Em => 16.0,
        U::Ex => 8.0,
        U::In => 96.0,
        U::Cm => 96.0 / 2.54,
        U::Mm => 96.0 / 25.4,
        U::Pt => 96.0 / 72.0,
        U::Pc => 16.0,
    };
    (length.number * one).max(0.0) as f32
}

/// Map a `viewBox` onto a viewport of the given size per `preserveAspectRatio`.
fn view_box_transform(
    view_box: usvg::NonZeroRect,
    aspect: svgtypes::AspectRatio,
    width: f32,
    height: f32,
) -> usvg::Transform {
    use svgtypes::Align;

    let sx = width / view_box.width();
    let sy = height / view_box.height();
    let (sx, sy) = if aspect.align == Align::None {
        (sx, sy)
    } else if aspect.slice {
        (sx.max(sy), sx.max(sy))
    } else {
        (sx.min(sy), sx.min(sy))
    };
    let (align_x, align_y) = match aspect.align {
        Align::None | Align::XMinYMin => (0.0, 0.0),
        Align::XMidYMin => (0.5, 0.0),
        Align::XMaxYMin => (1.0, 0.0),
        Align::XMinYMid => (0.0, 0.5),
        Align::XMidYMid => (0.5, 0.5),
        Align::XMaxYMid => (1.0, 0.5),
        Align::XMinYMax => (0.0, 1.0),
        Align::XMidYMax => (0.5, 1.0),
        Align::XMaxYMax => (1.0, 1.0),
    };
    let tx = (width - view_box.width() * sx) * align_x - view_box.x() * sx;
    let ty = (height - view_box.height() * sy) * align_y - view_box.y() * sy;
    usvg::Transform::from_row(sx, 0.0, 0.0, sy, tx, ty)
}

const XLINK: &str = "http://www.w3.org/1999/xlink";
const SVG_NS: &str = "http://www.w3.org/2000/svg";

fn parse_xml(text: &str) -> Option<roxmltree::Document<'_>> {
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(text, options).ok()
}

/// acrender: the `href`s of `<use>` elements that point into another file (`icons.svg#github`)
pub(crate) fn external_uses(source: &str) -> Vec<String> {
    let Some(doc) = parse_xml(source) else {
        return Vec::new();
    };
    let mut hrefs: Vec<String> = Vec::new();
    for node in doc.descendants().filter(|n| n.has_tag_name("use")) {
        let Some(href) = node
            .attribute("href")
            .or_else(|| node.attribute((XLINK, "href")))
        else {
            continue;
        };
        let external = href
            .split_once('#')
            .is_some_and(|(path, id)| !path.is_empty() && !id.is_empty());
        if external && !hrefs.iter().any(|known| known == href) {
            hrefs.push(href.to_owned());
        }
    }
    hrefs
}

/// acrender: the links of `source`'s SVG `<image>` elements to pictures outside it (not `data:` URLs, not
/// fragments), each once with the CORS mode its `crossorigin` attribute asks for (see net::cors_setting)
pub(crate) fn external_images(source: &str) -> Vec<(String, &'static str)> {
    let Some(doc) = parse_xml(source) else {
        return Vec::new();
    };
    let mut links: Vec<(String, &'static str)> = Vec::new();
    for (href, cors, _) in image_links(&doc) {
        if !links.iter().any(|(h, c)| *h == href && *c == cors) {
            links.push((href, cors));
        }
    }
    links
}

/// acrender: each external link of an SVG `<image>` in `doc` (see external_images), its CORS mode and where its
/// attribute's value is in the source
fn image_links(doc: &roxmltree::Document) -> Vec<(String, &'static str, std::ops::Range<usize>)> {
    let mut links = Vec::new();
    for node in doc
        .descendants()
        .filter(|n| n.tag_name().name() == "image" && n.tag_name().namespace() == Some(SVG_NS))
    {
        let Some(attribute) = node
            .attribute_node("href")
            .or_else(|| node.attribute_node((XLINK, "href")))
        else {
            continue;
        };
        let href = attribute.value().trim();
        let data = href
            .get(..5)
            .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"));
        if href.is_empty() || href.starts_with('#') || data {
            continue;
        }
        let cors = crate::net::cors_setting(node.attribute("crossorigin"));
        links.push((href.to_owned(), cors, attribute.range_value()));
    }
    links
}

/// acrender: `source` with the link of each SVG `<image>` that `picture` has a `data:` URL for (by href and CORS
/// mode) replaced by that URL
pub(crate) fn inline_external_images(
    source: &str,
    picture: impl Fn(&str, &'static str) -> Option<Arc<str>>,
) -> String {
    let Some(doc) = parse_xml(source) else {
        return source.to_owned();
    };
    let mut out = source.to_owned();
    let mut links = image_links(&doc);
    links.sort_by_key(|(.., range)| std::cmp::Reverse(range.start));
    for (href, cors, range) in links {
        if let Some(data) = picture(&href, cors) {
            out.replace_range(range, &data);
        }
    }
    out
}

/// acrender: the ids `source` refers to (`href="#id"`, `xlink:href="#id"`, `url(#id)`) that it does not define
pub(crate) fn missing_local_refs(source: &str) -> Vec<String> {
    let defined = |id: &str| {
        source.contains(&format!("id=\"{id}\"")) || source.contains(&format!("id='{id}'"))
    };
    let mut refs: Vec<String> = Vec::new();
    let mut add = |id: &str| {
        let id = id.trim();
        if !id.is_empty() && !defined(id) && !refs.iter().any(|known| known == id) {
            refs.push(id.to_owned());
        }
    };
    for (pattern, end) in [
        ("href=\"#", '"'),
        ("href='#", '\''),
        ("url(#", ')'),
        ("url(\"#", '"'),
        ("url('#", '\''),
    ] {
        let mut rest = source;
        while let Some(at) = rest.find(pattern) {
            rest = &rest[at + pattern.len()..];
            if let Some(stop) = rest.find(end) {
                add(&rest[..stop]);
            }
        }
    }
    refs
}

/// acrender: usvg resolves `<use>` only inside the same document; copy each element an external `<use>`
/// points at (from `sprite(path)`, the loaded file) into a `<defs>` of `source` under a local id
pub(crate) fn inline_external_uses(
    source: &str,
    sprite: impl Fn(&str) -> Option<Arc<str>>,
) -> String {
    let mut out = source.to_owned();
    let mut defs = String::new();
    for (n, href) in external_uses(source).iter().enumerate() {
        let Some((path, id)) = href.split_once('#') else {
            continue;
        };
        let Some(text) = sprite(path) else {
            continue;
        };
        let Some(external) = parse_xml(&text) else {
            continue;
        };
        let Some(target) = external
            .descendants()
            .find(|node| node.attribute("id") == Some(id))
        else {
            continue;
        };
        let local = format!("acde-sprite-{n}-{id}");
        let piece = &text[target.range()];
        let renamed = piece
            .replacen(&format!("id=\"{id}\""), &format!("id=\"{local}\""), 1)
            .replacen(&format!("id='{id}'"), &format!("id=\"{local}\""), 1);
        defs.push_str(&renamed);
        let quoted = format!("\"{}\"", href.replace('&', "&amp;"));
        out = out.replace(&quoted, &format!("\"#{local}\""));
    }
    if let (false, Some(end)) = (defs.is_empty(), out.rfind("</svg>")) {
        out.insert_str(end, &format!("<defs>{defs}</defs>"));
    }
    out
}

// acrender
pub struct SvgHits {
    svg: crate::traits::node_id::NodeId,
    painted: usize,
    data: SvgImageData,
}

impl SvgHits {
    fn painted(doc: &crate::BaseDocument, svg: crate::traits::node_id::NodeId) -> Option<usize> {
        match doc.get_node(svg)?.element_data()?.image_data()? {
            super::ImageData::Svg(data) => Some(match &data.native {
                Some(native) => Arc::as_ptr(native) as usize,
                None => Arc::as_ptr(&data.tree) as usize,
            }),
            _ => None,
        }
    }

    pub fn is_for(&self, doc: &crate::BaseDocument, svg: crate::traits::node_id::NodeId) -> bool {
        self.svg == svg && Self::painted(doc, svg) == Some(self.painted)
    }

    pub fn hit(
        &self,
        doc: &crate::BaseDocument,
        fx: f32,
        fy: f32,
    ) -> Option<crate::traits::node_id::NodeId> {
        let (w, h) = content_size(doc.get_node(self.svg)?.final_layout());
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        if let Some(native) = &self.data.native {
            let p = kurbo::Point::new(f64::from(fx * w), f64::from(fy * h));
            // what is in a <foreignObject> is hit as a box of the page (`Node::hit`), not in here
            let target = native.tree.hit(p, &mut |_| false)?;
            return doc.get_node(target).map(|n| n.id);
        }
        let mut p = usvg::tiny_skia_path::Point::from_xy(fx * w, fy * h);
        self.data
            .inline_viewport_transform(w, h)
            .invert()?
            .map_point(&mut p);
        let point = kurbo::Point::new(f64::from(p.x), f64::from(p.y));
        let target = hit_group(doc, self.data.tree.root(), point, None)?;
        doc.get_node(target).map(|n| n.id)
    }
}

impl crate::BaseDocument {
    // acrender
    pub fn svg_hits(&mut self, svg: NodeId) -> Option<SvgHits> {
        let painted = SvgHits::painted(self, svg)?;
        if let Some(data) = self.native_svg(svg) {
            let data = data.clone();
            return Some(SvgHits { svg, painted, data });
        }
        let data = self.parse_inline_svg(svg, super::SvgMark::Hits)?;
        Some(SvgHits { svg, painted, data })
    }

    // acrender
    pub fn svg_bbox(&mut self, node_id: NodeId) -> Option<[f32; 4]> {
        if self.svg_native {
            return self.native_svg_bbox(node_id);
        }
        let root = self.outermost_svg(node_id)?;
        let data = self.parse_inline_svg(root, super::SvgMark::Box(node_id))?;
        let usvg::Node::Group(mark) = data.tree.node_by_id(super::SVG_BOX_ID)? else {
            return None;
        };
        let bbox = match mark.children() {
            [usvg::Node::Group(element)] => element.bounding_box(),
            _ => mark.bounding_box(),
        }?;
        Some([bbox.x(), bbox.y(), bbox.width(), bbox.height()])
    }

    /// acrender: an inline `<svg>` built from the DOM
    fn native_svg(&self, svg: NodeId) -> Option<&SvgImageData> {
        match self.get_node(svg)?.element_data()?.image_data()? {
            super::ImageData::Svg(data) if data.native.is_some() => Some(data),
            _ => None,
        }
    }

    /// acrender: `getBBox()` of an element of an `<svg>` built from the DOM, or of the `<svg>` itself
    fn native_svg_bbox(&self, node_id: NodeId) -> Option<[f32; 4]> {
        let svg = match self.outermost_svg(node_id) {
            Some(svg) => svg,
            None => self.native_svg(node_id).map(|_| node_id)?,
        };
        let content = content_size(self.nodes[svg].final_layout());
        let rect = crate::svg::bounds_of(self, svg, content, node_id)?;
        Some([rect.x0, rect.y0, rect.width(), rect.height()].map(|v| v as f32))
    }

    /// acrender: [`Self::svg_box`] of an element of an `<svg>` built from the DOM
    pub(crate) fn native_svg_box(&self, node_id: NodeId) -> Option<(NodeId, [f32; 4])> {
        let svg = self.outermost_svg(node_id)?;
        let (w, h) = content_size(self.nodes[svg].final_layout());
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let tree = &self.native_svg(svg)?.native.as_ref()?.tree;
        let (rect, to) = tree.box_of(self, node_id)?;
        let rect = to.transform_rect_bbox(rect);
        let (w, h) = (f64::from(w), f64::from(h));
        let parts = [
            rect.x0 / w,
            rect.y0 / h,
            rect.width() / w,
            rect.height() / h,
        ];
        Some((svg, parts.map(|v| v as f32)))
    }

    fn outermost_svg(&self, node_id: NodeId) -> Option<NodeId> {
        let mut root = None;
        let mut current = self.get_node(node_id)?.parent;
        while let Some(parent) = current {
            let node = &self.nodes[parent];
            match node.element_data() {
                Some(e) if e.name.ns == markup5ever::ns!(svg) && !node.is_svg_foreign_object() => {
                    if e.name.local == markup5ever::local_name!("svg") {
                        root = Some(parent);
                    }
                    current = node.parent;
                }
                _ => break,
            }
        }
        root
    }

    fn parse_inline_svg(&mut self, svg: NodeId, mark: super::SvgMark) -> Option<SvgImageData> {
        let node = self.get_node(svg)?;
        let mut source = String::new();
        node.write_svg_grouped(&mut source, true, node.svg_viewport(), mark);
        let source = self.svg_with_sprites(svg, source);
        let fonts = self.has_descendant(svg, "text").then(|| self.svg_fonts());
        let content = content_size(self.get_node(svg)?.final_layout());
        let parsed =
            crate::util::parse_svg_with(source.as_bytes(), fonts.clone(), &self.svg_cache).ok()?;
        Some(parsed.for_inline(&source, fonts, &self.svg_cache, Some(content)))
    }
}

pub(crate) fn content_size(layout: &taffy::Layout) -> (f32, f32) {
    let (border, padding) = (layout.border, layout.padding);
    let w = layout.size.width - border.left - border.right - padding.left - padding.right;
    let h = layout.size.height - border.top - border.bottom - padding.top - padding.bottom;
    (w, h)
}

/// acrender: what `pointer-events` of `owner` (it inherits) lets a point hit; `None` when it takes no hits
fn takes_of(doc: &crate::BaseDocument, owner: Option<NodeId>) -> Option<Takes> {
    let value = owner
        .and_then(|owner| doc.get_node(owner))
        .and_then(|node| node.style().map(|style| *style.groups.pointer_events()));
    Takes::of(value.unwrap_or(acss::properties::keywords::PointerEvents::Auto))
}

fn hit_group(
    doc: &crate::BaseDocument,
    group: &usvg::Group,
    p: kurbo::Point,
    owner: Option<crate::traits::node_id::NodeId>,
) -> Option<crate::traits::node_id::NodeId> {
    let marked = group
        .id()
        .strip_prefix(super::SVG_HIT_ID)
        .and_then(|id| id.parse().ok());
    let owner = marked
        .map(crate::traits::node_id::NodeId::from_u64)
        .or(owner);
    // acrender: `pointer-events` of the element the content belongs to (0x00-Community/libacde#88):
    // `none` lets the point through to what is under it
    let on = || takes_of(doc, owner);
    group.children().iter().rev().find_map(|child| match child {
        usvg::Node::Group(g) => hit_group(doc, g, p, owner),
        usvg::Node::Path(path) => on()
            .is_some_and(|on| hit_path(path, p, on))
            .then_some(owner)
            .flatten(),
        usvg::Node::Image(image) => {
            let r = image.abs_bounding_box();
            let r = kurbo::Rect::new(
                r.left().into(),
                r.top().into(),
                r.right().into(),
                r.bottom().into(),
            );
            let shown = |on: Takes| image.is_visible() || !on.visible_only;
            (on().is_some_and(shown) && r.contains(p))
                .then_some(owner)
                .flatten()
        }
        usvg::Node::Text(text) => on()
            .is_some_and(|on| hit_text(text, p, on))
            .then_some(owner)
            .flatten(),
    })
}

/// `p` in the user space of a node with this absolute transform; `None` when it is not invertible
fn local_point(transform: usvg::Transform, p: kurbo::Point) -> Option<kurbo::Point> {
    transform.invert().map(|t| {
        let mut q = usvg::tiny_skia_path::Point::from_xy(p.x as f32, p.y as f32);
        t.map_point(&mut q);
        kurbo::Point::new(f64::from(q.x), f64::from(q.y))
    })
}

fn rect_contains(r: usvg::Rect, p: kurbo::Point) -> bool {
    kurbo::Rect::new(
        r.left().into(),
        r.top().into(),
        r.right().into(),
        r.bottom().into(),
    )
    .contains(p)
}

fn hit_path(path: &usvg::Path, p: kurbo::Point, on: Takes) -> bool {
    use kurbo::{ParamCurveNearest, Shape};
    const ACCURACY: f64 = 0.05;
    if on.visible_only && !path.is_visible() {
        return false;
    }
    let Some(local) = local_point(path.abs_transform(), p) else {
        return false;
    };
    if on.bounding_box {
        return path
            .bounding_box()
            .is_some_and(|bbox| rect_contains(bbox, local));
    }
    let shape = bez_path(path.data());
    let filled = on.takes(on.fill, path.fill().is_some())
        && match path
            .fill()
            .map_or(usvg::FillRule::NonZero, |fill| fill.rule())
        {
            usvg::FillRule::NonZero => shape.winding(local) != 0,
            usvg::FillRule::EvenOdd => shape.winding(local) % 2 != 0,
        };
    // a stroke of `none` has no width usvg keeps, so only a painted stroke is hit
    filled
        || path.stroke().is_some_and(|stroke| {
            let half = f64::from(stroke.width().get()) / 2.0;
            on.takes(on.stroke, true)
                && shape
                    .segments()
                    .any(|segment| segment.nearest(local, ACCURACY).distance_sq <= half * half)
        })
}

/// acrender: text takes hits in the cells of its characters (their advance by the font's ascent and
/// descent), as in Chromium, not only on the glyphs' ink (0x00-Community/libacde#88): usvg's bounding
/// box of a text is the union of those cells
fn hit_text(text: &usvg::Text, p: kurbo::Point, on: Takes) -> bool {
    let spans = || text.chunks().iter().flat_map(|chunk| chunk.spans());
    if on.visible_only && !spans().any(|span| span.is_visible()) {
        return false;
    }
    let painted_fill = spans().any(|span| span.fill().is_some());
    let painted_stroke = spans().any(|span| span.stroke().is_some());
    if !on.bounding_box && !on.takes(on.fill, painted_fill) && !on.takes(on.stroke, painted_stroke)
    {
        return false;
    }
    local_point(text.abs_transform(), p)
        .is_some_and(|local| rect_contains(text.bounding_box(), local))
}

fn bez_path(data: &usvg::tiny_skia_path::Path) -> kurbo::BezPath {
    use usvg::tiny_skia_path::PathSegment;
    let point = |p: usvg::tiny_skia_path::Point| kurbo::Point::new(f64::from(p.x), f64::from(p.y));
    let mut out = kurbo::BezPath::new();
    for segment in data.segments() {
        match segment {
            PathSegment::MoveTo(a) => out.move_to(point(a)),
            PathSegment::LineTo(a) => out.line_to(point(a)),
            PathSegment::QuadTo(a, b) => out.quad_to(point(a), point(b)),
            PathSegment::CubicTo(a, b, c) => out.curve_to(point(a), point(b), point(c)),
            PathSegment::Close => out.close_path(),
        }
    }
    out
}

#[cfg(test)]
mod inline_svg_tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|el| el.attr(markup5ever::local_name!("id")) == Some(name))
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    #[test]
    fn hits_land_on_the_painted_element_inside_an_inline_svg() {
        let html = "<style>body { margin: 0 }</style>\
            <svg id=s width=100 height=100 viewBox=\"0 0 10 10\">\
            <defs><rect id=d width=10 height=10 fill=blue /></defs>\
            <g id=g><rect id=a width=5 height=5 fill=red /></g>\
            <circle id=c cx=7 cy=7 r=2 fill=none stroke=black stroke-width=1 />\
            <text id=t x=0 y=10 font-size=2>hi</text></svg>";
        let viewport = Some(Viewport::new(200, 200, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let svg = by_id(&doc, "s");
        let hits = doc.svg_hits(svg).unwrap();
        assert!(hits.is_for(&doc, svg));
        assert_eq!(
            hits.hit(&doc, 0.2, 0.2),
            Some(by_id(&doc, "a")),
            "a filled rect inside a group"
        );
        assert_eq!(
            hits.hit(&doc, 0.9, 0.7),
            Some(by_id(&doc, "c")),
            "on the circle's stroke"
        );
        assert_eq!(hits.hit(&doc, 0.7, 0.7), None, "inside the unfilled circle");
        assert_eq!(
            hits.hit(&doc, 0.95, 0.05),
            None,
            "nothing painted, defs are not painted"
        );
    }

    // acrender: 0x00-Community/libacde#88, with the elements Chrome 158's elementFromPoint gives for
    // the same page (`None`: the <svg> itself)
    #[test]
    fn pointer_events_and_text_cells_decide_hits_as_in_chrome() {
        let html = "<style>body { margin: 0 } .through { pointer-events: none }</style>\
            <svg id=s width=400 height=300 style=\"display: block\">\
            <rect id=under x=0 y=0 width=200 height=100 fill=\"#ccc\" />\
            <rect id=pen x=0 y=0 width=100 height=100 fill=\"#f00\" class=through />\
            <rect id=tr x=200 y=0 width=100 height=100 fill=transparent />\
            <rect id=op x=300 y=0 width=100 height=100 fill=\"#00f\" opacity=0.01 />\
            <text id=t x=10 y=200 font-size=60 font-family=sans-serif>Hi.</text>\
            <rect id=vh x=200 y=150 width=100 height=100 fill=\"#0f0\" visibility=hidden />\
            <g class=through><rect id=gin x=300 y=150 width=100 height=100 fill=\"#0f0\" /></g>\
            <rect id=vf x=0 y=250 width=100 height=50 fill=none stroke=\"#000\" style=\"pointer-events: visibleFill\" />\
            <rect id=vs x=200 y=250 width=100 height=50 fill=\"#00f\" visibility=hidden style=\"pointer-events: all\" />\
            </svg>";
        let viewport = Some(Viewport::new(400, 300, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let svg = by_id(&doc, "s");
        let hits = doc.svg_hits(svg).unwrap();
        let at = |x: f32, y: f32| hits.hit(&doc, x / 400.0, y / 300.0);
        assert_eq!(
            at(50.0, 50.0),
            Some(by_id(&doc, "under")),
            "pointer-events: none lets the point through"
        );
        assert_eq!(
            at(350.0, 200.0),
            None,
            "pointer-events: none inherited from a <g>"
        );
        assert_eq!(
            at(250.0, 50.0),
            Some(by_id(&doc, "tr")),
            "a transparent fill is painted"
        );
        assert_eq!(at(350.0, 50.0), Some(by_id(&doc, "op")));
        assert_eq!(at(250.0, 200.0), None, "visibility: hidden");
        assert_eq!(
            at(50.0, 275.0),
            Some(by_id(&doc, "vf")),
            "visibleFill: the unpainted interior"
        );
        assert_eq!(
            at(250.0, 275.0),
            Some(by_id(&doc, "vs")),
            "all: hidden and still hit"
        );
        // Chrome hits "Hi." across its cells (x 10 to 83, y 145 to 214), between the glyphs too; usvg's
        // cells are a little shorter (its ascent and descent for the font)
        let t = by_id(&doc, "t");
        for x in [12.0, 30.0, 46.0, 62.0, 78.0] {
            assert_eq!(at(x, 180.0), Some(t), "the text at x {x}");
        }
        assert_eq!(
            at(30.0, 160.0),
            Some(t),
            "above the glyphs, under the ascent"
        );
        assert_eq!(at(120.0, 180.0), None, "past the text");
    }

    // acrender: 0x00-Community/libacde#88, `pointer-events` as a presentation attribute (as WBO-style
    // whiteboards write it), with the elements Chrome 158's elementFromPoint gives for the same page
    #[test]
    fn the_pointer_events_attribute_decides_hits_as_in_chrome() {
        let html = "<style>body { margin: 0 } .back { pointer-events: auto }</style>\
            <svg id=s width=400 height=200 style=\"display: block\">\
            <rect id=under x=0 y=0 width=400 height=100 fill=\"#ccc\" />\
            <rect id=pen x=0 y=0 width=100 height=100 fill=\"#f00\" pointer-events=none />\
            <g pointer-events=none><rect id=gin x=100 y=0 width=100 height=100 fill=\"#0f0\" /></g>\
            <rect id=st x=200 y=0 width=100 height=100 fill=\"#00f\" stroke=\"#000\" stroke-width=10 pointer-events=stroke />\
            <rect id=back x=300 y=0 width=100 height=100 fill=\"#ff0\" pointer-events=none class=back />\
            <rect id=bogus x=0 y=100 width=100 height=100 fill=\"#0ff\" pointer-events=bogus />\
            <rect id=vf x=100 y=100 width=100 height=100 fill=none stroke=\"#000\" pointer-events=visibleFill />\
            </svg>";
        let viewport = Some(Viewport::new(400, 200, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let svg = by_id(&doc, "s");
        let hits = doc.svg_hits(svg).unwrap();
        let at = |x: f32, y: f32| hits.hit(&doc, x / 400.0, y / 200.0);
        let under = Some(by_id(&doc, "under"));
        assert_eq!(
            at(50.0, 50.0),
            under,
            "pointer-events=none lets the point through"
        );
        assert_eq!(
            at(150.0, 50.0),
            under,
            "pointer-events=none on a <g> is inherited"
        );
        assert_eq!(
            at(250.0, 50.0),
            under,
            "pointer-events=stroke: not the painted interior"
        );
        assert_eq!(
            at(202.0, 50.0),
            Some(by_id(&doc, "st")),
            "pointer-events=stroke: the stroke"
        );
        assert_eq!(
            at(350.0, 50.0),
            Some(by_id(&doc, "back")),
            "an author rule wins over the attribute"
        );
        assert_eq!(
            at(50.0, 150.0),
            Some(by_id(&doc, "bogus")),
            "an invalid value is dropped (auto)"
        );
        assert_eq!(
            at(150.0, 150.0),
            Some(by_id(&doc, "vf")),
            "pointer-events=visibleFill: the unpainted interior"
        );
    }

    #[test]
    fn boxes_are_in_the_element_user_space_whatever_the_svg_size() {
        let html = "<style>body { margin: 0 }</style>\
            <svg id=s width=2 height=0 style=\"overflow: hidden\">\
            <rect id=r x=1 y=2 width=10 height=20 transform=\"translate(5 5) scale(2)\" />\
            <g id=g transform=\"translate(100 0)\"><rect width=4 height=4 /><rect x=6 y=6 width=4 height=4 /></g>\
            <text id=big y=20 font-size=16>Hello world</text><text id=small y=20 font-size=8>Hello world</text>\
            </svg><p id=p>not in an svg</p>";
        let viewport = Some(Viewport::new(200, 200, 1.0, ColorScheme::Light));
        let config = DocumentConfig {
            viewport,
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let mut bbox = |name: &str| {
            let node = by_id(&doc, name);
            doc.svg_bbox(node)
        };
        assert_eq!(
            bbox("r"),
            Some([1.0, 2.0, 10.0, 20.0]),
            "its own transform is not applied"
        );
        assert_eq!(bbox("g"), Some([0.0, 0.0, 10.0, 10.0]));
        let (big, small) = (bbox("big").unwrap(), bbox("small").unwrap());
        assert!(
            small[2] > 0.0 && (big[2] / small[2] - 2.0).abs() < 0.1,
            "text at its font size: {big:?} {small:?}"
        );
        assert_eq!(bbox("p"), None);
        assert_eq!(bbox("s"), None, "the outermost svg is not inside one");
    }
}

#[cfg(test)]
mod sprite_tests {
    use super::*;

    const PAGE: &str = concat!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink">"#,
        r##"<use href="/icons.svg#github"></use><use xlink:href="#local"></use></svg>"##
    );
    const SPRITE: &str = concat!(
        r#"<?xml version="1.0"?><svg xmlns="http://www.w3.org/2000/svg">"#,
        r#"<symbol id="github" viewBox="0 0 16 16"><path d="M0 0h16v16z"/></symbol><symbol id="x"/></svg>"#
    );

    #[test]
    fn only_uses_into_other_files_are_external() {
        assert_eq!(external_uses(PAGE), ["/icons.svg#github"]);
        assert!(external_uses("<svg xmlns=\"http://www.w3.org/2000/svg\"/>").is_empty());
    }

    #[test]
    fn the_target_is_copied_in_under_a_local_id() {
        let inlined = inline_external_uses(PAGE, |path| {
            (path == "/icons.svg").then(|| Arc::from(SPRITE))
        });
        assert!(
            inlined.contains(r##"<use href="#acde-sprite-0-github">"##),
            "{inlined}"
        );
        assert!(inlined.contains(r#"<defs><symbol id="acde-sprite-0-github" viewBox="0 0 16 16"><path d="M0 0h16v16z"/></symbol></defs></svg>"#), "{inlined}");
        assert!(!inlined.contains("symbol id=\"x\""));
        assert!(usvg::Tree::from_str(&inlined, &usvg::Options::default()).is_ok());
        assert_eq!(inline_external_uses(PAGE, |_| None), PAGE);
    }

    #[test]
    fn references_this_svg_does_not_define() {
        let source = r##"<svg><use href="#a"/><use xlink:href='#b'/><rect fill="url(#g)" stroke="url('#h')"/><g id="a"/></svg>"##;
        assert_eq!(missing_local_refs(source), ["b", "g", "h"]);
    }
}

// acrender: libacde-next #55
#[cfg(test)]
mod fit_tests {
    use super::{SvgFit, SvgImageData};

    const USE: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" width="50%" class="icon"><use href="#s"/><defs><symbol id="s" viewBox="0 0 10 10"><rect x="5" width="5" height="10"/></symbol></defs></svg>"##;

    fn parse(source: &str) -> SvgImageData {
        crate::util::parse_svg_with(source.as_bytes(), None, &Default::default()).unwrap()
    }

    #[test]
    fn strip_drops_the_root_size_only() {
        let (out, at) = SvgFit::strip(USE).unwrap();
        assert_eq!(&out[..at], "<svg");
        assert!(!out.contains("width=\"50%\""), "{out}");
        assert!(
            out.contains(r#"<rect x="5" width="5" height="10"/>"#),
            "{out}"
        );
    }

    #[test]
    fn a_fitted_svg_keeps_what_its_root_declared() {
        let unfitted = parse(USE);
        let intrinsic = unfitted.intrinsic_size();
        let fitted = unfitted.for_inline(USE, None, &Default::default(), Some((22.0, 22.0)));
        assert!(fitted.fit.is_some());
        assert_eq!(
            (fitted.tree.size().width(), fitted.tree.size().height()),
            (22.0, 22.0)
        );
        assert_eq!(
            fitted.intrinsic_size(),
            intrinsic,
            "the box never becomes the intrinsic size"
        );
        assert!(
            fitted.intrinsic_width().is_none(),
            "50% is no intrinsic width"
        );
        let again = fitted.fitted(Some((22.0, 22.0)));
        assert!(again.is_none(), "the same box: nothing to do");
        let grown = fitted.fitted(Some((40.0, 30.0))).unwrap();
        assert_eq!(
            (grown.tree.size().width(), grown.tree.size().height()),
            (40.0, 30.0)
        );
        assert_eq!(grown.intrinsic_size(), intrinsic);
    }

    #[test]
    fn an_svg_with_a_view_box_or_a_fixed_size_is_left_alone() {
        for source in [
            r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><use href="#s"/><defs><symbol id="s"><rect width="5" height="5"/></symbol></defs></svg>"##,
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="20" height="20"><use href="#s"/><defs><symbol id="s"><rect width="5" height="5"/></symbol></defs></svg>"##,
        ] {
            assert!(
                parse(source)
                    .for_inline(source, None, &Default::default(), Some((22.0, 22.0)))
                    .fit
                    .is_none(),
                "{source}"
            );
        }
    }
}
