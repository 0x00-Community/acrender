//! acrender: SVG content as a tree to paint, built from the DOM and its acss styles (no XML text).
//! [`build`] makes the tree of an `<svg>` for the content box it is laid out in; the painter,
//! hit testing and the bounding boxes scripts ask for all walk the same tree.
//!
//! Every rendered element is one [`Item`] in the user space of the item around it. What an element
//! refers to is resolved while building: paint servers become gradients and pattern tiles, clip
//! paths become outlines in the element's user space, a `<use>` holds a copy of what it shows.

mod build;
mod clip;
mod document;
mod external;
mod filter;
mod foreign;
mod hit;
mod image;
mod ledger;
mod marker;
mod measure;
mod near;
#[cfg(feature = "floats")]
pub(crate) mod opacity;
mod paint;
mod refs;
mod shape;
pub(crate) mod smil;
mod style;
#[cfg(test)]
mod tests;
mod text;
mod units;
mod xml;

use std::sync::Arc;

use acde_scene::peniko::{BlendMode, Color, Compose, Fill, Gradient};
use acss::ComputedStyle;
use acss::properties::keywords::PointerEvents;
use kurbo::{Affine, BezPath, Rect, Shape as _, Stroke};

pub(crate) use build::{build, refers};
pub(crate) use document::View;
pub use document::{Look, Painted, SvgDocument};
pub(crate) use external::{Files, User};
pub use filter::{Filter, Op, Step};
pub use foreign::Foreign;
pub(crate) use foreign::{Placement, laid_out_by};
pub(crate) use hit::SvgHit;
pub use image::Picture;
pub(crate) use ledger::{Ledger, MOST_WORK};
pub use measure::Space;
pub(crate) use measure::{bounds_of, box_of, characters_of, matrix_of, outline_linked, outline_of};
pub(crate) use refs::{Refs, Uses};
pub use smil::{Phase, SvgAnimationEvent, SvgAwaited};
pub use text::{Character, Face, Glyphs, Text, synthetic_bold};
pub(crate) use units::{AspectRatio, view_box};

use markup5ever::ns;

use crate::NodeId;
use crate::node::ElementData;

/// The content of an `<svg>`, in CSS px (zoomed) from the origin of its content box
#[derive(Debug)]
pub struct SvgTree {
    /// from the user space of the `<svg>`'s children to the content box
    pub transform: Affine,
    pub items: Vec<Item>,
    /// its `<foreignObject>`s, each once
    pub(crate) foreign: Vec<Placement>,
}

/// One rendered element
#[derive(Debug)]
pub struct Item {
    /// the element
    pub node: NodeId,
    /// the element events on it go to: itself, or the `<use>` it is a copy for
    pub owner: NodeId,
    /// from its user space to the one of the item around it
    pub transform: Affine,
    /// its object bounding box, in its user space (fills only); none when nothing has a geometry
    pub bounds: Option<Rect>,
    /// what it can paint, in its user space (strokes and markers included, clips not)
    pub ink: Option<Rect>,
    pub effects: Option<Box<Effects>>,
    pub kind: Kind,
}

#[derive(Debug)]
pub enum Kind {
    Group(Group),
    Shape(Box<Shape>),
    Text(Box<Text>),
    Image(Box<Picture>),
    Foreign(Foreign),
}

impl Kind {
    /// Whether there is a `<foreignObject>` in it: a box of CSS may paint past its item's ink
    pub fn holds_boxes(&self) -> bool {
        match self {
            Kind::Foreign(_) => true,
            Kind::Group(group) => group.holds_boxes,
            _ => false,
        }
    }
}

/// Children in a coordinate system and viewport of their own (`<svg>`, `<symbol>`, a marker) or in
/// the element's user space
#[derive(Debug, Default)]
pub struct Group {
    /// the viewport that clips them, in the element's user space
    pub clip: Option<Rect>,
    /// from the children's coordinates to the element's user space
    pub transform: Affine,
    pub items: Vec<Item>,
    /// see [`Kind::holds_boxes`]
    pub holds_boxes: bool,
    /// `pointer-events: bounding-box`: all of the bounding box takes hits
    pub takes_all: bool,
}

/// What is done with an element's picture as a whole: in order, filtered, clipped, masked, made
/// translucent and blended (all in its user space)
#[derive(Debug)]
pub struct Effects {
    pub filter: Option<Filter>,
    /// of what is behind a CSS box, when a `<filter>` is in its `backdrop-filter`
    pub backdrop: Option<Filter>,
    /// it shows inside all of these
    pub clips: Vec<Clip>,
    /// layers of one mask, the topmost first
    pub masks: Vec<Mask>,
    pub opacity: f32,
    pub blend: BlendMode,
    /// what is inside blends with nothing outside
    pub isolate: bool,
}

