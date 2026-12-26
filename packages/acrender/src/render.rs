mod background;
mod border;
mod border_image; // acrender
mod box_border; // acrender
mod box_shadow;
mod clip_path;
mod element;
mod focus_ring; // acrender
pub(crate) mod form_controls;
mod mask;

use std::cell::RefCell;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use super::kurbo_css::CssBox;
use crate::SELECTION_COLOR;
use crate::cache::{Builder, PaintCache, Piece, Ref, Run};
use crate::color::Color;
use crate::filters::convert_filters;
use crate::kurbo_css::NonUniformRoundedRectRadii;
use crate::layers;
use crate::sizing::compute_object_fit;
use crate::text::DrawTextContext;
use acde_scene::{PaintScene, Scene};
use acdom::node::{
    ListItemLayout, ListItemLayoutPosition, Marker, NodeData, RasterImageData, TextInputData,
    TextLayout, TextNodeData,
};
use acdom::{BaseDocument, ElementData, Node, NodeId, local_name};
#[cfg(feature = "scrollbars")]
use kurbo::Stroke;

use crate::values::{self, ComputedStyle, Style};
use acdom::acss::properties::keywords::{
    Direction, ImageRendering, Overflow, TextAlign, Visibility,
};
use acdom::acss::values::decoration::ComputedCorner;
use acdom::acss::values::display::{Display, Inside, Internal, Outside};
use acdom::acss::values::effects::Contain;
use acdom::acss::values::image::ImageOf;
use acdom::acss::values::outline::AutoOr;
use acdom::acss::values::transform::ComputedPositionPair;

use kurbo::{self, Affine, Insets, Point, Rect, Size, Vec2};
use peniko::{self, Fill, ImageData, ImageSampler};
use taffy::Layout;

/// acrender: what a walk over a stacking context's in-flow boxes paints of them (CSS 2.1 Appendix
/// E): their backgrounds and borders (step 4), their floats (step 5), their inline content and
/// replaced content (step 7), their outlines (step 10, before the layers above them as Chrome
/// does). A box that paints a layer of its own (a stacking context, a positioned box), a float, an
/// inline block or a flex or grid item is painted whole (`All`) in one place of its parent's walk;
/// any other box paints in each phase of its stacking context's walk, so a block's text is above
/// the background of a later block that overlaps it.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Phase {
    All,
    Background,
    Float,
    Foreground,
    Outline,
}

impl Phase {
    /// The phases of a box painted whole, in order
    pub(crate) const EACH: [Phase; 4] = [
        Phase::Background,
        Phase::Float,
        Phase::Foreground,
        Phase::Outline,
    ];

    /// Its place in `EACH` (a slice of a recorded fragment), `None` for `All`
    pub(crate) fn slice(self) -> Option<usize> {
        Phase::EACH.iter().position(|p| *p == self)
    }
}

/// acrender: `command` with `transform` applied on top of its own
pub fn placed(command: acde_scene::RenderCommand, transform: Affine) -> acde_scene::RenderCommand {
    command.transformed(transform)
}

/// A short-lived struct which holds a bunch of parameters for rendering a scene so
/// that we don't have to pass them down as parameters
pub struct DocumentPainter<'dom, 'a> {
    /// Input parameters (read only) for generating the Scene
    pub(crate) dom: &'dom BaseDocument,
    pub(crate) scale: f64,
    pub(crate) width: u32,
    pub(crate) height: u32,
    pub(crate) initial_x: f64,
    pub(crate) initial_y: f64,
    /// Scrollbar hover/drag state, resolved once per scene
    #[cfg(feature = "scrollbars")]
    pub(crate) hovered_scrollbar: Option<acdom::node::ScrollbarRef>,
    #[cfg(feature = "scrollbars")]
    pub(crate) scrollbar_drag_target: Option<acdom::node::ScrollbarRef>,
    /// Reusable scratch allocations shared by all text layouts painted for this document.
    pub(crate) draw_text_context: RefCell<DrawTextContext>,
    /// Cached selection ranges for O(1) lookup: node_id -> (start_offset, end_offset)
    pub(crate) selection_ranges: HashMap<NodeId, (usize, usize)>,

