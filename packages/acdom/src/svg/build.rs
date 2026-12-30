//! The walk from an `<svg>` down: which elements are rendered, in what coordinate system, and what
//! wraps their pictures

use crate::maps::HashMap;
use std::cell::RefCell;
use std::sync::Arc;

use acde_scene::peniko::{BlendMode, Compose, Mix};
use acss::ComputedStyle;
use acss::properties::keywords::{Isolation, Overflow, PointerEvents, TransformBox, VectorEffect};
use acss::values::effects::{ComputedFilter, ComputedFilterFunction};
use acss::values::image::ImageOf;
use acss::values::shape::ClipPathOf;
use acss::values::svg::{PaintOf, UrlOrNone};
use kurbo::{Affine, Rect};
use markup5ever::{LocalName, ns};

use super::clip::MaskOn;
use super::filter::ANYWHERE;
use super::paint::{Chain, Ramp, RampOf};
use super::shape::MAX_DASHES;
use super::text::{Decorating, MAX_MARKS, MAX_STRETCHES, with_lines};
use super::units::{Along, Length, Metrics};
use super::{
    AspectRatio, Effects, Group, Item, Kind, Paint, Placement, SvgTree, User, Uses, external,
    union, view_box,
};
use crate::acss_to_kurbo::transform_about;
use crate::node::ElementData;
use crate::{BaseDocument, NodeId};

/// How many elements one tree may hold as copies (`<use>`, markers, pattern tiles, masks, clip
/// paths): references to references multiply, so a few lines can ask for billions
const MAX_COPIES: usize = 1 << 17;

/// How many path elements, and the same worth of characters and stops, those copies may have in all
const MAX_COPIED_PARTS: usize = 1 << 21;

/// What a character of a copied text is worth in path elements
const PARTS_OF_CHAR: usize = 8;

/// What a copied element, a mark on a line and a stretch of one take, in path elements
const PARTS_OF_COPY: usize = 8;
const PARTS_OF_MARK: usize = 4;
const PARTS_OF_STRETCH: usize = 8;

/// How deep elements and references may nest in one tree
const MAX_DEPTH: u32 = 512;

/// How many files may refer to one another in a row
const MAX_FILES: usize = 10;

/// What the user units and paints of an element depend on besides its style
#[derive(Clone, Copy)]
pub(super) struct Cx<'a> {
    pub metrics: Metrics<'a>,
    /// from the user space the element is placed in to the content box of the outermost `<svg>`
    pub ctm: Affine,
    /// the `<use>` this is a copy for
    pub owner: Option<NodeId>,
    /// the element is in a copy of this one: its style is computed under the given parent
    pub copy: Option<NodeId>,
    /// what `context-fill` and `context-stroke` are here
    pub context: Option<&'a ContextPaint>,
    /// the elements around it whose `text-decoration` its text has
    pub lines: Option<&'a Decorating<'a>>,
}

impl<'a> Cx<'a> {
    /// Nothing around the element
    pub fn plain(metrics: Metrics<'a>) -> Self {
        Self {
            metrics,
            ctm: Affine::IDENTITY,
            owner: None,
            copy: None,
            context: None,
            lines: None,
        }
    }
}

/// The paints of the element a marker is on, or of a `<use>`
pub(super) struct ContextPaint {
    pub fill: Named,
    pub stroke: Named,
    /// from that element's user space, which the paints are in, to the content box
    pub ctm: Affine,
}

/// What `context-fill` or `context-stroke` stands for
pub(super) enum Named {
    Paint(Option<Paint>),
    /// `currentcolor` at this opacity: the `color` of whatever is painted with it
    CurrentColor(f32),
}

pub(super) struct Builder<'d> {
    /// the document that what is being built is in: `page`, or a file it refers to
    pub doc: &'d BaseDocument,
    /// the document the tree is for
    pub page: &'d BaseDocument,
    viewport: (f64, f64),
    root_font_size: f64,
    /// what in files is referred to, there or not
    pub links: Vec<external::Link>,
    /// how many files lead to `doc`
    abroad: usize,
    /// CSS px of the content box per CSS px of its `<svg>`'s lengths
    zoom: f64,
    /// how many more elements may be copied
    copies: usize,
    /// how many more parts copies may have
    parts: usize,
    /// what of all that it had when it was made
    room: usize,
    /// something was left out as there was too much of it: no more is copied
    full: bool,
    depth: u32,
    /// the references being followed, outermost first: one that comes round again is dropped
    open: Vec<(Link, Place)>,
    /// the elements whose clips, masks and filters are being built, outermost first
    filtering: Vec<Place>,
    /// the outermost of `open` that something came round to since it was last reset
    came_round: usize,
    /// something built used `Cx::ctm`
    pub used_ctm: bool,
    /// what is built is only for its box, and built again after
    measuring: bool,
    /// the element whose box is asked for, which it has whatever its transform: one that makes it a point too
    pub measured: Option<NodeId>,
    /// something built used `Cx::context`
    pub used_context: bool,
    /// what [`Self::shared_content`] built, by element and viewport (percentages are of it)
    shared: HashMap<(Place, [u64; 2]), Arc<[Item]>>,
    /// the elements each paint server takes its attributes from
    pub chains: HashMap<Place, Chain<'d>>,
    pub ramps: HashMap<RampOf, Option<Ramp>>,
    /// what Parley lays out text with, made for the first
    pub text: Option<parley::LayoutContext<crate::node::TextBrush>>,
    /// how many more dashes and gaps strokes may have
    pub dashes: u32,
    /// how many more marks the lines of `text-decoration` may have
    pub marks: usize,
    /// how many more stretches those lines may have
    pub stretches: usize,
    /// the `<svg>` the tree is of, when it is of one
    pub root: Option<NodeId>,
    /// the CSS box whose effects are built
    of_box: Option<NodeId>,
    /// the viewport the children of `root` are in, while it is built
    pub shown: Option<Rect>,
    /// what of `page` that is drawn with
    uses: RefCell<Uses>,
    /// the `<foreignObject>`s built, wherever they are used
    pub foreign: Vec<Placement>,
}