/// A `clip-path`: the union of `shapes`, inside all of `clips` (its own `clip-path`)
#[derive(Debug, Clone, Default)]
pub struct Clip {
    pub shapes: Vec<ClipShape>,
    pub clips: Vec<Clip>,
}

#[derive(Debug, Clone)]
pub struct ClipShape {
    pub path: BezPath,
    pub rule: Fill,
    /// the shape's own `clip-path`
    pub clips: Vec<Clip>,
}

/// One layer of the mask of an element
#[derive(Debug)]
pub struct Mask {
    /// which of its `mask-image`s it is
    pub layer: usize,
    /// how it goes with the layers under it (`mask-composite`)
    pub compose: Compose,
    pub source: MaskSource,
}

/// What a layer of a mask lets show
#[derive(Debug)]
pub enum MaskSource {
    Nothing,
    Element(Box<MaskContent>),
    Picture(Box<PictureMask>),
}

/// A picture of CSS as a mask of an SVG element, which has no box of CSS
#[derive(Debug)]
pub struct PictureMask {
    /// the element, which has the pictures ([`ElementData::mask_images`]), and its style
    pub node: NodeId,
    pub style: Arc<ComputedStyle>,
    /// its `mask-origin`: the box the picture is placed in, in the element's user space
    pub origin: Rect,
    /// its `mask-clip`; none lets it go on everywhere
    pub clip: Option<Rect>,
}

/// A `<mask>` on an element
#[derive(Debug)]
pub struct MaskContent {
    /// the mask is transparent outside it
    pub region: Rect,
    /// the mask is its content's luminance times alpha, else its alpha
    pub luminance: bool,
    /// from the content's coordinates to the element's user space
    pub transform: Affine,
    /// shared by the elements with the mask
    pub items: Arc<[Item]>,
    /// the mask's own `clip-path` and `mask`
    pub clips: Vec<Clip>,
    pub masks: Vec<Mask>,
}

#[derive(Debug)]
pub struct Shape {
    pub path: BezPath,
    pub rule: Fill,
    pub fill: Option<Paint>,
    pub stroke: Option<Paint>,
    /// its stroke's geometry, painted or not
    pub pen: Option<Pen>,
    pub order: [Layer; 3],
    pub markers: Vec<Markers>,
    /// `visibility`: a hidden shape paints nothing but may take hits
    pub visible: bool,
    pub pointer_events: PointerEvents,
}

#[derive(Debug, Clone)]
pub struct Pen {
    pub stroke: Stroke,
    /// `vector-effect: non-scaling-stroke`: from the shape's user space to the one the stroke is
    /// drawn in, the `<svg>`'s content box
    pub space: Option<Affine>,
    /// what is stroked, when it is not the shape's path: subpaths without a length have one here, for
    /// their caps to be drawn
    pub path: Option<BezPath>,
    /// about how many dashes and gaps it has
    pub dashes: u32,
}

