//! The walk from an `<svg>` down: which elements are rendered, in what coordinate system, and what
//! wraps their pictures

use std::collections::HashMap;
use std::sync::Arc;

use acde_scene::peniko::{BlendMode, Compose, Mix};
use acss::ComputedStyle;
use acss::properties::keywords::{Isolation, Overflow, TransformBox, VectorEffect};
use acss::values::effects::ComputedFilterFunction;
use acss::values::image::ImageOf;
use acss::values::shape::ClipPathOf;
use kurbo::{Affine, Rect};
use markup5ever::{LocalName, ns};

use super::text::{Decorating, MAX_MARKS, with_lines};
use super::units::{Along, Length, Metrics};
use super::{
    AspectRatio, Effects, Group, Item, Kind, Paint, Placement, SvgTree, style, union, view_box,
};
use crate::acss_to_kurbo::transform_about;
use crate::node::ElementData;
use crate::{BaseDocument, NodeId};

/// How many elements one tree may hold as copies (`<use>`, markers, pattern tiles, masks, clip
/// paths): references to references multiply, so a few lines can ask for billions
const MAX_COPIES: u32 = 1 << 17;

/// How deep elements and references may nest in one tree
const MAX_DEPTH: u32 = 512;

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
    pub doc: &'d BaseDocument,
    page: (f64, f64),
    root_font_size: f64,
    /// CSS px of the content box per CSS px of its `<svg>`'s lengths
    zoom: f64,
    copies: u32,
    depth: u32,
    /// the references being followed, outermost first: one that comes round again is dropped
    open: Vec<(Link, NodeId)>,
    /// the outermost of `open` that something came round to since it was last reset
    came_round: usize,
    /// something built used `Cx::ctm`
    pub used_ctm: bool,
    /// something built used `Cx::context`
    pub used_context: bool,
    /// what [`Self::shared_content`] built, by element and viewport (percentages are of it)
    shared: HashMap<(NodeId, [u64; 2]), Arc<[Item]>>,
    /// what Parley lays out text with, made for the first
    pub text: Option<parley::LayoutContext<crate::node::TextBrush>>,
    /// how many more marks the lines of `text-decoration` may have
    pub marks: usize,
    /// the `<svg>` the tree is of, when it is of one
    pub root: Option<NodeId>,
    /// the `<foreignObject>`s built, wherever they are used
    pub foreign: Vec<Placement>,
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
        match &self.kind {
            Kind::Group(group) => group.stroke_box(),
            Kind::Shape(shape) => shape.stroke_box(self.bounds),
            Kind::Text(text) => text.stroke_box(self.bounds),
            Kind::Image(_) | Kind::Foreign(_) => self.bounds,
        }
    }
}

impl Group {
    fn stroke_box(&self) -> Option<Rect> {
        self.items.iter().fold(None, |all, item| {
            let own = match &item.kind {
                Kind::Group(group) => group.stroke_box(),
                Kind::Shape(shape) => shape.stroke_box(item.bounds),
                Kind::Text(text) => text.stroke_box(item.bounds),
                Kind::Image(_) | Kind::Foreign(_) => item.bounds,
            };
            let place = self.transform * item.transform;
            union(all, own.map(|r| place.transform_rect_bbox(r)))
        })
    }
}