/// A node of any document, which are told apart by their ids
pub(super) type Place = (usize, NodeId);

/// The element a link is to, and the document it is in
#[derive(Clone, Copy)]
pub(super) struct Target<'d> {
    pub doc: &'d BaseDocument,
    pub node: NodeId,
}

/// What a reference is followed for
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Link {
    /// a paint server, clip path, mask or marker: it cannot be used inside itself
    Resource,
    /// what a `<use>` shows: it cannot be shown inside itself, but a resource in it may show it anew
    Use,
}

/// What an element draws, before its transform and effects
pub(super) struct Drawn {
    pub kind: Kind,
    pub bounds: Option<Rect>,
    pub ink: Option<Rect>,
}

impl Drawn {
    /// Its stroke bounding box, in its user space
    fn stroke_box(&self) -> Option<Rect> {
        self.kind.stroke_box(self.bounds)
    }
}

impl Kind {
    /// The stroke bounding box of what has the bounding box `bounds`
    pub fn stroke_box(&self, bounds: Option<Rect>) -> Option<Rect> {
        match self {
            Kind::Group(group) => group.stroke_box(),
            Kind::Shape(shape) => shape.stroke_box(bounds),
            Kind::Text(text) => text.stroke_box(bounds),
            Kind::Image(_) | Kind::Foreign(_) => bounds,
        }
    }
}

impl Group {
    fn stroke_box(&self) -> Option<Rect> {
        self.items.iter().fold(None, |all, item| {
            let own = item.kind.stroke_box(item.bounds);
            let place = self.transform * item.transform;
            union(all, own.map(|r| place.transform_rect_bbox(r)))
        })
    }
}

/// What an `<svg>` is drawn with that may change without it
#[derive(Default)]
pub(crate) struct Needs {
    /// in files
    pub links: Vec<external::Link>,
    /// in the page
    pub uses: Uses,
    /// what the copies in it take, to be put in the page's [`super::Ledger`]
    pub work: usize,
    /// some were left out
    pub short: bool,
}

/// The tree of the `<svg>` element `svg` in a content box of `content` (CSS px, zoomed), and what it is
/// drawn with
pub(crate) fn build(doc: &BaseDocument, svg: NodeId, content: (f32, f32)) -> (SvgTree, Needs) {
    let (w, h) = (f64::from(content.0), f64::from(content.1));
    let node = &doc.nodes[svg];
    let (Some(element), Some(style)) = (node.element_data(), node.style()) else {
        return (SvgTree::empty(), Needs::default());
    };
    let zoom = f64::from(style.effective_zoom());
    if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() && zoom > 0.0) {
        return (SvgTree::empty(), Needs::default());
    }
    let mut builder = Builder::with_room(doc, doc.svg_ledger.borrow().room(User::Content(svg)));
    builder.zoom = zoom;
    builder.root = Some(svg);
    let viewport = Rect::new(0.0, 0.0, w / zoom, h / zoom);
    let Ok(view_box) = view_box(element.shown(LocalName::from("viewBox"))) else {
        return (SvgTree::empty(), Needs::default());
    };
    let aspect = AspectRatio::parse(element.shown(LocalName::from("preserveAspectRatio")));
    let is_root = || doc.try_root_element().is_some_and(|root| root.id == svg);
    let (shown, fit) = match doc.svg_image.as_deref().filter(|_| is_root()) {
        Some(view) => {
            let metrics = builder.metrics(viewport);
            let side = |name: &str, along| {
                let length = Length::parse(element.shown(LocalName::from(name))?)?;
                Some(length.resolve(metrics.basis(along), &metrics, style))
            };
            view.frame((view_box, aspect), viewport, side)
        }
        None => (
            view_box.unwrap_or(viewport),
            view_box.map_or(Affine::IDENTITY, |v| aspect.fit(v, viewport)),
        ),
    };
    if !(shown.width() > 0.0 && shown.height() > 0.0) {
        return (SvgTree::empty(), Needs::default());
    }
    builder.shown = Some(shown);
    let transform = Affine::scale(zoom) * fit;
    let cx = Cx {
        ctm: transform,
        ..Cx::plain(builder.metrics(shown))
    };
    let mut items = builder.children(svg, style, &cx);
    let foreign = builder.placements(&mut items, transform);
    let tree = SvgTree {
        transform,
        items,
        foreign,
    };
    let needs = Needs {
        work: builder.work(),
        short: builder.full,
        links: builder.links,
        uses: builder.uses.into_inner(),
    };
    (tree, needs)
}

/// Whether `url`, a mask image's, is to a `<mask>`
pub(crate) fn is_mask(doc: &BaseDocument, url: &str) -> bool {
    refers(url) && Builder::new(doc).is_mask(url)
}

/// Whether the `url` of a mask image or a `<use>` may be to an element: none is in a `data:` URL
pub(crate) fn refers(url: &str) -> bool {
    url.contains('#')
        && !url
            .get(..5)
            .is_some_and(|s| s.eq_ignore_ascii_case("data:"))
}

/// Whether `filter` refers to a `<filter>`
fn refers_to_filter(filter: &ComputedFilter) -> bool {
    (filter.0.iter()).any(|f| matches!(f, ComputedFilterFunction::Url(_)))
}

/// Whether the CSS box of `node` refers to a `<clipPath>`, `<mask>` or `<filter>`, which may not be there
pub(crate) fn box_refers(doc: &BaseDocument, node: NodeId) -> bool {
    doc.nodes[node].style().is_some_and(|style| {
        let groups = &style.groups;
        matches!(groups.clip_path(), ClipPathOf::Url(_))
            || (groups.mask_image().0.iter())
                .any(|image| matches!(image, ImageOf::Url(url) if refers(&url.href)))
            || refers_to_filter(groups.filter())
            || refers_to_filter(groups.backdrop_filter())
    })
}