    /// acrender: fragment cache (see `cache`); `None` paints uncached
    pub(crate) cache: Option<&'a RefCell<PaintCache>>,
    /// acrender: fragments being recorded, innermost last
    pub(crate) recording: RefCell<Vec<Builder>>,
    /// acrender: the element whose background is painted as the canvas background (and not again)
    pub(crate) canvas_background: Option<NodeId>,
    /// acrender: narrow the cull rectangle to ancestor scrollports (off for cached / reference painting)
    pub(crate) scrollport_cull: bool,
    /// acrender: paint the canvas background (the part that goes at the bottom)
    pub(crate) canvas: bool,
    /// acrender: the cached paint's frame, as slices of the fragments (see `flatten`)
    pub(crate) pieces: RefCell<Vec<Piece>>,
    /// acrender: elements painted on their own, not in the frame (see `paint_scene_cached`)
    pub(crate) pinned: HashSet<NodeId>,
    /// acrender: each pinned element's slices, at its placement in the document
    pub(crate) pinned_pieces: RefCell<Vec<(NodeId, Vec<Piece>)>>,
    /// acrender: how many boundaries (and pinned elements) painting has entered (see
    /// `with_used_clip`)
    pub(crate) entered: std::cell::Cell<u64>,
    /// acrender: how many clips `with_used_clip` has open
    pub(crate) open_clips: std::cell::Cell<u32>,
    /// acrender: the box whose in-flow child is painted next (set by `draw_flow`, taken by
    /// `render_phase`), for a reference to it (`Ref::flow`)
    pub(crate) flow_parent: std::cell::Cell<Option<NodeId>>,
    /// acrender: what is left for SVG content that is painted more than once
    #[cfg(feature = "svg")]
    pub(crate) again: crate::tiles::Allowance,
}

impl<'dom, 'a> DocumentPainter<'dom, 'a> {
    /// Create a new DocumentPainter for the given document
    pub fn new(
        dom: &'dom BaseDocument,
        scale: f64,
        width: u32,
        height: u32,
        initial_x: f64,
        initial_y: f64,
    ) -> Self {
        let selection_ranges: HashMap<NodeId, (usize, usize)> = dom
            .get_text_selection_ranges()
            .into_iter()
            .map(|(node_id, start, end)| (node_id, (start, end)))
            .collect();

        Self {
            dom,
            scale,
            width,
            height,
            initial_x,
            initial_y,
            #[cfg(feature = "scrollbars")]
            hovered_scrollbar: dom.hovered_scrollbar(),
            #[cfg(feature = "scrollbars")]
            scrollbar_drag_target: dom.scrollbar_drag_target(),
            draw_text_context: RefCell::new(DrawTextContext::default()),
            selection_ranges,
            cache: None,
            recording: RefCell::new(Vec::new()),
            canvas_background: Self::canvas_background_node(dom),
            scrollport_cull: true,
            canvas: true,
            pieces: RefCell::new(Vec::new()),
            pinned: HashSet::new(),
            pinned_pieces: RefCell::new(Vec::new()),
            entered: std::cell::Cell::new(0),
            open_clips: std::cell::Cell::new(0),
            flow_parent: std::cell::Cell::new(None),
            #[cfg(feature = "svg")]
            again: crate::tiles::Allowance::new(),
        }
    }

