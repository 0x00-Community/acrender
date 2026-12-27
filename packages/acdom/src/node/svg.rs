//! acrender: an SVG that a box shows, an inline `<svg>` or an image, and its intrinsic size in CSS

use std::sync::Arc;

use crate::svg::{SvgDocument, SvgTree, User};
use crate::traits::node_id::NodeId;
use kurbo::Rect;

/// What an SVG with neither sizes nor a ratio is as large as (CSS 2 §10.3.2)
const DEFAULT_SIZE: (f32, f32) = (300.0, 150.0);

/// What the root `<svg>` says of its size: what it does not say is `None`, and percentages are kept
#[derive(Debug, Clone, Copy, Default)]
pub struct SvgIntrinsicDimensions {
    pub width: Option<svgtypes::Length>,
    pub height: Option<svgtypes::Length>,
    /// The root `viewBox`, if it has one with an area
    pub view_box: Option<Rect>,
    /// The root `preserveAspectRatio` (`xMidYMid meet` when it has none)
    pub preserve_aspect_ratio: svgtypes::AspectRatio,
    /// Whether the root has a `viewBox` without a width or height, which shows nothing
    pub degenerate_view_box: bool,
}

impl SvgIntrinsicDimensions {
    fn from_attributes<'v>(attr: impl Fn(&str) -> Option<&'v str>) -> Self {
        let parse_length = |name: &str| -> Option<svgtypes::Length> {
            attr(name)?.parse::<svgtypes::Length>().ok()
        };
        // Parsed manually rather than via `svgtypes::ViewBox`, which rejects
        // zero sizes: a zero `viewBox` width/height is distinguished from an
        // invalid `viewBox` as it disables rendering of the element.
        let view_box_dims = attr("viewBox").and_then(|s| {
            let mut numbers = svgtypes::NumberListParser::from(s);
            let x = numbers.next()?.ok()?;
            let y = numbers.next()?.ok()?;
            let w = numbers.next()?.ok()?;
            let h = numbers.next()?.ok()?;
            (numbers.next().is_none() && w >= 0.0 && h >= 0.0).then_some((x, y, w, h))
        });
        let view_box = view_box_dims
            .filter(|(.., w, h)| *w > 0.0 && *h > 0.0)
            .map(|(x, y, w, h)| Rect::from_origin_size((x, y), (w, h)));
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

/// An SVG that a box shows
#[derive(Debug, Clone)]
pub struct SvgImageData {
    pub content: SvgContent,
    pub intrinsic_dimensions: SvgIntrinsicDimensions,
    /// See RasterImageData::origin_clean
    pub origin_clean: bool,
}

#[derive(Debug, Clone)]
pub enum SvgContent {
    /// An inline `<svg>`, drawn from its DOM
    Inline(Arc<InlineSvg>),
    /// An image, drawn from a document of its own
    Document(Arc<SvgDocument>),
}

/// The tree of an inline `<svg>` and the content box it was made for
#[derive(Debug)]
pub struct InlineSvg {
    pub tree: SvgTree,
    made_for: (f32, f32),
}

impl InlineSvg {
    pub(crate) fn build(doc: &mut crate::BaseDocument, svg: NodeId, content: (f32, f32)) -> Self {
        let user = User::Content(svg);
        doc.svg_files.leave(user);
        loop {
            let (tree, needs) = crate::svg::build(doc, svg, content);
            doc.svg_ledger.get_mut().set(user, needs.work);
            // a file that is there may have to be opened first; each only once
            if needs.links.is_empty() || !doc.use_svg_files(user, needs.links) {
                doc.svg_refs.set(svg, needs.uses);
                doc.svg_ledger.get_mut().set_short(svg, needs.short);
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

impl SvgImageData {
    /// An inline `<svg>`, from its element
    pub(crate) fn inline(element: &super::ElementData, svg: InlineSvg) -> Self {
        let dimensions = SvgIntrinsicDimensions::from_attributes(|name| {
            element.shown(markup5ever::LocalName::from(name))
        });
        Self {
            content: SvgContent::Inline(Arc::new(svg)),
            intrinsic_dimensions: dimensions,
            origin_clean: true,
        }
    }

    /// An image drawn from `document`
    pub(crate) fn of_document(document: SvgDocument) -> Self {
        Self {
            intrinsic_dimensions: document.dimensions(),
            content: SvgContent::Document(Arc::new(document)),
            origin_clean: true,
        }
    }

    /// The tree of an inline `<svg>`
    pub fn as_inline(&self) -> Option<&Arc<InlineSvg>> {
        match &self.content {
            SvgContent::Inline(svg) => Some(svg),
            SvgContent::Document(_) => None,
        }
    }

    /// The document of an image
    pub fn as_document(&self) -> Option<&Arc<SvgDocument>> {
        match &self.content {
            SvgContent::Inline(_) => None,
            SvgContent::Document(document) => Some(document),
        }
    }

    /// The size it has where it may be `area` large (css-images-3 §4.3, "default sizing"): what it does not
    /// say comes from its ratio, then from the area
    pub fn natural_size_in(&self, area: (f32, f32)) -> (f32, f32) {
        self.dense_size_in(area, 1.0)
    }

    /// The same when `density` of its px go to a CSS px (`srcset`): what it says is that much
    /// smaller, the area is not
    pub fn dense_size_in(&self, area: (f32, f32), density: f32) -> (f32, f32) {
        let ratio = self.viewbox_aspect_ratio();
        let width = self.intrinsic_width().map(|width| width / density);
        let height = self.intrinsic_height().map(|height| height / density);
        match (width, height, ratio) {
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

    /// The size it has where nothing says how large it may be
    pub fn intrinsic_size(&self) -> (f32, f32) {
        self.natural_size_in(DEFAULT_SIZE)
    }

    /// The same at `density` (see [`dense_size_in`](Self::dense_size_in))
    pub fn dense_size(&self, density: f32) -> (f32, f32) {
        self.dense_size_in(DEFAULT_SIZE, density)
    }

    /// The intrinsic width in CSS px, when the root says one that is not a percentage
    pub fn intrinsic_width(&self) -> Option<f32> {
        absolute_px(self.intrinsic_dimensions.width?)
    }

    /// The intrinsic height in CSS px, when the root says one that is not a percentage
    pub fn intrinsic_height(&self) -> Option<f32> {
        absolute_px(self.intrinsic_dimensions.height?)
    }

    /// The aspect ratio of the root `viewBox`
    pub fn viewbox_aspect_ratio(&self) -> Option<f32> {
        let view_box = self.intrinsic_dimensions.view_box?;
        Some((view_box.width() / view_box.height()) as f32)
    }
}

/// A length in CSS px, font-relative ones at the initial font size (an inline `<svg>` gets its used
/// size from CSS, where the attributes are presentation attributes); `None` for a percentage
fn absolute_px(length: svgtypes::Length) -> Option<f32> {
    use svgtypes::LengthUnit as U;
    let one = match length.unit {
        U::Percent => return None,
        U::None | U::Px => 1.0,
        U::Em => 16.0,
        U::Ex => 8.0,
        U::In => 96.0,
        U::Cm => 96.0 / 2.54,
        U::Mm => 96.0 / 25.4,
        U::Pt => 96.0 / 72.0,
        U::Pc => 16.0,
    };
    Some((length.number * one).max(0.0) as f32)
}

/// Finds what is shown at a point of an inline `<svg>`, as long as it is painted the same
pub struct SvgHits {
    svg: NodeId,
    painted: Arc<InlineSvg>,
}

impl SvgHits {
    pub fn is_for(&self, doc: &crate::BaseDocument, svg: NodeId) -> bool {
        self.svg == svg
            && (doc.inline_svg(svg)).is_some_and(|painted| Arc::ptr_eq(painted, &self.painted))
    }

    /// The element shown at `fx`, `fy`, fractions of the content box
    pub fn hit(&self, doc: &crate::BaseDocument, fx: f32, fy: f32) -> Option<NodeId> {
        let (w, h) = content_size(doc.get_node(self.svg)?.final_layout());
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let p = kurbo::Point::new(f64::from(fx * w), f64::from(fy * h));
        // what is in a <foreignObject> is hit as a box of the page (`Node::hit`), not in here
        let mut target = None;
        self.painted.tree.hit(p, &mut |hit| {
            if let crate::svg::SvgHit::Shape(id) = hit {
                target = Some(id);
            }
            target.is_some()
        });
        doc.get_node(target?).map(|n| n.id)
    }
}

impl crate::BaseDocument {
    pub fn svg_hits(&self, svg: NodeId) -> Option<SvgHits> {
        let painted = self.inline_svg(svg)?.clone();
        Some(SvgHits { svg, painted })
    }

    fn inline_svg(&self, svg: NodeId) -> Option<&Arc<InlineSvg>> {
        match self.get_node(svg)?.element_data()?.image_data()? {
            super::ImageData::Svg(data) => data.as_inline(),
            _ => None,
        }
    }

    /// `getBBox()` of an element of an inline `<svg>`, or of the `<svg>` itself
    pub fn svg_bbox(&self, node_id: NodeId) -> Option<[f32; 4]> {
        let svg = match self.outermost_svg(node_id) {
            Some(svg) => svg,
            None => self.inline_svg(node_id).map(|_| node_id)?,
        };
        let content = content_size(self.nodes[svg].final_layout());
        let rect = crate::svg::bounds_of(self, svg, content, node_id)?;
        Some([rect.x0, rect.y0, rect.width(), rect.height()].map(|v| v as f32))
    }

    /// The transform of an element of an inline `<svg>`, or of the outermost `<svg>` itself: from its user space,
    /// which for an `<svg>` is that of its children, to `space`; and that `<svg>`
    pub fn svg_matrix(
        &self,
        node_id: NodeId,
        space: crate::svg::Space,
    ) -> Option<(NodeId, kurbo::Affine)> {
        let svg = match self.outermost_svg(node_id) {
            Some(svg) => svg,
            None => self.inline_svg(node_id).map(|_| node_id)?,
        };
        let content = content_size(self.nodes[svg].final_layout());
        let matrix = crate::svg::matrix_of(self, svg, content, node_id, space)?;
        Some((svg, matrix))
    }

    /// How many px `1ex` and `1ch` are for the SVG element `node_id`
    pub fn svg_font_units(&self, node_id: NodeId) -> Option<[f64; 2]> {
        let style = self.svg_style(node_id)?;
        let fonts = &self.font_ctx;
        Some([
            crate::font_metrics::x_height(fonts, &style),
            crate::font_metrics::zero_advance(fonts, &style),
        ])
    }

    /// The outline of the shape `node_id` of an inline `<svg>` in its user space, one without an area too
    pub fn svg_outline(&self, node_id: NodeId) -> Option<kurbo::BezPath> {
        let svg = self.outermost_svg(node_id)?;
        let content = content_size(self.nodes[svg].final_layout());
        crate::svg::outline_of(self, svg, content, node_id)
    }

    /// The characters of the `<text>`, `<tspan>` or `<textPath>` `node_id` of an inline `<svg>`, one for each
    /// UTF-16 code unit that is addressable (SVG 2 §11.3), in its user space
    pub fn svg_characters(&self, node_id: NodeId) -> Option<Vec<crate::svg::Character>> {
        let svg = self.outermost_svg(node_id)?;
        let content = content_size(self.nodes[svg].final_layout());
        crate::svg::characters_of(self, svg, content, node_id)
    }

    /// The size of the box that the transform of an element in an inline `<svg>` is about, in its user
    /// space
    pub(crate) fn svg_transform_box(
        &self,
        node_id: NodeId,
        reference: &acss::properties::keywords::TransformBox,
    ) -> Option<(f32, f32)> {
        let svg = self.outermost_svg(node_id)?;
        let content = content_size(self.nodes[svg].final_layout());
        let rect = crate::svg::box_of(self, svg, content, node_id, reference)?;
        Some((rect.width() as f32, rect.height() as f32))
    }

    /// An element in an inline `<svg>` has no layout box: the outermost `<svg>` it is drawn in and its
    /// bounding box there, as fractions of that `<svg>`'s content box. For getBoundingClientRect and,
    /// through it, getBBox.
    pub fn svg_box(&self, node_id: NodeId) -> Option<(NodeId, [f32; 4])> {
        let svg = self.outermost_svg(node_id)?;
        let (w, h) = content_size(self.nodes[svg].final_layout());
        if w <= 0.0 || h <= 0.0 {
            return None;
        }
        let tree = &self.inline_svg(svg)?.tree;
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

    /// The outermost `<svg>` around the SVG element `node_id`, which draws it
    pub fn outermost_svg(&self, node_id: NodeId) -> Option<NodeId> {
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
}

pub(crate) fn content_size(layout: &taffy::Layout) -> (f32, f32) {
    let (border, padding) = (layout.border, layout.padding);
    let w = layout.size.width - border.left - border.right - padding.left - padding.right;
    let h = layout.size.height - border.top - border.bottom - padding.top - padding.bottom;
    (w, h)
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
        // Chrome hits "Hi." across its cells (x 10 to 83, y 145 to 214), between the glyphs too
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
        let bbox = |name: &str| {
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
        assert_eq!(
            bbox("s"),
            Some([0.0, 0.0, 110.0, 49.0]),
            "an <svg> has the box of what is in it"
        );
    }
}