/// What in files the CSS box of `node` refers to
pub(crate) fn links_of_box(doc: &BaseDocument, node: NodeId) -> Vec<external::Link> {
    // which they are does not depend on its size
    effects(doc, node, (100.0, 100.0), &|| None).map_or(Vec::new(), |(_, links)| links)
}

/// What the `<clipPath>`, `<mask>`s and `<filter>`s that the CSS box of `node` refers to do with its
/// picture and with what is behind it, in unzoomed CSS px from its border box (`size`, zoomed CSS px); none when it has none
pub(crate) fn effects_of_box(
    doc: &BaseDocument,
    node: NodeId,
    size: (f32, f32),
) -> Option<Box<Effects>> {
    let layers = || doc.box_of_layers(node);
    let (effects, _) = effects(doc, node, size, &layers)?;
    let Effects {
        filter,
        backdrop,
        clips,
        masks,
        ..
    } = &effects;
    let none = filter.is_none() && backdrop.is_none() && clips.is_empty() && masks.is_empty();
    (!none).then(|| Box::new(effects))
}

/// `layers` is the box of [`BaseDocument::box_of_layers`]. What the copies in them take, which depends on the size,
/// is put in the page's [`super::Ledger`] each time
fn effects(
    doc: &BaseDocument,
    node: NodeId,
    size: (f32, f32),
    layers: &dyn Fn() -> Option<Rect>,
) -> Option<(Effects, Vec<external::Link>)> {
    let style = doc.nodes[node].style()?;
    let groups = &style.groups;
    let zoom = f64::from(style.effective_zoom());
    let user = User::Box(node);
    if !box_refers(doc, node) || zoom.is_nan() || zoom <= 0.0 {
        doc.svg_ledger.borrow_mut().set(user, 0);
        return None;
    }
    let room = doc.svg_ledger.borrow().room(user);
    let mut builder = Builder::with_room(doc, room);
    builder.of_box = Some(node);
    let area = Rect::new(0.0, 0.0, f64::from(size.0) / zoom, f64::from(size.1) / zoom);
    let cx = Cx {
        ctm: Affine::scale(zoom),
        ..Cx::plain(builder.metrics(area))
    };
    let clip = match groups.clip_path() {
        ClipPathOf::Url(_) => builder.clip_of(style, &cx, Some(area), &|| Some(area)),
        _ => None,
    };
    let filter = match refers_to_filter(groups.filter()) {
        true => {
            let area = layers().map_or(area, |r| r.scale_from_origin(zoom.recip()));
            builder.filter_of(style, groups.filter(), &cx, Some(area), Some(ANYWHERE))
        }
        false => None,
    };
    let backdrop = match refers_to_filter(groups.backdrop_filter()) {
        true => {
            let filter = groups.backdrop_filter();
            builder.filter_of(style, filter, &cx, Some(area), Some(ANYWHERE))
        }
        false => None,
    };
    let effects = Effects {
        filter,
        backdrop,
        clips: clip.into_iter().collect(),
        masks: builder.masks_of(style, &cx, Some(area), MaskOn::Box),
        opacity: 1.0,
        blend: BlendMode::default(),
        isolate: false,
    };
    doc.svg_ledger.borrow_mut().set(user, builder.work());
    Some((effects, builder.links))
}

impl<'d> Builder<'d> {
    pub fn new(doc: &'d BaseDocument) -> Self {
        Self::with_room(doc, super::MOST_WORK)
    }

    /// One whose copies may take `room` (see [`super::Ledger`])
    fn with_room(doc: &'d BaseDocument, room: usize) -> Self {
        let (w, h) = doc.css_viewport_size();
        let root_font_size = doc
            .try_root_element()
            .and_then(|root| root.style())
            .map_or(16.0, |style| f64::from(style.font_size()));
        Self {
            doc,
            page: doc,
            viewport: (w.into(), h.into()),
            root_font_size,
            links: Vec::new(),
            abroad: 0,
            zoom: 1.0,
            copies: MAX_COPIES.min(room / PARTS_OF_COPY),
            parts: MAX_COPIED_PARTS.min(room),
            room,
            full: false,
            depth: 0,
            open: Vec::new(),
            filtering: Vec::new(),
            came_round: usize::MAX,
            used_ctm: false,
            measuring: false,
            measured: None,
            used_context: false,
            shared: HashMap::default(),
            chains: HashMap::default(),
            ramps: HashMap::default(),
            text: None,
            dashes: MAX_DASHES,
            marks: MAX_MARKS.min(room / PARTS_OF_MARK),
            stretches: MAX_STRETCHES.min(room / PARTS_OF_STRETCH),
            root: None,
            of_box: None,
            shown: None,
            uses: RefCell::default(),
            foreign: Vec::new(),
        }
    }

    /// What the copies and lines built take of the room there was
    fn work(&self) -> usize {
        let of = |most: usize, left: usize, each: usize| (most.min(self.room / each) - left) * each;
        of(MAX_COPIED_PARTS, self.parts, 1)
            + of(MAX_COPIES, self.copies, PARTS_OF_COPY)
            + of(MAX_MARKS, self.marks, PARTS_OF_MARK)
            + of(MAX_STRETCHES, self.stretches, PARTS_OF_STRETCH)
    }