    /// Draw the current tree to current render surface
    /// Eventually we'll want the surface itself to be passed into the render function, along with things like the viewport
    ///
    /// This assumes styles are resolved and layout is complete.
    /// Make sure you do those before trying to render
    pub fn paint_scene(&self, scene: &mut Scene) {
        if self.dom.has_pending_critical_resources() {
            return;
        }

        // Simply render the document (the root element (note that this is not the same as the root node)))
        // scene.reset();
        let viewport_scroll = self.dom.as_ref().viewport_scroll();

        // A document without a root element (e.g. an empty iframe sub-document) has
        // nothing to paint.
        let Some(root_element) = self.dom.as_ref().try_root_element() else {
            return;
        };
        let root_id = root_element.id;
        // The root clip rectangle is the viewport (in screen coordinates, with the
        // initial offset already subtracted). Elements outside of this are culled, and
        // scrollports narrow this rectangle further for their descendants.
        let viewport_clip_rect = self.viewport();
        let root_transform = Affine::translate(Vec2 {
            x: self.initial_x - (viewport_scroll.x * self.scale),
            y: self.initial_y - (viewport_scroll.y * self.scale),
        });
        if self.canvas {
            self.draw_canvas_background(scene, root_transform);
        }

        // acrender: cached painting flattens the root fragment instead
        match self.cache {
            Some(cache) => {
                // the canvas background's element doesn't paint its own background: a fragment
                // recorded for another one is wrong
                let key = format!(
                    "{} {:?} {:?} {} {:?}",
                    self.scale,
                    self.hovered_scrollbar_key(),
                    self.drag_target_key(),
                    self.canvas,
                    self.canvas_background,
                );
                cache.borrow_mut().begin(key);
                let root = &self.dom.as_ref().tree()[root_id];
                let place = PaintCache::place(root, root_transform, self.scale);
                self.ensure(cache, root_id, place);
                let mut runs = Vec::new();
                let mut pieces = self.pieces.borrow_mut();
                let mut start = scene.commands.len();
                let mut deferred = Vec::new();
                Self::flatten(
                    &cache.borrow(),
                    self.dom,
                    (&mut pieces, &mut start),
                    (&mut runs, (&self.pinned, &mut deferred)),
                    (root_id, Phase::All),
                    place,
                    self.scale,
                );
                let mut pinned = self.pinned_pieces.borrow_mut();
                while let Some((node, place)) = deferred.pop() {
                    let (mut own, mut at) = (Vec::new(), 0);
                    Self::flatten(
                        &cache.borrow(),
                        self.dom,
                        (&mut own, &mut at),
                        (&mut Vec::new(), (&self.pinned, &mut deferred)),
                        (node, Phase::All),
                        place,
                        self.scale,
                    );
                    pinned.push((node, own));
                }
                let mut cache = cache.borrow_mut();
                for (run, place) in runs {
                    cache.ran(run, place);
                }
                cache.end(self.dom);
            }
            None => self.render_element(scene, root_id, root_transform, viewport_clip_rect),
        }
        // acrender: no devtools overlays (layout highlight, hovered / selected node)
    }

