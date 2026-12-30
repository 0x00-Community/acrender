mod background;
mod border;
mod border_image; // acrender
mod box_border; // acrender
mod box_shadow;
mod clip_path;
mod columns; // acrender
mod element;
mod field_button;
mod flatten; // acrender
mod focus_ring;
pub(crate) mod form_controls;
mod mask;
mod outline; // acrender
mod picture; // acrender
mod resizer; // acrender
mod table_parts; // acrender
pub(crate) mod transition; // acrender

use acdom::maps::HashSet;
use std::cell::RefCell;
use std::sync::Arc;

use super::kurbo_css::CssBox;
use crate::cache::{Builder, PaintCache, Piece, Ref};
use crate::color::Color;
use crate::filters::{Reach, convert_filters};
use crate::kurbo_css::NonUniformRoundedRectRadii;
use crate::layers;
use crate::project::AROUND;
use crate::selection::Selections;
use crate::text::DrawTextContext;
use acde_scene::{Filter, PaintScene, RenderCommand, Scene};
use acdom::node::{
    ListItemLayout, ListItemLayoutPosition, Marker, NodeData, RasterImageData, TextInputData,
    TextNodeData,
};
use acdom::object_fit::compute_object_fit;
use acdom::{BaseDocument, ElementData, Homography, Node, NodeId, local_name};
#[cfg(feature = "scrollbars")]
use kurbo::Stroke;

use crate::values::{self, ComputedStyle, Style};
use acdom::acss::properties::keywords::{Direction, ImageRendering, Visibility};
use acdom::acss::values::decoration::ComputedCorner;
use acdom::acss::values::display::Display;
use acdom::acss::values::image::ImageOf;
use acdom::acss::values::transform::ComputedPositionPair;

use kurbo::{self, Affine, BezPath, Insets, Point, Rect, Size, Vec2};
use peniko::{self, BlendMode, Fill, ImageData, ImageSampler};
use taffy::Layout;