    pub fn metrics(&self, viewport: Rect) -> Metrics<'d> {
        Metrics {
            viewport: (viewport.width(), viewport.height()),
            page: self.viewport,
            root_font_size: self.root_font_size,
            fonts: &self.page.font_ctx,
        }
    }

    /// The SVG element `node` is, if it is one
    pub fn svg_element(&self, node: NodeId) -> Option<&'d ElementData> {
        svg_element(self.doc, node)
    }

    /// The style of `node` under `parent` (its parent in the tree, which for a copy is not the one
    /// in the DOM)
    pub fn style(
        &self,
        node: NodeId,
        parent: &Arc<ComputedStyle>,
        copy: Option<NodeId>,
    ) -> Option<Arc<ComputedStyle>> {
        match copy {
            Some(top) if self.is_abroad() => {
                self.doc.svg_style_elsewhere(node, parent, top, self.page)
            }
            Some(top) => self.doc.svg_style_under(node, parent, top),
            None => self.own_style(node),
        }
    }

    /// The style of `node` where it is in the DOM, displayed or not (a gradient, a sprite sheet that
    /// is `display: none`)
    pub fn own_style(&self, node: NodeId) -> Option<Arc<ComputedStyle>> {
        if self.root.is_some() && !self.is_abroad() {
            self.uses.borrow_mut().read(self.doc, node);
        }
        self.doc.svg_style(node)
    }

    /// Whether the mask image `url` is a `<mask>`, not a picture; one in this document that is not
    /// there is one too
    pub fn is_mask(&mut self, url: &str) -> bool {
        url.starts_with('#')
            || refers(url) && {
                let target = self.target(url);
                let element = target.and_then(|target| svg_element(target.doc, target.node));
                element.is_some_and(|element| &*element.name.local == "mask")
            }
    }

    /// The element a `url()` in this document points at, in it or in a file (Chrome 159: of a `href`,
    /// only that of a `<use>` may be to a file)
    pub fn target(&mut self, link: &str) -> Option<Target<'d>> {
        let link = link.trim();
        link.contains('#').then(|| self.follow(link, true))?
    }

    /// The same for the `href` of a `<use>`, which shows the root element of a file without a fragment
    /// (SVG 2 §5.6), and never one in the page's own text
    pub fn shown_by(&mut self, link: &str) -> Option<Target<'d>> {
        self.follow(link, false)
    }

    fn follow(&mut self, link: &str, may_be_data: bool) -> Option<Target<'d>> {
        let link = link.trim();
        if let Some(node) = self.target_here(link) {
            return Some(Target {
                doc: self.doc,
                node,
            });
        }
        let (path, id) = link.split_once('#').unwrap_or((link, ""));
        if path.is_empty() || !may_be_data && !refers(link) && link.contains('#') {
            return None;
        }
        let mut url = match path == without_fragment(self.page.document_url.as_str()) {
            true => (*self.page.document_url).clone(),
            false => self.doc.url.resolve_relative(path)?,
        };
        url.set_fragment(None);
        for doc in [self.doc, self.page] {
            if url.as_str() == without_fragment(doc.document_url.as_str()) {
                let node = self.find(doc, id)?;
                return Some(Target { doc, node });
            }
        }
        let is_data = url.scheme() == "data";
        if is_data && !may_be_data || self.page.is_svg_image() || self.abroad >= MAX_FILES {
            return None;
        }
        let link = external::Link {
            file: url.into(),
            fragment: (!id.is_empty()).then(|| id.to_owned()),
        };
        let doc = self.page.svg_files.document(&link);
        let node = doc.and_then(|doc| match id {
            "" => Some(doc.try_root_element()?.id),
            _ => external::element(doc, id),
        });
        if !self.links.contains(&link) {
            self.links.push(link);
        }
        Some(Target {
            doc: doc?,
            node: node?,
        })
    }

    /// The element a `url()` or `href` points at when that is in this document
    pub fn target_here(&self, link: &str) -> Option<NodeId> {
        let link = link.trim();
        let id = match link.strip_prefix('#') {
            Some(id) => id,
            None => {
                let (path, id) = link.split_once('#')?;
                let own = without_fragment(self.doc.document_url.as_str());
                if path != own {
                    let mut url = self.doc.url.resolve_relative(path)?;
                    url.set_fragment(None);
                    if url.as_str() != own {
                        return None;
                    }
                }
                id
            }
        };
        self.find(self.doc, id)
    }

    /// The element the fragment `id` names in `doc`
    fn find(&self, doc: &'d BaseDocument, id: &str) -> Option<NodeId> {
        let user = (self.root.or(self.of_box)).filter(|_| std::ptr::eq(doc, self.page));
        let Some(user) = user else {
            return external::element(doc, id);
        };
        let node = external::element_near(doc, user, id);
        if let Some(root) = self.root {
            self.uses.borrow_mut().refer(doc, root, id, node);
        }
        // (what is skipped with something the drawing is not in is not there for it, as in Chrome 159)
        node.filter(|&node| !doc.is_skipped_apart_from(node, user))
    }

    /// The size `content` that the content box of `svg` has is one something built depends on
    pub(super) fn sized_by(&self, svg: NodeId, content: (f32, f32)) {
        self.uses.borrow_mut().measure(svg, content);
    }

    /// Whether what is being built is in a file, not in the document the tree is for
    pub fn is_abroad(&self) -> bool {
        !std::ptr::eq(self.doc, self.page)
    }

    /// Runs `then` in the document `doc`
    pub fn within<T>(&mut self, doc: &'d BaseDocument, then: impl FnOnce(&mut Self) -> T) -> T {
        if std::ptr::eq(doc, self.doc) {
            return then(self);
        }
        let here = std::mem::replace(&mut self.doc, doc);
        self.abroad += 1;
        let out = then(self);
        self.abroad -= 1;
        self.doc = here;
        out
    }

    /// Whether following a reference to `node` would never end. Such a reference is as if it were not
    /// there, as browsers do
    pub fn comes_round(&mut self, link: Link, node: NodeId) -> bool {
        let place = (self.doc.id(), node);
        let known = self
            .open
            .iter()
            .rposition(|(kind, other)| *kind == link && *other == place);
        let inside = |at: &usize| match link {
            Link::Resource => true,
            Link::Use => self.open[*at..].iter().all(|(kind, _)| *kind == Link::Use),
        };
        let known = known.filter(inside);
        if let Some(at) = known {
            self.came_round = self.came_round.min(at);
        }
        known.is_some()
    }

    /// Runs `follow` while the reference to `node` is being followed; nothing when it already is
    pub fn following<T>(
        &mut self,
        link: Link,
        node: NodeId,
        follow: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        if self.depth >= MAX_DEPTH || self.comes_round(link, node) {
            return None;
        }
        self.open.push((link, (self.doc.id(), node)));
        self.depth += 1;
        let out = follow(self);
        self.depth -= 1;
        self.open.pop();
        out
    }

    pub fn may_go_deeper(&self) -> bool {
        self.depth < MAX_DEPTH
    }

    /// Runs `within` one level further down
    pub fn deeper<T>(&mut self, within: impl FnOnce(&mut Self) -> T) -> T {
        self.depth += 1;
        let out = within(self);
        self.depth -= 1;
        out
    }

    /// Whether another element may be copied
    pub fn may_copy(&mut self) -> bool {
        match self.copies.checked_sub(1) {
            Some(left) if !self.full => {
                self.copies = left;
                true
            }
            _ => self.is_full(),
        }
    }

    /// Notes that no more is copied: what is left out may take long to find out about, again and again, and is
    /// counted as if it were there
    fn is_full(&mut self) -> bool {
        self.parts = 0;
        if !std::mem::replace(&mut self.full, true) {
            log::warn!("an SVG refers to too much too often: the rest is left out");
        }
        false
    }

    /// Whether what is being built is for something that refers to it
    fn is_copy(&self) -> bool {
        !(self.open.is_empty() && self.filtering.is_empty())
    }

    /// Whether there may be `parts` more path elements in what is being built: in a copy, only so
    /// many, all copies together
    pub fn may_have(&mut self, parts: usize) -> bool {
        !self.is_copy() || self.pay(parts)
    }

    /// The same for what multiplies wherever it is
    pub fn pay(&mut self, parts: usize) -> bool {
        match self.parts.checked_sub(parts) {
            Some(left) if !self.full => {
                self.parts = left;
                true
            }
            _ => self.is_full(),
        }
    }

    /// The same for the text written in `node`, before it is gone through
    pub fn may_have_written(&mut self, node: NodeId) -> bool {
        if !self.is_copy() {
            return true;
        }
        let mut open = vec![node];
        while let Some(node) = open.pop() {
            let node = &self.doc.nodes[node];
            let text = node.text_data().map_or(0, |text| text.content.len());
            // (where its characters are, and the path they are on)
            let attributes = node.element_data().map_or(0, |element| {
                let own = element.attrs().iter().map(|a| a.value.len());
                let animated = element.animated.iter().flatten().map(|(_, v)| v.len());
                own.chain(animated).sum()
            });
            if !self.pay(PARTS_OF_COPY + (text + attributes) / PARTS_OF_CHAR) {
                return false;
            }
            open.extend(&node.children);
        }
        true
    }

    /// The same for `chars` characters of text
    pub fn may_have_chars(&mut self, chars: usize) -> bool {
        self.may_have(chars.saturating_mul(PARTS_OF_CHAR))
    }

    /// The rendered children of `node`
    pub fn children(&mut self, node: NodeId, style: &Arc<ComputedStyle>, cx: &Cx<'_>) -> Vec<Item> {
        let doc = self.doc;
        let children = &doc.nodes[node].children;
        if !self.may_have(children.len()) {
            return Vec::new();
        }
        let mut out = Vec::with_capacity(children.len());
        with_lines(style, cx, |cx| {
            for &child in children {
                out.extend(self.element(child, style, cx));
            }
        });
        out
    }

    /// The content of a pattern or mask, built once for all that use it; `None` for one inside itself
    pub fn shared_content(
        &mut self,
        node: NodeId,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Arc<[Item]>> {
        let (w, h) = cx.metrics.viewport;
        let key = ((self.doc.id(), node), [w.to_bits(), h.to_bits()]);
        if let Some(items) = self.shared.get(&key) {
            return Some(items.clone());
        }
        let used = std::mem::take(&mut self.used_ctm);
        let round = std::mem::replace(&mut self.came_round, usize::MAX);
        let own = self.open.len();
        let items = self.following(Link::Resource, node, |this| {
            Some(this.children(node, style, cx))
        });
        // what was left out because of where this is used is not left out everywhere
        let depends = self.used_ctm || self.came_round < own;
        self.used_ctm |= used;
        self.came_round = self.came_round.min(round);
        let items: Arc<[Item]> = items?.into();
        if !depends {
            self.shared.insert(key, items.clone());
        }
        Some(items)
    }

    /// One element and what is in it, when it is rendered
    pub fn element(
        &mut self,
        node: NodeId,
        parent: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Item> {
        let element = self.svg_element(node)?;
        let tag = &*element.name.local;
        let rendered = matches!(
            tag,
            "g" | "a"
                | "svg"
                | "switch"
                | "use"
                | "path"
                | "rect"
                | "circle"
                | "ellipse"
                | "line"
                | "polyline"
                | "polygon"
                | "text"
                | "image"
                | "foreignObject"
        );
        if !rendered || self.depth >= MAX_DEPTH || !self.passes_conditions(element) {
            return None;
        }
        if self.is_copy() && !self.may_copy() {
            return None;
        }
        let style = self.style(node, parent, cx.copy)?;
        if style.is_display_none() {
            return None;
        }
        self.depth += 1;
        let item = self.item(node, &style, cx, |this, cx| match tag {
            "g" | "a" => {
                let items = this.children(node, &style, cx);
                Some(this.group(None, Affine::IDENTITY, items))
            }
            "switch" => this.switch(node, &style, cx),
            "svg" => this.nested(node, element, &style, cx, None),
            "use" => this.instance(node, element, &style, cx),
            "text" => this.text(node, element, &style, cx),
            "image" => this.image(element, &style, cx),
            "foreignObject" => this.foreign(node, &style, cx),
            _ => this.shape(node, element, &style, cx),
        });
        self.depth -= 1;
        item
    }

    /// The transform of `node` about `reference`; nothing when it leaves nothing of it to see
    #[inline(never)]
    fn placed(
        &mut self,
        node: NodeId,
        style: &ComputedStyle,
        reference: Rect,
        viewport: Rect,
    ) -> Option<Affine> {
        let own = transform_about(style, reference).unwrap_or_default();
        let transform = self.motion(node, viewport) * own;
        match invertible(transform) {
            true => Some(transform),
            false if self.measured == Some(node) => Some(Affine::IDENTITY),
            false => None,
        }
    }

    /// The transform that `<animateMotion>` gives `node`, over that of its style
    pub fn motion(&mut self, node: NodeId, viewport: Rect) -> Affine {
        let doc = self.doc;
        super::smil::motion_transform(doc.svg_motions(node), |path| {
            let style = self.own_style(path)?;
            let element = self.svg_element(path)?;
            if !self.pay(super::shape::written(element, &style)) {
                return None;
            }
            let metrics = self.metrics(viewport);
            Some(super::shape::outline(element, &style, &metrics, true)?.path)
        })
    }

    /// The item of `node`, drawn by `draw` in its user space
    pub fn item(
        &mut self,
        node: NodeId,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        mut draw: impl FnMut(&mut Self, &Cx<'_>) -> Option<Drawn>,
    ) -> Option<Item> {
        let groups = &style.groups;
        let (w, h) = cx.metrics.viewport;
        let of_box = match groups.transform_box() {
            TransformBox::ViewBox => None,
            other => transform_about(style, Rect::new(0.0, 0.0, 1.0, 1.0)).map(|_| *other),
        };
        let within = |transform: Affine| Cx {
            ctm: cx.ctm * transform,
            ..*cx
        };
        let (transform, drawn) = match of_box {
            None => {
                let view = Rect::new(0.0, 0.0, w, h);
                let transform = self.placed(node, style, view, view)?;
                (transform, draw(self, &within(transform))?)
            }
            // the box is only known once the content is there
            Some(reference) => {
                let used = std::mem::take(&mut self.used_ctm);
                let measuring = std::mem::replace(&mut self.measuring, true);
                let drawn = draw(self, cx);
                self.measuring = measuring;
                // were it drawn again for a box around it too, what is in n boxes would be drawn 2^n times
                let again = self.used_ctm && !measuring;
                self.used_ctm |= used;
                let drawn = drawn?;
                let reference = match reference {
                    TransformBox::StrokeBox | TransformBox::BorderBox => drawn.stroke_box(),
                    _ => drawn.bounds,
                };
                let reference = reference.unwrap_or(Rect::ZERO);
                let view = Rect::new(0.0, 0.0, w, h);
                let transform = self.placed(node, style, reference, view)?;
                match again {
                    true => (transform, draw(self, &within(transform))?),
                    false => (transform, drawn),
                }
            }
        };
        // shown by its own filter it has none
        let place = (self.doc.id(), node);
        let filters = !self.filtering.contains(&place);
        self.filtering.push(place);
        let effects = self.effects((node, style), &within(transform), &drawn, filters);
        self.filtering.pop();
        let filter = effects.as_ref().and_then(|e| e.filter.as_ref());
        let ink = filter.map_or(drawn.ink, |filter| Some(filter.region));
        let mut kind = drawn.kind;
        if let Kind::Group(group) = &mut kind {
            group.takes_all = crate::node::pointer_events(style) == PointerEvents::BoundingBox;
        }
        Some(Item {
            node,
            owner: cx.owner.unwrap_or(node),
            transform,
            bounds: drawn.bounds,
            ink,
            effects,
            kind,
        })
    }

    /// What wraps the picture of an element styled `style`
    #[inline(never)]
    pub fn effects(
        &mut self,
        (node, style): (NodeId, &Arc<ComputedStyle>),
        cx: &Cx<'_>,
        drawn: &Drawn,
        filters: bool,
    ) -> Option<Box<Effects>> {
        let groups = &style.groups;
        let clips: Vec<_> = self
            .clip_of(style, cx, drawn.bounds, &|| drawn.stroke_box())
            .into_iter()
            .collect();
        let on = MaskOn::Element(node, &|| drawn.stroke_box());
        let masks = self.masks_of(style, cx, drawn.bounds, on);
        let filter = match filters {
            true => {
                let ink = match drawn.kind.holds_boxes() {
                    true => Some(ANYWHERE),
                    false => drawn.ink,
                };
                self.filter_of(style, groups.filter(), cx, drawn.bounds, ink)
            }
            false => None,
        };
        let opacity = groups.opacity().0.clamp(0.0, 1.0);
        let blend = crate::blend::blend(*groups.mix_blend_mode());
        let isolate = *groups.isolation() == Isolation::Isolate;
        let plain = blend == BlendMode::new(Mix::Normal, Compose::SrcOver);
        if clips.is_empty()
            && masks.is_empty()
            && filter.is_none()
            && opacity >= 1.0
            && plain
            && !isolate
        {
            return None;
        }
        Some(Box::new(Effects {
            filter,
            backdrop: None,
            clips,
            masks,
            opacity,
            blend,
            isolate,
        }))
    }

    /// `items` in a coordinate system and viewport of their own
    pub fn group(&self, clip: Option<Rect>, transform: Affine, items: Vec<Item>) -> Drawn {
        let of = |rect: fn(&Item) -> Option<Rect>| {
            items.iter().fold(None, |all, item| {
                let place = transform * item.transform;
                union(all, rect(item).map(|r| place.transform_rect_bbox(r)))
            })
        };
        let bounds = of(|item| item.bounds);
        let ink = of(|item| item.ink);
        let holds_boxes = items.iter().any(|item| item.kind.holds_boxes());
        // one that cuts nothing off is not worth a layer
        let clip =
            clip.filter(|clip| holds_boxes || ink.is_some_and(|ink| !clip.contains_rect(ink)));
        let ink = match clip {
            Some(clip) => ink.map(|r| r.intersect(clip)),
            None => ink,
        };
        Drawn {
            kind: Kind::Group(Group {
                clip,
                transform,
                items,
                holds_boxes,
                takes_all: false,
            }),
            bounds,
            ink,
        }
    }

    #[inline(never)]
    fn switch(&mut self, node: NodeId, style: &Arc<ComputedStyle>, cx: &Cx<'_>) -> Option<Drawn> {
        let doc = self.doc;
        if !self.may_have(doc.nodes[node].children.len()) {
            return None;
        }
        let chosen = chosen_of(doc, node, |child| self.svg_element(child))?;
        let shown = with_lines(style, cx, |cx| self.element(chosen, style, cx));
        let items = shown.into_iter().collect();
        Some(self.group(None, Affine::IDENTITY, items))
    }

    pub(super) fn passes_conditions(&self, element: &ElementData) -> bool {
        passes_conditions(self.doc, element)
    }

    /// The viewport a `<svg>` or `<symbol>` makes for its content; `size` is what a `<use>` gives it
    #[inline(never)]
    fn nested(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        size: Option<(Option<f64>, Option<f64>)>,
    ) -> Option<Drawn> {
        let groups = &style.groups;
        let (w, h) = cx.metrics.viewport;
        let given = size.unwrap_or_default();
        let own = Self::sides(element, style, &cx.metrics);
        let width = given.0.or(own.0).unwrap_or(w);
        let height = given.1.or(own.1).unwrap_or(h);
        let (x, y) = (
            f64::from(groups.x().resolve(w as f32)),
            f64::from(groups.y().resolve(h as f32)),
        );
        if !(width > 0.0 && height > 0.0) {
            return None;
        }
        let viewport = Rect::new(x, y, x + width, y + height);
        self.viewport(node, element, style, cx, viewport)
    }

    /// The content of `element` in the viewport `viewport` of its user space, fitted by its `viewBox`
    pub fn viewport(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        viewport: Rect,
    ) -> Option<Drawn> {
        let view_box = view_box(element.shown(LocalName::from("viewBox"))).ok()?;
        let aspect = AspectRatio::parse(element.shown(LocalName::from("preserveAspectRatio")));
        let fit = match view_box {
            Some(view_box) => aspect.fit(view_box, viewport),
            None => Affine::translate(viewport.origin().to_vec2()),
        };
        let inner = Cx {
            metrics: self.metrics(view_box.unwrap_or(viewport)),
            ctm: cx.ctm * fit,
            ..*cx
        };
        let items = self.children(node, style, &inner);
        Some(self.group(
            clips_overflow(element, style).then_some(viewport),
            fit,
            items,
        ))
    }

    /// The `width` and `height` attributes of a nested `<svg>`, a `<symbol>` or a `<use>`, where the
    /// properties do not apply; `None` when missing, `auto` or invalid
    pub fn sides(
        element: &ElementData,
        style: &ComputedStyle,
        metrics: &Metrics<'_>,
    ) -> (Option<f64>, Option<f64>) {
        let side = |name: &str, along| {
            let length = element.shown(LocalName::from(name)).and_then(Length::parse);
            length
                .map(|length| length.resolve(metrics.basis(along), metrics, style))
                .filter(|side| *side >= 0.0)
        };
        (side("width", Along::X), side("height", Along::Y))
    }

    /// What a `<use>` shows
    #[inline(never)]
    fn instance(
        &mut self,
        node: NodeId,
        element: &'d ElementData,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
    ) -> Option<Drawn> {
        let Target { doc, node: target } = self.shown_by(super::href(element)?)?;
        // a `<use>` of an element around it would never end
        let is_here = std::ptr::eq(doc, self.doc);
        let mut around = is_here.then_some(node);
        while let Some(ancestor) = around {
            if ancestor == target {
                return None;
            }
            around = self.doc.nodes[ancestor].parent;
        }
        let shown = svg_element(doc, target)?;
        let tag = &*shown.name.local;
        let groups = &style.groups;
        let (w, h) = cx.metrics.viewport;
        let place = Affine::translate((
            f64::from(groups.x().resolve(w as f32)),
            f64::from(groups.y().resolve(h as f32)),
        ));
        let size = Self::sides(element, style, &cx.metrics);
        let context = self.context_of(style, cx, None);
        let mut inner = Cx {
            ctm: cx.ctm * place,
            owner: Some(cx.owner.unwrap_or(node)),
            copy: Some(target),
            context: Some(&context),
            ..*cx
        };
        let used = std::mem::take(&mut self.used_context);
        let taken = match is_here {
            true => style.clone(),
            false => absolute(style, self.doc),
        };
        let mut item = self.within(doc, |this| {
            this.following(Link::Use, target, |this| {
                this.copy(target, shown, tag, &taken, &inner, size)
            })
        });
        let depends = std::mem::replace(&mut self.used_context, used);
        let boxed;
        if depends && self.context_needs_bounds(style) {
            let bounds = item
                .as_ref()
                .and_then(|i| Some((place * i.transform).transform_rect_bbox(i.bounds?)));
            boxed = self.context_of(style, cx, bounds);
            inner.context = Some(&boxed);
            item = self.within(doc, |this| {
                this.following(Link::Use, target, |this| {
                    this.copy(target, shown, tag, &taken, &inner, size)
                })
            });
        }
        Some(self.group(None, place, item.into_iter().collect()))
    }

    fn copy(
        &mut self,
        target: NodeId,
        shown: &'d ElementData,
        tag: &str,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        size: (Option<f64>, Option<f64>),
    ) -> Option<Item> {
        if !matches!(tag, "symbol" | "svg") {
            return with_lines(style, cx, |cx| self.element(target, style, cx));
        }
        if !self.may_copy() {
            return None;
        }
        let own = self.style(target, style, Some(target))?;
        if own.is_display_none() {
            return None;
        }
        self.item(target, &own, cx, |this, cx| {
            this.nested(target, shown, &own, cx, Some(size))
        })
    }

    /// A length attribute that is not a property, in user units
    pub fn length(
        &self,
        element: &ElementData,
        name: &str,
        along: Along,
        default: Length,
        metrics: &Metrics<'_>,
        style: &ComputedStyle,
    ) -> f64 {
        element
            .shown(LocalName::from(name))
            .and_then(Length::parse)
            .unwrap_or(default)
            .resolve(metrics.basis(along), metrics, style)
    }

    /// When strokes under `style` do not scale, the transform from the user space of `cx` to where they
    /// are drawn: the content box in unzoomed CSS px. Notes that the tree now depends on where it is
    pub fn non_scaling(&mut self, style: &ComputedStyle, cx: &Cx<'_>) -> Option<Affine> {
        let fixed = *style.groups.vector_effect() == VectorEffect::NonScalingStroke;
        self.used_ctm |= fixed;
        fixed.then(|| Affine::scale(1.0 / self.zoom) * cx.ctm)
    }
}

/// `style` with its inherited links resolved against `doc`: they are to what they are to there,
/// whatever document inherits them (css-scoping-1 §3.5)
fn absolute(style: &Arc<ComputedStyle>, doc: &BaseDocument) -> Arc<ComputedStyle> {
    let groups = &style.groups;
    let paints = [groups.fill(), groups.stroke()];
    let markers = [
        groups.marker_start(),
        groups.marker_mid(),
        groups.marker_end(),
    ];
    if !paints.iter().any(|paint| matches!(paint, PaintOf::Url(..)))
        && markers.iter().all(|marker| **marker == UrlOrNone::None)
    {
        return style.clone();
    }
    let resolve = |href: &mut String| {
        if href.starts_with('#') {
            href.insert_str(0, without_fragment(doc.document_url.as_str()));
        } else if let Some(url) = doc.url.resolve_relative(href) {
            *href = url.into();
        }
    };
    let mut style = ComputedStyle::clone(style);
    let own = Arc::make_mut(&mut style.groups.inherited_svg);
    for paint in [&mut own.fill, &mut own.stroke] {
        if let PaintOf::Url(url, _) = paint {
            resolve(&mut url.href);
        }
    }
    for marker in [
        &mut own.marker_start,
        &mut own.marker_mid,
        &mut own.marker_end,
    ] {
        if let UrlOrNone::Url(url) = marker {
            resolve(&mut url.href);
        }
    }
    Arc::new(style)
}

fn without_fragment(url: &str) -> &str {
    url.split_once('#').map_or(url, |(url, _)| url)
}

/// The SVG element `node` is in `doc`, if it is one
pub(super) fn svg_element(doc: &BaseDocument, node: NodeId) -> Option<&ElementData> {
    let element = doc.nodes.get(node)?.element_data()?;
    (element.name.ns == ns!(svg)).then_some(element)
}

/// Whether what leaves the viewport of an element is cut off
pub(super) fn clips_overflow(element: &ElementData, style: &ComputedStyle) -> bool {
    let cut = |o: &Overflow| match o {
        Overflow::Visible => false,
        // on what is not an `<svg>` it is `visible` (SVG 2 §3.7, svgwg issue 1072; Chrome 159 cuts
        // off no inner `<svg>` either)
        Overflow::Auto => &*element.name.local == "svg",
        Overflow::Hidden | Overflow::Clip | Overflow::Scroll => true,
    };
    cut(style.groups.overflow_x()) || cut(style.groups.overflow_y())
}

pub(super) fn invertible(transform: Affine) -> bool {
    let determinant = transform.determinant();
    determinant != 0.0 && transform.is_finite()
}

/// `requiredExtensions` and `systemLanguage` (SVG 2 §5.8)
fn passes_conditions(doc: &BaseDocument, element: &ElementData) -> bool {
    if let Some(extensions) = element.shown(LocalName::from("requiredExtensions")) {
        let known = |name: &str| {
            matches!(
                name,
                "http://www.w3.org/1999/xhtml" | "http://www.w3.org/1998/Math/MathML"
            )
        };
        let mut extensions = extensions.split_ascii_whitespace().peekable();
        if extensions.peek().is_none() || !extensions.all(known) {
            return false;
        }
    }
    let Some(languages) = element.shown(LocalName::from("systemLanguage")) else {
        return true;
    };
    let own = doc.nodes.default_lang.as_deref().unwrap_or("en");
    languages.split(',').map(str::trim).any(|wanted| {
        // a tag, or a prefix of one that ends at a `-`
        let prefix = |long: &str, short: &str| {
            long.get(..short.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(short))
                && matches!(long.as_bytes().get(short.len()), None | Some(b'-'))
        };
        !wanted.is_empty() && (prefix(wanted, own) || prefix(own, wanted))
    })
}

pub(super) fn is_switch(doc: &BaseDocument, node: NodeId) -> bool {
    svg_element(doc, node).is_some_and(|e| &*e.name.local == "switch")
}

/// The child of the `<switch>` `node` that is shown
fn chosen_of<'d>(
    doc: &'d BaseDocument,
    node: NodeId,
    element: impl Fn(NodeId) -> Option<&'d ElementData>,
) -> Option<NodeId> {
    doc.nodes[node].children.iter().copied().find(|&child| {
        element(child).is_some_and(|e| {
            !matches!(&*e.name.local, "title" | "desc" | "metadata" | "defs")
                && passes_conditions(doc, e)
        })
    })
}

/// Whether `node` and all it is in pass the conditions on them, and are what a `<switch>` chooses
pub(super) fn is_chosen(doc: &BaseDocument, node: NodeId) -> bool {
    let mut at = Some(node);
    while let Some((node, element)) = at.and_then(|node| Some((node, svg_element(doc, node)?))) {
        if !passes_conditions(doc, element) {
            return false;
        }
        at = doc.nodes[node].parent;
        if let Some(switch) = at.filter(|&parent| is_switch(doc, parent))
            && chosen_of(doc, switch, |child| svg_element(doc, child)) != Some(node)
        {
            return false;
        }
    }
    true
}