    /// The viewport in screen coordinates (the initial offset already subtracted)
    fn viewport(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width as f64, self.height as f64)
    }

    /// acrender: where the scene being painted shows (see [`Screen`])
    pub(crate) fn screen(&self) -> Screen<'_> {
        let placement = self
            .recording
            .borrow()
            .last()
            .map_or(Affine::IDENTITY, |b| b.placement);
        Screen {
            from_scene: Affine::translate((-self.initial_x, -self.initial_y)) * placement,
            viewport: self.viewport(),
            recording: Some(&self.recording),
        }
    }

    #[cfg(feature = "scrollbars")]
    fn hovered_scrollbar_key(&self) -> Option<acdom::node::ScrollbarRef> {
        self.hovered_scrollbar
    }
    #[cfg(not(feature = "scrollbars"))]
    fn hovered_scrollbar_key(&self) -> Option<()> {
        None
    }
    #[cfg(feature = "scrollbars")]
    fn drag_target_key(&self) -> Option<acdom::node::ScrollbarRef> {
        self.scrollbar_drag_target
    }
    #[cfg(not(feature = "scrollbars"))]
    fn drag_target_key(&self) -> Option<()> {
        None
    }

    /// acrender: the element whose background is the canvas's (CSS Backgrounds 3 §2.11.2): the root
    /// element when it has a background (a color or an image layer), else its <body>.
    fn canvas_background_node(dom: &BaseDocument) -> Option<NodeId> {
        let has_background = |node: &Node| {
            node.style().is_some_and(|s| {
                values::color(s, s.groups.background_color()).components[3] > 0.0
                    || s.groups
                        .background_image()
                        .0
                        .iter()
                        .any(|i| !matches!(i, ImageOf::None))
            })
        };
        let root = dom.try_root_element()?;
        if has_background(root) {
            return Some(root.id);
        }
        root.children
            .iter()
            .filter_map(|id| dom.get_node(*id))
            .find(|n| n.data.is_element_with_tag_name(&local_name!("body")))
            .filter(|body| has_background(body))
            .map(|body| body.id)
    }

    /// acrender: paints the canvas background: the whole background (color and image layers) of the
    /// root / <body> (see canvas_background_node), over the whole canvas (at least the viewport),
    /// positioned against it. Upstream filled only the background color, so a gradient or image on
    /// html / body only covered that element's own box.
    fn draw_canvas_background(&self, scene: &mut Scene, root_transform: Affine) {
        let Some(node) = self.canvas_background.and_then(|id| self.dom.get_node(id)) else {
            return;
        };
        // positioned against the root element's box, painting the whole canvas (at least the viewport)
        let Some(root_element) = self.dom.try_root_element() else {
            return;
        };
        let layout = *root_element.final_layout();
        let place = Vec2::new(layout.location.x.into(), layout.location.y.into()) * self.scale;
        let end =
            place + Vec2::new(layout.size.width.into(), layout.size.height.into()) * self.scale;
        // (in the space of the root element's box, which its margins move)
        let canvas = Rect::new(
            0.0,
            0.0,
            (self.width as f64).max(end.x),
            (self.height as f64).max(end.y),
        ) - place;
        let transform = root_transform.pre_translate(place);
        let Some(mut cx) = self.element_cx(node, layout, transform) else {
            return;
        };
        cx.canvas = Some(canvas);
        cx.draw_background(scene);
    }

    /// acrender: records `node_id`'s fragment in its local space (border box at the origin, before
    /// its own transform); boundary children inside it become references
    fn record(&self, cache: &RefCell<PaintCache>, node_id: NodeId, placement: Affine) {
        let location = self.dom.as_ref().tree()[node_id].final_layout().location;
        let origin = Vec2::new(location.x as f64, location.y as f64) * self.scale;
        let viewport = self.viewport();
        self.recording
            .borrow_mut()
            .push(Builder::new(node_id, placement));
        let mut scene = Scene::new();
        self.render_element(&mut scene, node_id, Affine::translate(-origin), viewport);
        let builder = self.recording.borrow_mut().pop().expect("recording stack");
        cache.borrow_mut().store(node_id, scene, builder, self.dom);
    }

    /// acrender: makes `node_id`'s fragment current (reused or re-recorded) for `placement` (its
    /// local space → the scene), then those it references (once each: a box painted in phases is
    /// referenced in each)
    fn ensure(&self, cache: &RefCell<PaintCache>, node_id: NodeId, placement: Affine) {
        if !cache.borrow_mut().reuse(
            self.dom,
            node_id,
            (&self.selection_ranges, &self.pinned),
            placement,
            self.viewport(),
        ) {
            self.record(cache, node_id, placement);
        }
        // By index, not a copy of the list: ensuring a child stores only the child's fragment
        let at = |i: usize| {
            cache
                .borrow()
                .get(node_id)
                .and_then(|f| f.refs.get(i).copied())
        };
        let mut ensured = HashSet::new();
        for r in (0..).map_while(at) {
            if !ensured.insert(r.node) {
                continue;
            }
            if let Some(child) = self.dom.get_node(r.node) {
                let place = placement * PaintCache::place(child, r.transform, self.scale);
                acdom::with_stack(|| self.ensure(cache, r.node, place));
            }
        }
    }

    /// acrender: appends `node_id`'s fragment (what `phase` paints of it, see `Fragment::range`) to
    /// `out` with `transform`, its references in place; `runs` gets each run of commands appended,
    /// with the fragment's placement. A pinned reference is not appended: it goes to `deferred`
    /// with its placement.
    #[allow(clippy::type_complexity)]
    fn flatten(
        cache: &PaintCache,
        dom: &BaseDocument,
        out: (&mut Vec<Piece>, &mut usize),
        (runs, (pinned, deferred)): (
            &mut Vec<(Run, Affine)>,
            (&HashSet<NodeId>, &mut Vec<(NodeId, Affine)>),
        ),
        (node_id, phase): (NodeId, Phase),
        transform: Affine,
        scale: f64,
    ) {
        let Some(fragment) = cache.get(node_id) else {
            return;
        };
        let range = fragment.range(phase);
        let slice = fragment.slice_of(phase);
        let (pieces, at) = out;
        let piece = |pieces: &mut Vec<Piece>,
                     at: &mut usize,
                     runs: &mut Vec<(Run, Affine)>,
                     range: std::ops::Range<usize>| {
            let run = Run {
                start: *at,
                len: range.len(),
                node: node_id,
                local: range.start,
            };
            runs.push((run, transform));
            *at += range.len();
            if !range.is_empty() {
                pieces.push(Piece {
                    commands: fragment.commands.clone(),
                    range,
                    transform,
                });
            }
        };
        let mut start = range.start;
        let refs = fragment
            .refs
            .iter()
            .filter(|r| slice.is_none_or(|slice| usize::from(r.slice) == slice));
        for r in refs {
            // acrender: a slice of a box painted in phases that is empty (most are) adds nothing
            if cache
                .get(r.node)
                .is_some_and(|child| !child.paints(r.phase))
            {
                continue;
            }
            piece(pieces, at, runs, start..r.at);
            start = r.at;
            if let Some(child) = dom.get_node(r.node) {
                let place = transform * PaintCache::place(child, r.transform, scale);
                match pinned.contains(&r.node) {
                    true => deferred.push((r.node, place)),
                    false => acdom::with_stack(|| {
                        Self::flatten(
                            cache,
                            dom,
                            (pieces, at),
                            (runs, (pinned, deferred)),
                            (r.node, r.phase),
                            place,
                            scale,
                        );
                    }),
                }
            }
        }
        piece(pieces, at, runs, start..range.end);
    }

    /// acrender: paints just the element `node_id` and its subtree, without the document background
    /// or its ancestors' transforms, opacity and clips: `transform` maps the element's border box
    /// (at the origin, in physical pixels) into `scene`; the element's own transform still applies.
    pub fn paint_element(&self, scene: &mut Scene, node_id: NodeId, transform: Affine) {
        let location = self.dom.as_ref().tree()[node_id].final_layout().location;
        let origin = Vec2::new(location.x as f64, location.y as f64) * self.scale;
        let everywhere = Rect::new(-1e9, -1e9, 1e9, 1e9);
        self.render_element(
            scene,
            node_id,
            transform * Affine::translate(-origin),
            everywhere,
        );
    }
}

