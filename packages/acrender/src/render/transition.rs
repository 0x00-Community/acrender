//! acrender: the pictures of a view transition (see acdom `view_transition`): what the elements
//! that have a `view-transition-name` showed before the page changed, recorded once, and what they
//! show now, painted into `::view-transition-new()` instead of where they are.
//!
//! Each picture has the border box of its element at the origin, without the element's own
//! transform (its group has that) and with everything else it paints with: opacity, filters,
//! blending with nothing. What sticks out of the border box is in it, other elements of the
//! transition inside it are not. The picture of the root element is the viewport: the canvas with
//! its background, and the page as it is scrolled.
//!
//! In the cached paint both are references in the fragment of their pseudo-element
//! ([`Shows`]): an element shown there keeps the fragments it had.

use std::cell::RefCell;

use acde_scene::{PaintScene as _, Scene};
use acdom::view_transition::{TransitionError, TransitionPicture};
use acdom::{BaseDocument, Node, NodeId};
use kurbo::{Affine, Rect, Size, Vec2};
use peniko::Fill;

use super::ElementCx;
use super::flatten::{Flattening, Place, Seat};
use super::{DocumentPainter, Phase};
use crate::cache::{PaintCache, Ref, Shows};

/// Records what each element with a `view-transition-name` shows, and begins a transition from it
pub fn capture_transition(
    doc: &mut BaseDocument,
    (scale, width, height): (f64, u32, u32),
    canvas: bool,
) -> Result<(), TransitionError> {
    let named = doc.named_elements()?;
    let mut painter = DocumentPainter::new(doc, scale, width, height, 0.0, 0.0);
    painter.canvas = canvas;
    painter.scrollport_cull = false;
    painter.shown = named.iter().map(|element| element.node).collect();
    let cache = RefCell::new(PaintCache::default());
    let captured = named.into_iter().filter_map(|element| {
        let mut scene = Scene::new();
        painter.capture(&mut scene, &cache, element.node);
        painter.dom.captured(element, scene.commands.into())
    });
    let captured = captured.collect();
    drop(painter);
    doc.begin_transition(captured);
    Ok(())
}

impl DocumentPainter<'_, '_> {
    /// Whether what a fragment has of `r` is painted in the transition, or is the transition of the page itself
    pub(crate) fn is_left_out(&self, r: &Ref) -> bool {
        let is_transition = || {
            let root = self.dom.try_root_element().map(|root| root.id);
            self.dom.transition_holder() == Some(r.node)
                && root.is_some_and(|root| self.shown.contains(&root))
        };
        r.shows == Shows::Child && (self.shown.contains(&r.node) || is_transition())
    }

    /// Where `child`, which `r` refers to, goes from the fragment at `seat`
    pub(in crate::render) fn seat_of(&self, seat: &Seat, child: &Node, r: &Ref) -> Option<Seat> {
        match r.shows == Shows::Snapshot && !self.is_root(child.id) {
            true => Seat::untransformed(child, seat.place.after(r.transform)),
            false => Some(seat.of_child(child, r.transform, self.scale)),
        }
    }

    fn is_root(&self, node: NodeId) -> bool {
        self.dom
            .try_root_element()
            .is_some_and(|root| root.id == node)
    }

    /// Records the picture of `node`
    fn capture(&self, scene: &mut Scene, cache: &RefCell<PaintCache>, node: NodeId) {
        let (mut around, mut shift) = (self.viewport(), Vec2::ZERO);
        if !self.is_root(node) {
            // what may come into view while it moves
            let (place, by) = self.dom.place_in_viewport(node).unwrap_or_default();
            shift = by;
            let place = Affine::scale(self.scale) * place * Affine::scale(1.0 / self.scale);
            if place.determinant().abs() > 1e-12 {
                around = place.inverse().transform_rect_bbox(around);
            }
            let ink = self.dom.get_node(node).map(Node::seen_ink);
            around = near(around, ink.unwrap_or_default());
            around = around.inflate(around.width(), around.height());
        }
        self.paint_now(scene, cache, node, Affine::translate(shift), around);
    }

    /// Paints what `node` shows now, on its own: `transform` puts its picture into the scene.
    /// `around`: what is needed of it
    fn paint_now(
        &self,
        scene: &mut Scene,
        cache: &RefCell<PaintCache>,
        node: NodeId,
        transform: Affine,
        around: Rect,
    ) {
        let Some(element) = self.dom.get_node(node) else {
            return;
        };
        let place = Place::Flat(transform);
        if !self.is_root(node) {
            if let Some(seat) = Seat::untransformed(element, place) {
                self.append(scene, cache, node, seat, around);
            }
            return;
        }
        self.with_page(scene, transform, |scene, page| {
            let place = Place::Flat(PaintCache::place(element, page, self.scale));
            self.append(scene, cache, node, Seat::of(element, place, None), around);
        });
    }

    fn append(
        &self,
        scene: &mut Scene,
        cache: &RefCell<PaintCache>,
        node: NodeId,
        seat: Seat,
        area: Rect,
    ) {
        self.ensure(cache, node, seat, area);
        let cache = cache.borrow();
        let mut frame = Flattening::new(&cache, self, area, 0);
        frame.add(node, Phase::All, seat);
        for piece in frame.pieces {
            let commands = piece.commands[piece.range].iter().cloned();
            let placed = commands.map(|command| command.transformed(piece.transform));
            scene.commands.extend(placed);
        }
    }