impl Shape {
    /// Its stroke bounding box, `bounds` being the one of its fill
    pub(crate) fn stroke_box(&self, bounds: Option<Rect>) -> Option<Rect> {
        let Some(pen) = self.pen.as_ref().filter(|_| self.stroke.is_some()) else {
            return bounds;
        };
        let mut stroke = pen.stroke.clone();
        stroke.dash_pattern.clear();
        let space = pen.space.unwrap_or_default();
        let path = space * pen.path.as_ref().unwrap_or(&self.path).clone();
        let options = kurbo::StrokeOpts::default();
        let area = kurbo::stroke(path, &stroke, &options, 0.1).bounding_box();
        union(bounds, Some(space.inverse().transform_rect_bbox(area)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Layer {
    Fill,
    Stroke,
    Markers,
}

/// What a fill or stroke is painted with, its opacity (`fill-opacity`) included
#[derive(Debug, Clone)]
pub enum Paint {
    Solid(Color),
    /// with the transform from its coordinates to the user space of the shape
    Gradient(Arc<Gradient>, Affine),
    Pattern(Arc<Pattern>, f32),
}

/// A pattern's tile, repeated all over its space
#[derive(Debug)]
pub struct Pattern {
    /// from the pattern's space to the user space of the shape
    pub transform: Affine,
    /// a tile in the pattern's space
    pub tile: Rect,
    /// from the content's coordinates to the tile's top left corner
    pub content: Affine,
    /// shared by the shapes painted with the pattern
    pub items: Arc<[Item]>,
}

/// A marker and where it goes on a shape: from the marker's user space to the shape's
#[derive(Debug)]
pub struct Markers {
    pub marker: Arc<Item>,
    pub places: Vec<Affine>,
}

impl crate::BaseDocument {
    /// What the `<clipPath>`, `<mask>`s and `<filter>`s in this document that the CSS box of `node`
    /// refers to do with its picture and with what is behind it, in unzoomed CSS px from its border box; none when it refers to
    /// none
    pub fn svg_effects(&self, node: NodeId) -> Option<Box<Effects>> {
        let node = &self.nodes[node];
        let size = match node.inline_bounds() {
            Some(bounds) => (bounds.width() as f32, bounds.height() as f32),
            None => (
                node.final_layout().size.width,
                node.final_layout().size.height,
            ),
        };
        build::effects_of_box(self, node.id, size)
    }

    /// Whether the CSS box of `node` refers to a `<clipPath>`, `<mask>` or `<filter>`. One that is not there
    /// does nothing, but may come later without a change to the box.
    pub fn refers_to_svg(&self, node: NodeId) -> bool {
        build::box_refers(self, node)
    }

    /// What the copies in its SVG take, as path elements
    pub fn svg_work(&self) -> usize {
        self.svg_ledger.borrow().total()
    }

    /// What the regions of a filter of the CSS box of `node` are of, in zoomed CSS px from its border
    /// box: that box and those of the layers it holds (positioned, transformed ...), unless it clips
    /// them. The border box alone is what the specification says, but Chrome's is this one, WPT
    /// (`filter-region-transformed-child-001.html`) wants it, and pages count on it: the boxes that
    /// "gooey" filters join are often layers in one without a size.
    pub(crate) fn box_of_layers(&self, node: NodeId) -> Option<Rect> {
        if self.nodes.get(node)?.is_non_atomic_inline() {
            return None;
        }
        let size = self.nodes.get(node)?.final_layout().size;
        let mut area = Rect::new(0.0, 0.0, size.width.into(), size.height.into());
        self.add_layers(node, Affine::IDENTITY, &mut area);
        area.is_finite().then_some(area)
    }

    /// Adds the boxes of the layers in `node`, whose border box `at` places, to `area`
    fn add_layers(&self, node: NodeId, at: Affine, area: &mut Rect) {
        let node = &self.nodes[node];
        if crate::layout::ink::clips_ink(node) {
            return;
        }
        let scale = self.viewport.scale_f64();
        let children = node.layout_children.borrow();
        let hoisted = node.hoisted_children.borrow();
        let in_flow = (children.iter().flatten().copied())
            .chain([node.before(), node.after()].into_iter().flatten())
            .filter(|&id| (self.nodes.get(id)).is_some_and(|child| !child.is_out_of_flow()));
        for id in in_flow.chain(hoisted.iter().copied()) {
            let Some(child) = self.nodes.get(id) else {
                continue;
            };
            let layout = child.final_layout();
            let mut at =
                at * Affine::translate((layout.location.x.into(), layout.location.y.into()));
            // (a box's transform is in device px)
            if let Some(transform) = child.transform().as_deref() {
                at = at * Affine::scale(scale.recip()) * *transform * Affine::scale(scale);
            }
            if child.paints_as_layer(child.is_stacking_context_root(false)) {
                let size = (layout.size.width.into(), layout.size.height.into());
                *area =
                    area.union(at.transform_rect_bbox(Rect::from_origin_size((0.0, 0.0), size)));
            }
            self.add_layers(id, at, area);
        }
    }

    /// Whether the URL of a mask image is to a `<mask>`, which [`Self::svg_effects`] has, not a picture
    pub fn is_svg_mask(&self, url: &str) -> bool {
        build::is_mask(self, url)
    }
}

impl SvgTree {
    /// A tree that shows nothing
    pub(crate) fn empty() -> Self {
        Self {
            transform: Affine::IDENTITY,
            items: Vec::new(),
            foreign: Vec::new(),
        }
    }

    /// Whether there is a `<foreignObject>` in it
    pub fn holds_boxes(&self) -> bool {
        !self.foreign.is_empty()
    }
}

/// The `href` of an element (`xlink:href` when there is no other)
pub(crate) fn href(element: &ElementData) -> Option<&str> {
    let mut animated = element.animated.iter().flatten();
    if let Some((_, link)) = animated.find(|(name, _)| &**name == "href") {
        return Some(link);
    }
    let of = |ns: &markup5ever::Namespace| {
        let mut attrs = element.attrs().iter();
        attrs
            .find(|a| &*a.name.local == "href" && a.name.ns == *ns)
            .map(|a| &*a.value)
    };
    of(&ns!()).or_else(|| of(&ns!(xlink))).or_else(|| {
        let mut attrs = element.attrs().iter();
        attrs
            .find(|a| &*a.name.local == "xlink:href")
            .map(|a| &*a.value)
    })
}

/// The union of boxes that may be missing
pub(crate) fn union(a: Option<Rect>, b: Option<Rect>) -> Option<Rect> {
    match (a, b) {
        (Some(a), Some(b)) => Some(a.union(b)),
        (a, b) => a.or(b),
    }
}