/// Whether `contain` includes paint containment (`paint`, `strict`, `content`)
fn contains_paint(contain: &Contain) -> bool {
    match contain {
        Contain::None => false,
        Contain::Strict | Contain::Content => true,
        Contain::Flags(flags) => flags.paint,
    }
}

pub(crate) fn to_image_quality(image_rendering: ImageRendering) -> peniko::ImageQuality {
    match image_rendering {
        ImageRendering::Auto | ImageRendering::Smooth | ImageRendering::Optimizequality => {
            peniko::ImageQuality::Medium
        }
        ImageRendering::HighQuality => peniko::ImageQuality::High,
        // css-images-3: `optimizeSpeed` is to be treated as `pixelated`
        ImageRendering::CrispEdges | ImageRendering::Pixelated | ImageRendering::Optimizespeed => {
            peniko::ImageQuality::Low
        }
    }
}

/// `image` to be drawn once: what is sampled past an edge is that edge, not the one across, which
/// would show through at the edges of a scaled image
pub(crate) fn to_peniko_image(
    image: &RasterImageData,
    quality: peniko::ImageQuality,
) -> peniko::ImageBrush {
    peniko::ImageBrush {
        image: ImageData {
            data: image.data.clone(),
            format: peniko::ImageFormat::Rgba8,
            width: image.width,
            height: image.height,
            alpha_type: peniko::ImageAlphaType::Alpha,
        },
        sampler: ImageSampler {
            x_extend: peniko::Extend::Pad,
            y_extend: peniko::Extend::Pad,
            quality,
            alpha: 1.0,
        },
    }
}

/// acrender: how many dots or dashes a dotted or dashed line makes where it shows (or a curved
/// one, all round) before Chrome gives up on them: Skia stops dashing past a million
/// (`kMaxDashCount`). Chrome 159 then draws a straight dotted line solid and a straight dashed
/// one not at all, and a curved one (a rounded border) solid, in GPU and CPU raster alike; a
/// line under a transform that squeezes it (`scale(1e-5, 1)`) shows that many where it shows
pub(crate) const MOST_DASHES: f64 = 1e6;

/// acrender: where the scene being painted shows: the viewport, and the transform from the scene
/// to the screen (with the placement of the fragment being recorded). Patterns along a line (the
/// dots and dashes of a border, a text decoration's dots, dashes and waves) are made only where
/// they show, so that one millions of pixels long (lengths saturate at Blink's `LayoutUnit`
/// limit, 33554431 px) costs only what shows of it
#[derive(Clone, Copy)]
pub(crate) struct Screen<'p> {
    from_scene: Affine,
    viewport: Rect,
    recording: Option<&'p RefCell<Vec<Builder>>>,
}