use flatten::{Flattening, Place, Seat};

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
    /// The selected text and how it looks
    pub(crate) selections: Selections<'dom>,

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
    /// acrender: elements that are painted in a view transition and not in their own places (see
    /// `transition`)
    pub(crate) shown: HashSet<NodeId>,
    /// acrender: how many boundaries (and pinned elements) painting has entered (see
    /// `with_used_clip`)
    pub(crate) entered: std::cell::Cell<u64>,
    /// acrender: how many clips `with_used_clip` has open
    pub(crate) open_clips: std::cell::Cell<u32>,
    /// acrender: the box whose in-flow child is painted next (set by `draw_flow`, taken by
    /// `render_phase`), for a reference to it (`Ref::flow`)
    pub(crate) flow_parent: std::cell::Cell<Option<NodeId>>,
    /// acrender: how far the filters around what is being painted, in the fragment being recorded,
    /// spread it
    pub(crate) reach: std::cell::Cell<Reach>,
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
            selections: Selections::of(dom),
            cache: None,
            recording: RefCell::new(Vec::new()),
            canvas_background: Self::canvas_background_node(dom),
            scrollport_cull: true,
            canvas: true,
            pieces: RefCell::new(Vec::new()),
            pinned: HashSet::default(),
            pinned_pieces: RefCell::new(Vec::new()),
            shown: dom.shown_in_transition().collect(),
            entered: std::cell::Cell::new(0),
            open_clips: std::cell::Cell::new(0),
            flow_parent: std::cell::Cell::new(None),
            reach: std::cell::Cell::default(),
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
        // acrender: what the host painted under a dark page is light
        if self.canvas
            && self.dom.is_page_dark()
            && let Some(base) = self.dom.page_base()
        {
            scene.fill(Fill::NonZero, Affine::IDENTITY, base, None, &self.shown());
        }
        // acrender: a view transition of the page itself shows the page in it, and nothing else
        let transition = (self.dom.transition_holder()).filter(|_| self.shown.contains(&root_id));
        if let Some(transition) = transition {
            let corner = self.dom.get_client_bounding_rect(transition);
            let corner = corner.map_or(Vec2::ZERO, |rect| Vec2::new(rect.x, rect.y));
            let initial = Vec2::new(self.initial_x, self.initial_y);
            let place = Affine::translate(initial + corner * self.scale);
            match self.cache {
                Some(cache) => {
                    let node = &self.dom.as_ref().tree()[transition];
                    let seat = Seat::of(node, Place::Flat(place), None);
                    self.flatten_frame(scene, cache, transition, seat);
                }
                None => self.paint_element(scene, transition, place),
            }
            #[cfg(feature = "scrollbars")]
            self.draw_viewport_bars(scene, root_transform);
            return;
        }
        let area = (Affine::IDENTITY, self.shown());
        let Some(open) = self.open_canvas(scene, root_element, root_transform, area) else {
            return;
        };
        // acrender: cached painting flattens the root fragment instead
        match self.cache {
            Some(cache) => {
                let root = &self.dom.as_ref().tree()[root_id];
                let place = PaintCache::place(root, root_transform, self.scale);
                let seat = Seat::of(root, Place::Flat(place), None);
                self.flatten_frame(scene, cache, root_id, seat);
            }
            None => self.render_element(scene, root_id, root_transform, viewport_clip_rect),
        }
        #[cfg(feature = "scrollbars")]
        self.draw_viewport_bars(scene, root_transform);
        // (the pieces of the cached fragments are painted after the scene)
        for _ in 0..open {
            match self.cache {
                Some(_) => self.pieces.borrow_mut().push(Piece {
                    commands: Arc::new([RenderCommand::PopLayer]),
                    range: 0..1,
                    transform: Affine::IDENTITY,
                }),
                None => scene.pop_layer(),
            }
        }
        // acrender: no devtools overlays (layout highlight, hovered / selected node)
    }

    /// acrender: paints what the page is on, within `area` (in the space that `transform` maps into
    /// the scene): how many layers it leaves open for the page itself. `None`: nothing of it shows
    fn open_canvas(
        &self,
        scene: &mut Scene,
        root: &Node,
        root_transform: Affine,
        (transform, area): (Affine, Rect),
    ) -> Option<usize> {
        let effects = match self.has_canvas_effects(root.id) {
            true => self.canvas_effects(root),
            false => None,
        };
        if effects
            .as_ref()
            .is_some_and(|(_, opacity, _)| *opacity == 0.0)
        {
            return None;
        }
        let isolated = effects.is_some() || self.isolates_canvas(root);
        let clip = self.canvas_clip(root, root_transform);
        if clip.as_ref().is_some_and(|(_, path)| path.is_empty()) {
            return None;
        }
        let mut open = 0;
        let mut layer = |scene: &mut Scene, (blend, opacity, filter)| {
            let rule = Fill::NonZero;
            scene.push_layer(rule, blend, opacity, transform, &area, filter, None);
            open += 1;
        };
        if isolated {
            let plain = BlendMode::default();
            let (blend, opacity, filter) = effects.unwrap_or((plain, ALMOST_OPAQUE, None));
            match filter {
                // what is clipped is the filtered picture
                Some(filter) if clip.is_some() => {
                    layer(scene, (blend, opacity, None));
                    layers::push_clip(scene, clip.as_ref());
                    layer(scene, (plain, 1.0, Some(filter)));
                }
                filter => {
                    layer(scene, (blend, opacity, filter));
                    layers::push_clip(scene, clip.as_ref());
                }
            }
        } else {
            layers::push_clip(scene, clip.as_ref());
        }
        open += usize::from(clip.is_some());
        if self.canvas {
            self.draw_canvas_background(scene, root_transform);
        }
        Some(open)
    }

    /// acrender: the fragment of `node` at `seat` becomes the frame, after what is in `scene`
    fn flatten_frame(&self, scene: &Scene, cache: &RefCell<PaintCache>, node: NodeId, seat: Seat) {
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
        self.ensure(cache, node, seat, self.viewport());
        let recorded = cache.borrow();
        let area = self.shown();
        let mut frame = Flattening::new(&recorded, self, area, scene.commands.len());
        frame.add(node, Phase::All, seat);
        let Flattening {
            pieces,
            runs,
            mut deferred,
            ..
        } = frame;
        *self.pieces.borrow_mut() = pieces;
        let mut pinned = self.pinned_pieces.borrow_mut();
        while let Some((node, place)) = deferred.pop() {
            let mut own = Flattening::new(&recorded, self, area, 0);
            own.add(node, Phase::All, place);
            deferred.append(&mut own.deferred);
            pinned.push((node, own.pieces));
        }
        drop(recorded);
        let mut cache = cache.borrow_mut();
        for (run, place) in runs {
            cache.ran(run, place);
        }
        cache.end(self.dom);
    }

    /// The viewport in screen coordinates (the initial offset already subtracted)
    fn viewport(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width as f64, self.height as f64)
    }

    /// acrender: the viewport in the scene of a frame
    fn shown(&self) -> Rect {
        self.viewport() + Vec2::new(self.initial_x, self.initial_y)
    }

    /// acrender: where the scene being painted shows (see [`Screen`])
    pub(crate) fn screen(&self) -> Screen<'_> {
        let from_window = Affine::translate((-self.initial_x, -self.initial_y));
        let (placement, viewport) = (self.recording.borrow().last())
            .map_or((Affine::IDENTITY, self.viewport()), |b| {
                (b.placement, b.viewport)
            });
        Screen {
            from_scene: from_window * placement,
            // (what shows through the filters it is in where it is not itself)
            viewport: self.reach.get().seen_in(viewport, placement),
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
    /// element when it has a background (a color or an image layer), else its <body>, unless
    /// either applies any containment (css-contain-2 §2).
    fn canvas_background_node(dom: &BaseDocument) -> Option<NodeId> {
        let has_background = |node: &Node| {
            let display = node.display_style();
            if display.is_none_or(|display| display.is_none() || display.is_contents()) {
                return false;
            }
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
        if root.applies_any_containment() {
            return None;
        }
        root.children
            .iter()
            .filter_map(|id| dom.get_node(*id))
            .find(|n| n.data.is_element_with_tag_name(&local_name!("body")))
            .filter(|body| has_background(body) && !body.applies_any_containment())
            .map(|body| body.id)
    }

    /// acrender: whether something in the page blends with what is in it, and not with what the
    /// page is over, which shows through where the canvas has no opaque color
    fn isolates_canvas(&self, root: &Node) -> bool {
        let color = |node: &Node| {
            let style = node.style()?;
            Some(values::color(style, style.groups.background_color()))
        };
        let canvas = self.canvas_background.and_then(|id| self.dom.get_node(id));
        let opaque = canvas
            .and_then(color)
            .is_some_and(|color| color.components[3] >= 1.0);
        !(self.canvas && opaque) && root.has_blended_layers()
    }

    /// acrender: whether the effects of `node`, the root element, are on the canvas, whose background
    /// is that of the page, as well (Compositing 1 §3.1)
    pub(in crate::render) fn has_canvas_effects(&self, node: NodeId) -> bool {
        self.canvas && (self.dom.try_root_element()).is_some_and(|root| root.id == node)
    }

    /// acrender: the shape the `clip-path` of the root element cuts the canvas to, if any, in the
    /// space of the scene
    fn canvas_clip(&self, root: &Node, root_transform: Affine) -> Option<(Fill, BezPath)> {
        if !self.has_canvas_effects(root.id) {
            return None;
        }
        let layout = *root.final_layout();
        let place = Vec2::new(layout.location.x.into(), layout.location.y.into()) * self.scale;
        let own = root.transform().as_deref().copied().unwrap_or_default();
        let at = root_transform.pre_translate(place) * own;
        let (rule, mut path) = self.element_cx(root, layout, at)?.clip_path_shape()?;
        path.apply_affine(at);
        Some((rule, path))
    }

    /// acrender: how the root element blends with what the page is over, its opacity and its filter,
    /// if any
    fn canvas_effects(&self, root: &Node) -> Option<(BlendMode, f32, Option<Arc<Filter>>)> {
        let style = root.style()?;
        let opacity = style.groups.opacity().0;
        let filter = convert_filters(style, style.groups.filter(), self.scale);
        let blend = root.blend_mode();
        (opacity < 1.0 || filter.is_some() || blend.is_some())
            .then(|| (blend.unwrap_or_default(), opacity, filter.map(Arc::new)))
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

    /// acrender: the scrollbars that the page styles for the viewport, over all it shows: what goes past
    /// the page's own size ends at them
    #[cfg(feature = "scrollbars")]
    fn draw_viewport_bars(&self, scene: &mut Scene, root_transform: Affine) {
        let Some(bars) = self.dom.styled_bars_of_viewport() else {
            return;
        };
        let mut own = Scene::new();
        let at = Affine::translate((self.initial_x, self.initial_y));
        for place in bars.places().filter(|_| self.canvas) {
            let place = place.scale_from_origin(self.scale);
            layers::push_layer(&mut own, &place, 1.0, at, None, None);
            self.draw_canvas_background(&mut own, root_transform);
            own.pop_layer();
        }
        self.draw_styled_bars(&mut own, bars, at);
        if own.commands.is_empty() {
            return;
        }
        match self.cache {
            Some(_) => {
                let range = 0..own.commands.len();
                self.pieces.borrow_mut().push(Piece {
                    commands: own.commands.into(),
                    range,
                    transform: Affine::IDENTITY,
                });
            }
            None => scene.commands.append(&mut own.commands),
        }
    }

    /// acrender: `bars` with the corner they are placed from at the origin of `transform`: the box of
    /// each part, and white where they meet if nothing styles that, as Chrome draws them
    #[cfg(feature = "scrollbars")]
    pub(crate) fn draw_styled_bars(
        &self,
        scene: &mut Scene,
        bars: &acdom::StyledBars,
        transform: Affine,
    ) {
        if let Some(corner) = bars.bare_corner() {
            let corner = corner.scale_from_origin(self.scale);
            scene.fill(Fill::NonZero, transform, Color::WHITE, None, &corner);
        }
        for id in bars.boxes() {
            self.draw_bar_box(scene, id, transform);
        }
    }

    /// acrender: a box that `::-webkit-scrollbar`, a part of it or `::-webkit-resizer` styles, laid
    /// out from the origin of `transform`
    #[cfg(feature = "scrollbars")]
    pub(crate) fn draw_bar_box(&self, scene: &mut Scene, id: NodeId, transform: Affine) {
        let Some(node) = self.dom.get_node(id) else {
            return;
        };
        if let Some(builder) = self.recording.borrow_mut().last_mut() {
            builder.visit(self.dom, node, None);
        }
        let layout = *node.final_layout();
        if layout.size.width <= 0.0 || layout.size.height <= 0.0 {
            return;
        }
        let at = Vec2::new(layout.location.x.into(), layout.location.y.into()) * self.scale;
        if let Some(cx) = self.element_cx(node, layout, transform.pre_translate(at)) {
            cx.draw_own_box(scene);
        }
    }

    /// acrender: records `node_id`'s fragment in its local space (border box at the origin, before
    /// its own transform); boundary children inside it become references
    fn record(
        &self,
        cache: &RefCell<PaintCache>,
        node_id: NodeId,
        (placement, viewport): (Affine, Rect),
    ) {
        let location = self.dom.as_ref().tree()[node_id].final_layout().location;
        let origin = Vec2::new(location.x as f64, location.y as f64) * self.scale;
        self.recording
            .borrow_mut()
            .push(Builder::new(node_id, placement, viewport));
        let mut scene = Scene::new();
        let around = self.reach.take();
        self.render_element(&mut scene, node_id, Affine::translate(-origin), viewport);
        self.reach.set(around);
        let builder = self.recording.borrow_mut().pop().expect("recording stack");
        cache.borrow_mut().store(node_id, scene, builder, self.dom);
    }

    /// acrender: makes `node_id`'s fragment current (reused or re-recorded) for `placement` (its
    /// local space → the scene), then those it references (once each: a box painted in phases is
    /// referenced in each). `area`: what of the screen it is for
    fn ensure(&self, cache: &RefCell<PaintCache>, node_id: NodeId, seat: Seat, area: Rect) {
        let (placement, viewport) = match seat.place {
            Place::Flat(placement) => (placement, area),
            Place::Seen(seen) => self.plane_shown(&cache.borrow(), node_id, &seen, area),
        };
        if !cache.borrow_mut().reuse(
            self.dom,
            node_id,
            (&self.selections, &self.pinned),
            placement,
            viewport,
        ) {
            self.record(cache, node_id, (placement, viewport));
        }
        // By index, not a copy of the list: ensuring a child stores only the child's fragment
        let at = |i: usize| {
            cache
                .borrow()
                .get(node_id)
                .and_then(|f| f.refs.get(i).copied())
        };
        let mut ensured = HashSet::default();
        for r in (0..).map_while(at) {
            if !ensured.insert(r.node) {
                continue;
            }
            if self.is_left_out(&r) || r.shows == crate::cache::Shows::Picture {
                continue;
            }
            if let Some(child) = self.dom.get_node(r.node)
                && let Some(seat) = self.seat_of(&seat, child, &r)
            {
                let area = r.reach.seen_in(area, placement);
                acdom::with_stack(|| self.ensure(cache, r.node, seat, area));
            }
        }
    }

    /// What the fragment of `node_id`, seen in perspective, is recorded for: the part of its own
    /// space that shows in `area`, and more around it, so that it is not recorded anew each time
    /// it turns a little
    fn plane_shown(
        &self,
        cache: &PaintCache,
        node_id: NodeId,
        seen: &Homography,
        area: Rect,
    ) -> (Affine, Rect) {
        let initial = Vec2::new(self.initial_x, self.initial_y);
        let placement = Affine::translate(initial);
        let around = (area + initial).inflate(AROUND, AROUND);
        let shown = (seen.inverse())
            .map_or(Rect::ZERO, |back| back.rect_bbox(around))
            .intersect(EVERYWHERE)
            - initial;
        let before = cache.recorded_for(node_id, placement);
        let viewport = before
            .filter(|before| before.union(shown) == *before)
            .unwrap_or_else(|| shown.inflate(shown.width() / 4.0, shown.height() / 4.0));
        (placement, viewport)
    }

    /// acrender: paints just the element `node_id` and its subtree, without the document background
    /// or its ancestors' transforms, opacity and clips: `transform` maps the element's border box
    /// (at the origin, in physical pixels) into `scene`; the element's own transform still applies.
    pub fn paint_element(&self, scene: &mut Scene, node_id: NodeId, transform: Affine) {
        let location = self.dom.as_ref().tree()[node_id].final_layout().location;
        let origin = Vec2::new(location.x as f64, location.y as f64) * self.scale;
        self.render_element(
            scene,
            node_id,
            transform * Affine::translate(-origin),
            EVERYWHERE,
        );
    }

    /// acrender: paints the box in space `node` and what is in it where it is seen, on its own and
    /// not into a fragment: `place` puts its border box, before any transform. Its planes and
    /// those of the boxes that share its space are recorded for this one time
    pub(crate) fn paint_in_space(&self, scene: &mut Scene, node: &Node, place: Affine) {
        let cache = RefCell::new(PaintCache::default());
        let seat = Seat::of(node, Place::Flat(place), None);
        let area = (self.screen()).part(Affine::IDENTITY, EVERYWHERE, 0.0);
        let initial = Vec2::new(self.initial_x, self.initial_y);
        self.ensure(&cache, node.id, seat, area - initial);
        let cache = cache.borrow();
        let mut frame = Flattening::new(&cache, self, area, 0);
        frame.add(node.id, Phase::All, seat);
        for piece in frame.pieces {
            let commands = piece.commands[piece.range].iter().cloned();
            scene
                .commands
                .extend(commands.map(|command| command.transformed(piece.transform)));
        }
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
            data: image.pixels(),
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

/// Where nothing is cut
const EVERYWHERE: Rect = Rect::new(-1e9, -1e9, 1e9, 1e9);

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

    /// What shows of the space that `transform` maps into the scene: the viewport mapped back (its bounding box)
    pub(crate) fn seen(&self, transform: Affine) -> Rect {
        let to_screen = self.from_scene * transform;
        match to_screen.determinant().abs() > 1e-12 {
            true => to_screen.inverse().transform_rect_bbox(self.viewport),
            false => Rect::ZERO,
        }
    }

    /// The same grown by `margin`. Where that leaves part of `bounds` (in that
    /// space) out, the fragment being recorded is right only where it was placed, as when an
    /// element is culled
    pub(crate) fn part(&self, transform: Affine, bounds: Rect, margin: f64) -> Rect {
        let visible = match self.seen(transform) {
            Rect::ZERO => Rect::ZERO,
            seen => seen.inflate(margin, margin),
        };
        let inside = visible.x0 <= bounds.x0
            && visible.y0 <= bounds.y0
            && bounds.x1 <= visible.x1
            && bounds.y1 <= visible.y1;
        if !inside {
            self.cut_short();
        }
        visible
    }

    /// Something was left out as it does not show: the fragment being recorded is right only where it was placed
    pub(crate) fn cut_short(&self) {
        if let Some(recording) = self.recording
            && let Some(builder) = recording.borrow_mut().last_mut()
        {
            builder.cut_short();
        }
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
    /// acrender: set for a row, a column or a group of them of a table, which paints its background
    /// on its cells (`frame`): the area its images are placed in (`table_parts`)
    positioning_area: Option<Rect>,
    /// acrender: set for a piece of an inline element that wraps: all its pieces as one box, which
    /// its images are placed in
    strip: Option<CssBox>,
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
    legend: Option<(&Node, taffy::Point<f32>)>,
    scale: f64,
) -> (CssBox, Option<Rect>) {
    let Some((legend, at)) = legend else {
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
    let (x, y) = (at.x as f64, at.y as f64);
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