    /// The viewport at `transform`: what the page is on, and in it what `paint` paints, which gets
    /// the transform of the scrolled page
    fn with_page(
        &self,
        scene: &mut Scene,
        transform: Affine,
        paint: impl FnOnce(&mut Scene, Affine),
    ) {
        let Some(root) = self.dom.try_root_element() else {
            return;
        };
        let scroll = self.dom.as_ref().viewport_scroll();
        let page = transform.pre_translate(Vec2::new(-scroll.x, -scroll.y) * self.scale);
        let viewport = self.viewport();
        scene.push_clip_layer(Fill::NonZero, transform, &viewport);
        if let Some(base) = self.dom.page_base() {
            scene.fill(Fill::NonZero, transform, base, None, &viewport);
        }
        if let Some(open) = self.open_canvas(scene, root, page, (transform, viewport)) {
            paint(scene, page);
            for _ in 0..open {
                scene.pop_layer();
            }
        }
        scene.pop_layer();
    }
}

/// `area`, moved no further than it takes to lie against `ink`
fn near(area: Rect, ink: Rect) -> Rect {
    let along = |from: f64, to: f64, ink_from: f64, ink_to: f64| {
        (ink_from - to).max(0.0) - (from - ink_to).max(0.0)
    };
    area + Vec2::new(
        along(area.x0, area.x1, ink.x0, ink.x1),
        along(area.y0, area.y1, ink.y0, ink.y1),
    )
}

impl ElementCx<'_, '_> {
    /// What a `::view-transition-old()` or `::view-transition-new()` shows, as the picture of an `<img>`
    pub(in crate::render) fn draw_transition_picture(&self, scene: &mut Scene) {
        let node = self.node.id;
        let Some(picture) = self.context.dom.transition_picture(node) else {
            return;
        };
        let (TransitionPicture::Old(_, size) | TransitionPicture::New(_, size, _)) = picture;
        if size.width <= 0.0 || size.height <= 0.0 {
            return;
        }
        let natural = taffy::Size {
            width: size.width as f32,
            height: size.height as f32,
        };
        let content = self.frame.content_box;
        let container = taffy::Size {
            width: content.width() as f32,
            height: content.height() as f32,
        };
        let px = self.scale_of_images() as f32;
        let (shown, (x, y)) = self.place_of_object(container, natural, px);
        let corner = content.origin().to_vec2();
        let is_whole = self.shown_part(natural, px).is_none()
            && (shown.width - natural.width).abs() < 1.0
            && (shown.height - natural.height).abs() < 1.0;
        let transform = match is_whole && self.is_as_large_as(size) {
            true => self.transform.pre_translate(corner),
            false => (self.transform)
                .pre_translate(corner + Vec2::new(x.into(), y.into()))
                .pre_scale_non_uniform(
                    f64::from(shown.width / natural.width),
                    f64::from(shown.height / natural.height),
                ),
        };
        if *self.style.groups.overflow_x() == acdom::acss::properties::keywords::Overflow::Visible {
            return self.place_picture(scene, picture, transform);
        }
        self.with_replaced_content_clip(scene, container, shown, x, y, |scene| {
            self.place_picture(scene, picture, transform);
        });
    }

    /// Whether the content box is as large as `picture` but for what putting its edges on whole
    /// pixels does: the picture is not resampled then
    fn is_as_large_as(&self, picture: Size) -> bool {
        let laid_out = self.node.unrounded_layout().content_box_size();
        let (width, height) = (f64::from(laid_out.width), f64::from(laid_out.height));
        let near = |a: f64, b: f64, by: f64| (a * self.scale - b).abs() < by;
        let content = self.frame.content_box.size() / self.scale;
        // (the layout is in the axes of the box around it)
        let same =
            |width, height| near(width, picture.width, 0.02) && near(height, picture.height, 0.02);
        near(content.width, picture.width, 1.0)
            && near(content.height, picture.height, 1.0)
            && (same(width, height) || same(height, width))
    }

    fn place_picture(&self, scene: &mut Scene, picture: TransitionPicture, transform: Affine) {
        let painter = self.context;
        if painter.recording.borrow().is_empty() {
            match picture {
                TransitionPicture::Old(commands, _) => {
                    let commands = commands.iter().cloned();
                    let placed = commands.map(|command| command.transformed(transform));
                    scene.commands.extend(placed);
                }
                TransitionPicture::New(node, _, shift) => {
                    let transform = transform.pre_translate(shift);
                    let cache = RefCell::new(PaintCache::default());
                    painter.paint_now(scene, &cache, node, transform, painter.viewport());
                }
            }
            return;
        }
        match picture {
            TransitionPicture::Old(..) => {
                self.refer(scene, self.node.id, transform, Shows::Picture);
            }
            TransitionPicture::New(node, ..) if painter.is_root(node) => {
                painter.with_page(scene, transform, |scene, page| {
                    self.refer(scene, node, page, Shows::Snapshot);
                });
            }
            TransitionPicture::New(node, _, shift) => {
                let transform = transform.pre_translate(shift);
                self.refer(scene, node, transform, Shows::Snapshot);
            }
        }
    }

    fn refer(&self, scene: &Scene, node: NodeId, transform: Affine, shows: Shows) {
        let painter = self.context;
        painter.entered.set(painter.entered.get() + 1);
        if let Some(builder) = painter.recording.borrow_mut().last_mut() {
            builder.volatile = true;
            builder.refs.push(Ref {
                at: scene.commands.len(),
                node,
                transform,
                phase: Phase::All,
                slice: builder.slice,
                flow: None,
                reach: painter.reach.get(),
                shows,
            });
        }
    }
}