impl Screen<'_> {
    /// Painting into the scene's own space, shown within `rect` (a drop-down's list, drawn on
    /// top of the page and not recorded)
    pub(crate) fn within(rect: Rect) -> Screen<'static> {
        Screen {
            from_scene: Affine::IDENTITY,
            viewport: rect,
            recording: None,
        }
    }

    /// The part of the space `transform` maps into the scene that shows: the viewport mapped
    /// back (its bounding box), grown by `margin`. Where that leaves part of `bounds` (in that
    /// space) out, the fragment being recorded is right only where it was placed, as when an
    /// element is culled
    pub(crate) fn part(&self, transform: Affine, bounds: Rect, margin: f64) -> Rect {
        let to_screen = self.from_scene * transform;
        let visible = match to_screen.determinant().abs() > 1e-12 {
            true => to_screen
                .inverse()
                .transform_rect_bbox(self.viewport)
                .inflate(margin, margin),
            false => Rect::ZERO,
        };
        let inside = visible.x0 <= bounds.x0
            && visible.y0 <= bounds.y0
            && bounds.x1 <= visible.x1
            && bounds.y1 <= visible.y1;
        if !inside
            && let Some(recording) = self.recording
            && let Some(builder) = recording.borrow_mut().last_mut()
        {
            builder.cut_short();
        }
        visible
    }
}

/// acrender: what a stacking-context root paints of its own around its layers
/// (`ElementCx::draw_layers`): its overflow clip as `render_element` pushed it (`clip` at
/// `transform`, its unscrolled transform), which layers adopted from a containing block outside
/// it leave, culling against `cull`; and its overlay scrollbars (at `transform`)
#[derive(Clone, Copy)]
struct OwnPaint<'s> {
    clip: Option<&'s kurbo::BezPath>,
    transform: Affine,
    cull: Rect,
}

struct ElementCx<'dom, 'a> {
    context: &'dom DocumentPainter<'dom, 'a>,
    frame: CssBox,
    /// acrender: a fieldset's border is not painted behind its rendered legend (this rectangle)
    legend_gap: Option<Rect>,
    /// acss's computed style of the box
    style: Style,
    scale: f64,
    node: &'dom Node,
    element: &'dom ElementData,
    transform: Affine,
    #[cfg(feature = "svg")]
    svg: Option<&'dom acdom::node::SvgImageData>,
    text_input: Option<&'dom TextInputData>,
    list_item: Option<&'dom ListItemLayout>,
    /// acrender: set when painting the canvas background: the whole canvas, which background layers
    /// clip to and tile over (they are still positioned against `frame`, the root element's box)
    canvas: Option<Rect>,
    /// acrender: set for an inline element's piece of a line: the glyphs its `background-clip:
    /// text` layers clip to (a block box clips them to its own and its in-flow descendants' text)
    text_clip: Option<crate::text::TextClip<'dom>>,
}

/// Converts parley BoundingBox into peniko Rect
fn convert_rect(rect: &parley::BoundingBox) -> kurbo::Rect {
    peniko::kurbo::Rect::new(rect.x0, rect.y0, rect.x1, rect.y1)
}

impl<'dom, 'a> std::ops::Deref for ElementCx<'dom, 'a> {
    type Target = DocumentPainter<'dom, 'a>;
    fn deref(&self) -> &Self::Target {
        self.context
    }
}

fn insets_from_taffy_rect(input: taffy::Rect<f64>) -> Insets {
    Insets {
        x0: input.left,
        y0: input.top,
        x1: input.right,
        y1: input.bottom,
    }
}

/// The box of an element from its layout (Taffy) and style (acss), in Kurbo types
fn create_css_rect(style: &ComputedStyle, layout: &Layout, scale: f64) -> CssBox {
    let size = layout.size.map(|v| v as f64);
    let border_box = Rect::new(0.0, 0.0, size.width, size.height);
    create_css_box(style, border_box, layout.border, layout.padding, scale)
}

/// acrender: the box a table paints, which its captions are outside of
fn table_frame(
    style: &ComputedStyle,
    layout: &Layout,
    captions: Option<taffy::Rect<f32>>,
    scale: f64,
) -> CssBox {
    let Some(captions) = captions.map(|captions| captions.map(f64::from)) else {
        return create_css_rect(style, layout, scale);
    };
    let size = layout.size.map(f64::from);
    let (left, top) = (captions.left, captions.top);
    let grid = Rect::new(
        left,
        top,
        (size.width - captions.right).max(left),
        (size.height - captions.bottom).max(top),
    );
    create_css_box(style, grid, layout.border, layout.padding, scale)
}