/// The tree of the `<svg>` element `svg` in a content box of `content` (CSS px, zoomed)
pub(crate) fn build(doc: &BaseDocument, svg: NodeId, content: (f32, f32)) -> SvgTree {
    let (w, h) = (f64::from(content.0), f64::from(content.1));
    let node = &doc.nodes[svg];
    let (Some(element), Some(style)) = (node.element_data(), node.style()) else {
        return SvgTree::empty();
    };
    let zoom = f64::from(style.effective_zoom());
    if !(w > 0.0 && h > 0.0 && w.is_finite() && h.is_finite() && zoom > 0.0) {
        return SvgTree::empty();
    }
    let mut builder = Builder::new(doc);
    builder.zoom = zoom;
    builder.root = Some(svg);
    let viewport = Rect::new(0.0, 0.0, w / zoom, h / zoom);
    let Ok(view_box) = view_box(element.attr(LocalName::from("viewBox"))) else {
        return SvgTree::empty();
    };
    let aspect = AspectRatio::parse(element.attr(LocalName::from("preserveAspectRatio")));
    let is_root = || doc.try_root_element().is_some_and(|root| root.id == svg);
    let (shown, fit) = match doc.svg_image.as_deref().filter(|_| is_root()) {
        Some(view) => {
            let metrics = builder.metrics(viewport);
            let side = |name: &str, along| {
                let length = Length::parse(element.attr(LocalName::from(name))?)?;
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
        return SvgTree::empty();
    }
    let transform = Affine::scale(zoom) * fit;
    let cx = Cx {
        ctm: transform,
        ..Cx::plain(builder.metrics(shown))
    };
    let mut items = builder.children(svg, style, &cx);
    let foreign = builder.placements(&mut items, transform);
    SvgTree {
        transform,
        items,
        foreign,
    }
}

/// What the `<clipPath>`, `<mask>`s and `<filter>` that the CSS box of `node` refers to do with its
/// picture, in unzoomed CSS px from its border box (`size`, zoomed CSS px); none when it has none
pub(crate) fn effects_of_box(
    doc: &BaseDocument,
    node: NodeId,
    size: (f32, f32),
) -> Option<Box<Effects>> {
    let style = doc.nodes[node].style()?;
    let groups = &style.groups;
    let refers = matches!(groups.clip_path(), ClipPathOf::Url(_))
        || (groups.mask_image().0.iter())
            .any(|image| matches!(image, ImageOf::Url(url) if url.href.starts_with('#')))
        || (groups.filter().0.iter()).any(|f| matches!(f, ComputedFilterFunction::Url(_)));
    let zoom = f64::from(style.effective_zoom());
    if !refers || zoom.is_nan() || zoom <= 0.0 {
        return None;
    }
    let mut builder = Builder::new(doc);
    let area = Rect::new(0.0, 0.0, f64::from(size.0) / zoom, f64::from(size.1) / zoom);
    let cx = Cx {
        ctm: Affine::scale(zoom),
        ..Cx::plain(builder.metrics(area))
    };
    let clip = match groups.clip_path() {
        ClipPathOf::Url(_) => builder.clip_of(style, &cx, Some(area), &|| Some(area)),
        _ => None,
    };
    let filter =
        match (groups.filter().0.iter()).any(|f| matches!(f, ComputedFilterFunction::Url(_))) {
            true => builder.filter_of(style, &cx, Some(area), Some(area)),
            false => None,
        };
    Some(Box::new(Effects {
        filter,
        clips: clip.into_iter().collect(),
        masks: builder.masks_of(style, &cx, Some(area), true),
        opacity: 1.0,
        blend: BlendMode::default(),
        isolate: false,
    }))
}

impl<'d> Builder<'d> {
    pub fn new(doc: &'d BaseDocument) -> Self {
        let scale = doc.viewport.scale_f64();
        let (w, h) = doc.viewport.window_size;
        let root_font_size = doc
            .try_root_element()
            .and_then(|root| root.style())
            .map_or(16.0, |style| f64::from(style.font_size()));
        Self {
            doc,
            page: (f64::from(w) / scale, f64::from(h) / scale),
            root_font_size,
            zoom: 1.0,
            copies: 0,
            depth: 0,
            open: Vec::new(),
            came_round: usize::MAX,
            used_ctm: false,
            used_context: false,
            shared: HashMap::new(),
            text: None,
            marks: MAX_MARKS,
            root: None,
            foreign: Vec::new(),
        }
    }

    pub fn metrics(&self, viewport: Rect) -> Metrics<'d> {
        Metrics {
            viewport: (viewport.width(), viewport.height()),
            page: self.page,
            root_font_size: self.root_font_size,
            fonts: &self.doc.font_ctx,
        }
    }

    /// The SVG element `node` is, if it is one
    pub fn svg_element(&self, node: NodeId) -> Option<&'d ElementData> {
        let element = self.doc.nodes.get(node)?.element_data()?;
        (element.name.ns == ns!(svg)).then_some(element)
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
            Some(top) => self.doc.svg_style_under(node, parent, top),
            None => self.own_style(node),
        }
    }

    /// The style of `node` where it is in the DOM, displayed or not (a gradient, a sprite sheet that
    /// is `display: none`)
    pub fn own_style(&self, node: NodeId) -> Option<Arc<ComputedStyle>> {
        self.doc.svg_style(node)
    }

    /// The element a `url()` or `href` in this document points at
    pub fn target(&self, link: &str) -> Option<NodeId> {
        let link = link.trim();
        let id = match link.strip_prefix('#') {
            Some(id) => id,
            None => {
                let (path, id) = link.split_once('#')?;
                let mut own = (*self.doc.url).clone();
                own.set_fragment(None);
                if self.doc.url.resolve_relative(path)? != own {
                    return None;
                }
                id
            }
        };
        if id.is_empty() {
            return None;
        }
        self.doc.get_element_by_id(id).or_else(|| {
            let decoded = percent_encoding::percent_decode_str(id)
                .decode_utf8()
                .ok()?;
            self.doc.get_element_by_id(&decoded)
        })
    }

    /// Whether following a reference to `node` would never end. Such a reference is as if it were not
    /// there, as browsers do
    pub fn comes_round(&mut self, link: Link, node: NodeId) -> bool {
        let known = self
            .open
            .iter()
            .rposition(|(kind, other)| *kind == link && *other == node);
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
        self.open.push((link, node));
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
        self.copies += 1;
        if self.copies == MAX_COPIES {
            log::warn!(
                "an SVG refers to more than {MAX_COPIES} copies of elements: the rest is left out"
            );
        }
        self.copies < MAX_COPIES
    }

    /// The rendered children of `node`
    pub fn children(&mut self, node: NodeId, style: &Arc<ComputedStyle>, cx: &Cx<'_>) -> Vec<Item> {
        let doc = self.doc;
        let children = &doc.nodes[node].children;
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
        let key = (node, [w.to_bits(), h.to_bits()]);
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
        if !self.open.is_empty() && !self.may_copy() {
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
                let transform = transform_about(style, view).unwrap_or_default();
                if !invertible(transform) {
                    return None;
                }
                (transform, draw(self, &within(transform))?)
            }
            // the box is only known once the content is there
            Some(reference) => {
                let used = std::mem::take(&mut self.used_ctm);
                let drawn = draw(self, cx);
                let depends = self.used_ctm;
                self.used_ctm |= used;
                let drawn = drawn?;
                let reference = match reference {
                    TransformBox::StrokeBox | TransformBox::BorderBox => drawn.stroke_box(),
                    _ => drawn.bounds,
                };
                let reference = reference.unwrap_or(Rect::ZERO);
                let transform = transform_about(style, reference).unwrap_or_default();
                if !invertible(transform) {
                    return None;
                }
                match depends {
                    true => (transform, draw(self, &within(transform))?),
                    false => (transform, drawn),
                }
            }
        };
        let effects = self.effects(style, &within(transform), &drawn);
        let filter = effects.as_ref().and_then(|e| e.filter.as_ref());
        let ink = filter.map_or(drawn.ink, |filter| Some(filter.region));
        Some(Item {
            node,
            owner: cx.owner.unwrap_or(node),
            transform,
            bounds: drawn.bounds,
            ink,
            effects,
            kind: drawn.kind,
        })
    }

    /// What wraps the picture of an element styled `style`
    #[inline(never)]
    pub fn effects(
        &mut self,
        style: &Arc<ComputedStyle>,
        cx: &Cx<'_>,
        drawn: &Drawn,
    ) -> Option<Box<Effects>> {
        let groups = &style.groups;
        let clips: Vec<_> = self
            .clip_of(style, cx, drawn.bounds, &|| drawn.stroke_box())
            .into_iter()
            .collect();
        let masks = self.masks_of(style, cx, drawn.bounds, false);
        let filter = self.filter_of(style, cx, drawn.bounds, drawn.ink);
        let opacity = groups.opacity().0.clamp(0.0, 1.0);
        let blend = style::blend(*groups.mix_blend_mode());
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
            }),
            bounds,
            ink,
        }
    }

    #[inline(never)]
    fn switch(&mut self, node: NodeId, style: &Arc<ComputedStyle>, cx: &Cx<'_>) -> Option<Drawn> {
        let doc = self.doc;
        let chosen = doc.nodes[node].children.iter().copied().find(|&child| {
            self.svg_element(child).is_some_and(|e| {
                !matches!(&*e.name.local, "title" | "desc" | "metadata" | "defs")
                    && self.passes_conditions(e)
            })
        })?;
        let shown = with_lines(style, cx, |cx| self.element(chosen, style, cx));
        let items = shown.into_iter().collect();
        Some(self.group(None, Affine::IDENTITY, items))
    }

    /// `requiredExtensions` and `systemLanguage` (SVG 2 §5.8)
    pub(super) fn passes_conditions(&self, element: &ElementData) -> bool {
        if let Some(extensions) = element.attr(LocalName::from("requiredExtensions")) {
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
        let Some(languages) = element.attr(LocalName::from("systemLanguage")) else {
            return true;
        };
        let own = self.doc.nodes.default_lang.as_deref().unwrap_or("en");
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
        let view_box = view_box(element.attr(LocalName::from("viewBox"))).ok()?;
        let aspect = AspectRatio::parse(element.attr(LocalName::from("preserveAspectRatio")));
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
            let length = element.attr(LocalName::from(name)).and_then(Length::parse);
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
        let target = self.target(super::href(element)?)?;
        // a `<use>` of an element around it would never end
        let mut around = Some(node);
        while let Some(ancestor) = around {
            if ancestor == target {
                return None;
            }
            around = self.doc.nodes[ancestor].parent;
        }
        let shown = self.svg_element(target)?;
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
        let mut item = self.following(Link::Use, target, |this| {
            this.copy(target, shown, tag, style, &inner, size)
        });
        let depends = std::mem::replace(&mut self.used_context, used);
        let boxed;
        if depends && self.context_needs_bounds(style) {
            let bounds = item
                .as_ref()
                .and_then(|i| Some((place * i.transform).transform_rect_bbox(i.bounds?)));
            boxed = self.context_of(style, cx, bounds);
            inner.context = Some(&boxed);
            item = self.following(Link::Use, target, |this| {
                this.copy(target, shown, tag, style, &inner, size)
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
            .attr(LocalName::from(name))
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

/// Whether what leaves the viewport of an element is cut off
pub(super) fn clips_overflow(element: &ElementData, style: &ComputedStyle) -> bool {
    let cut = |o: &Overflow| match o {
        Overflow::Visible => false,
        // on what is not an `<svg>` it is `visible` (SVG 2 §3.7)
        Overflow::Auto => &*element.name.local == "svg",
        Overflow::Hidden | Overflow::Clip | Overflow::Scroll => true,
    };
    cut(style.groups.overflow_x()) || cut(style.groups.overflow_y())
}

pub(super) fn invertible(transform: Affine) -> bool {
    let determinant = transform.determinant();
    determinant != 0.0 && transform.is_finite()
}