/// acrender: the box a fieldset with a rendered legend paints, and the gap in its border
/// (HTML's rendering of fieldset): the legend is centred on the block-start border (laid out by
/// blitz-dom's `layout::fieldset`, which gives the border the legend's margin box when it is taller),
/// so the border box starts at the border's top edge there; the content box stays where layout put it.
fn fieldset_frame(
    style: &ComputedStyle,
    layout: &Layout,
    legend: Option<&Node>,
    scale: f64,
) -> (CssBox, Option<Rect>) {
    let Some(legend) = legend else {
        return (create_css_rect(style, layout, scale), None);
    };
    let l = legend.final_layout();
    let border = layout.border.top as f64;
    let margin_box = (l.margin.top + l.size.height + l.margin.bottom) as f64;
    let band = border.max(margin_box);
    let centre = match margin_box >= border {
        true => l.margin.top as f64 + l.size.height as f64 / 2.0,
        false => border / 2.0,
    };
    let top = (centre - border / 2.0).max(0.0);
    let size = layout.size.map(|v| v as f64);
    let border_box = Rect::new(0.0, top, size.width, size.height.max(top));
    let mut padding = layout.padding;
    padding.top = ((band + layout.padding.top as f64 - top - border).max(0.0)) as f32;
    let frame = create_css_box(style, border_box, layout.border, padding, scale);
    let (x, y) = (l.location.x as f64, l.location.y as f64);
    let gap = Rect::new(
        x,
        (y - l.margin.top as f64).min(top),
        x + l.size.width as f64,
        (y + l.size.height as f64 + l.margin.bottom as f64).max(top + border),
    );
    (frame, Some(gap.scale_from_origin(scale)))
}

fn create_css_box(
    style: &ComputedStyle,
    border_box: Rect,
    border: taffy::Rect<f32>,
    padding: taffy::Rect<f32>,
    scale: f64,
) -> CssBox {
    // Resolve and rescale
    // We have to scale since document pixels are not same same as rendered pixels
    let width: f64 = border_box.width();
    let height: f64 = border_box.height();
    let border_box = border_box.scale_from_origin(scale);
    let border = insets_from_taffy_rect(border.map(|p| p as f64 * scale));
    let padding = insets_from_taffy_rect(padding.map(|p| p as f64 * scale));
    let groups = &style.groups;
    let outline_width = values::zoomed(style, groups.outline_width().0) as f64 * scale;

    // Resolve the radii to a length. need to downscale since the radii are in document pixels
    let zoom = style.effective_zoom();
    let resolve_radii = |radius: &ComputedCorner| -> Vec2 {
        Vec2 {
            x: scale * values::resolve(&radius.horizontal, width as f32, zoom) as f64,
            y: scale * values::resolve(&radius.vertical, height as f32, zoom) as f64,
        }
    };
    let border_radii = NonUniformRoundedRectRadii {
        top_left: resolve_radii(groups.border_top_left_radius()),
        top_right: resolve_radii(groups.border_top_right_radius()),
        bottom_right: resolve_radii(groups.border_bottom_right_radius()),
        bottom_left: resolve_radii(groups.border_bottom_left_radius()),
    };

    // acrender: CSS Borders 4 corner shapes, computed by acss as the superellipse parameter k
    let corner_shapes = [
        groups.corner_top_left_shape().0,
        groups.corner_top_right_shape().0,
        groups.corner_bottom_right_shape().0,
        groups.corner_bottom_left_shape().0,
    ]
    .map(f64::from);

    CssBox::new(border_box, border, padding, outline_width, border_radii)
        .with_corner_shapes(corner_shapes)
}

#[cfg(feature = "svg")]
use element::svg_image::SvgBoxes;
#[cfg(feature = "svg")]
pub use element::svg_image::svg_picture;
#[cfg(feature = "svg")]
pub(crate) use element::svg_image::{ShownSvg, draw_svg_image};
#[cfg(feature = "svg")]
pub(crate) use mask::ALMOST_OPAQUE; // acrender
