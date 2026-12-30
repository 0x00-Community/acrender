//! acrender: the room floats leave the lines beside them when `shape-outside` gives them a shape
//! (CSS Shapes 1). Taffy knows floats by their margin boxes: the lines look for their room here
//! where one of the floats around them has a shape. Other floats, and boxes that are formatting
//! contexts of their own, stay beside the margin box.

mod image;
#[cfg(test)]
mod tests;

use crate::maps::HashMap;
use std::cell::RefCell;
use std::rc::Rc;

use acss::values::shape::{GeometryBox, ShapeOutsideOf};
use kurbo::{BezPath, Insets, PathEl, Point, Rect, Vec2};
use taffy::{
    BlockContext, BlockFormattingContext, BlockItemStyle as _, Clear, ContentSlot, CoreStyle as _,
    Float, FloatDirection, LayoutInput, ResolveOrZero as _, Size,
};

use crate::css_values::resolve;
use crate::layout::{LayoutPassState, resolve_calc_value};
use crate::node::ClipFrame;
use crate::traits::node_id::NodeId;

/// What counts as nothing, in CSS px
const NOTHING: f64 = 1e-3;

/// How far a curve may be from the lines it is cut into, in CSS px
const FLATNESS: f64 = 0.01;

/// How far down a line that does not fit beside a shape goes at a time, in CSS px, as in Chrome
const STEP: f32 = 1.0;

/// The floats a layout pass has laid out so far
#[derive(Debug, Clone, Default)]
pub(crate) struct FloatShapes(Rc<RefCell<Known>>);

#[derive(Debug, Default)]
struct Known {
    floats: HashMap<NodeId, Room>,
    has_shapes: bool,
}

/// The room of a float
#[derive(Debug, Clone)]
struct Room {
    side: FloatDirection,
    /// The size of its margin box
    size: Size<f32>,
    /// The width its percentages are of
    basis: Option<f32>,
    /// Its shape, unless that is all of the margin box
    outline: Option<Rc<Outline>>,
}

/// The shape of a float, from the corner of its margin box, in the axes of the layout
#[derive(Debug, Default)]
struct Outline {
    edges: Vec<[Point; 2]>,
    /// How far around the edges it reaches (`shape-margin`)
    margin: f64,
}

impl Outline {
    fn new(path: &BezPath, margin: f64, map: impl Fn(Point) -> Point) -> Self {
        let mut edges = Vec::new();
        let (mut first, mut last) = (Point::ZERO, Point::ZERO);
        kurbo::flatten(path, FLATNESS, |element| match element {
            PathEl::MoveTo(to) => {
                edges.push([last, first]);
                (first, last) = (to, to);
            }
            PathEl::LineTo(to) => {
                edges.push([last, to]);
                last = to;
            }
            PathEl::ClosePath => {
                edges.push([last, first]);
                last = first;
            }
            PathEl::QuadTo(..) | PathEl::CurveTo(..) => {}
        });
        edges.push([last, first]);
        edges.retain(|[from, to]| from != to);
        for edge in &mut edges {
            *edge = edge.map(&map);
        }
        Self { edges, margin }
    }

    /// From where to where across the shape is anywhere between `from` and `to` down
    fn between(&self, from: f64, to: f64) -> Option<[f64; 2]> {
        let reach = |away: f64| {
            let edges = self.edges.iter();
            let reaches = edges.filter_map(|edge| self.reach(edge, (from, to), away));
            reaches.reduce(f64::max).map(|reach| reach * away)
        };
        Some([reach(-1.0)?, reach(1.0)?])
    }

    /// How far `edge`, with the margin around it, goes to the side `away` (`1` the right, `-1` the
    /// left) between `from` and `to` down
    fn reach(&self, edge: &[Point; 2], (from, to): (f64, f64), away: f64) -> Option<f64> {
        let [a, b] = edge.map(|at| Point::new(at.x * away, at.y));
        let (top, bottom) = (a.y.min(b.y), a.y.max(b.y));
        if bottom + self.margin <= from + NOTHING || top - self.margin >= to - NOTHING {
            return None;
        }
        let along = b - a;
        // (how far down the margin's point is from the one it is of, on the side looked for)
        let down = match along.hypot() {
            0.0 => 0.0,
            length => -along.x * along.y.signum() / length * self.margin,
        };
        let of = |y: f64| {
            let y = y.clamp(top, bottom);
            let x = match bottom - top {
                0.0 => a.x.max(b.x),
                _ => a.x + (y - a.y) / (b.y - a.y) * (b.x - a.x),
            };
            let out = (from - y).max(y - to).max(0.0);
            (out <= self.margin).then(|| x + (self.margin * self.margin - out * out).sqrt())
        };
        [from, to, from - down, to - down, top, bottom]
            .into_iter()
            .filter_map(of)
            .reduce(f64::max)
    }
}

impl FloatShapes {
    /// Whether a float has a shape
    pub(super) fn is_any(&self) -> bool {
        self.0.borrow().has_shapes
    }

    /// Room for a line `height` high at `y` or below it, below the one `after` if there is one: what
    /// [`BlockContext::find_content_slot`] finds, but beside the shapes of the floats
    pub(super) fn find(
        &self,
        block: &BlockContext<'_>,
        y: f32,
        height: f32,
        after: Option<&ContentSlot>,
    ) -> ContentSlot {
        let segment = after.and_then(|slot| slot.segment_id);
        let plain = block.find_content_slot(y, height, Clear::None, segment);
        let known = self.0.borrow();
        if !known.has_shapes {
            return plain;
        }
        let y = match after {
            Some(after) if plain.y > after.y => plain.y.min(after.y + STEP),
            Some(after) => after.y + STEP,
            None => y,
        };
        let none = BlockFormattingContext::new()
            .root_block_context()
            .float_mark();
        let floats = block.floats_placed_since(none).filter_map(|(id, at)| {
            let room = known.floats.get(&NodeId::from_u64(id))?;
            (at.y + room.size.height > y).then_some((at, room))
        });
        let floats: Vec<_> = floats.collect();
        if !floats.iter().any(|(_, room)| room.outline.is_some()) {
            return plain;
        }
        let bottom = block.cleared_threshold(Clear::Both).unwrap_or(y).max(y);
        let all = block.find_content_slot(bottom + STEP, 0.0, Clear::None, None);
        let at_top = block
            .find_content_slot(y, 0.0, Clear::None, None)
            .segment_id;
        let (mut start, mut end) = (all.x, all.x + all.width);
        for (at, room) in floats {
            // (all of a line is beside a float that is beside some of it)
            let (from, to) = (
                f64::from((y - at.y).max(0.0)),
                f64::from((y + height - at.y).min(room.size.height)),
            );
            let to = to.max(from + 2.1 * NOTHING);
            if f64::from(y + height - at.y) <= 0.0 && y < at.y {
                continue;
            }
            let width = f64::from(room.size.width);
            let across = match &room.outline {
                Some(outline) => outline.between(from, to),
                None => Some([0.0, width]),
            };
            let Some([left, right]) = across.filter(|[left, right]| *left < width && *right > 0.0)
            else {
                continue;
            };
            match room.side {
                FloatDirection::Left => start = start.max(at.x + right.min(width) as f32),
                FloatDirection::Right => end = end.min(at.x + left.max(0.0) as f32),
            }
        }
        ContentSlot {
            segment_id: Some(at_top.unwrap_or(0)),
            x: start,
            y,
            width: end - start,
            height,
        }
    }
}

impl LayoutPassState<'_> {
    /// Notes how large the box `node` came out, if it is a float
    pub(crate) fn note_float(&self, node: NodeId, inputs: LayoutInput, size: Size<f32>) {
        let Some(computed) = self.nodes[node].style() else {
            return;
        };
        if *computed.groups.float() == acss::properties::keywords::Float::None {
            return;
        }
        let style = self.child_layout_style(&self.nodes[node]);
        let side = match style.float() {
            Float::None => return,
            Float::Left => FloatDirection::Left,
            Float::Right => FloatDirection::Right,
        };
        let basis = inputs.parent_size.width;
        let margin = style.margin().resolve_or_zero(basis, resolve_calc_value);
        let outer = size + margin.sum_axes();
        // (it is laid out more than once in a pass)
        let known = self.float_shapes.0.borrow();
        let is_known = |room: &Room| (room.size, room.basis, room.side) == (outer, basis, side);
        if known.floats.get(&node).is_some_and(is_known) {
            return;
        }
        drop(known);
        let shape = computed.groups.shape_outside();
        let outline = (!matches!(shape, ShapeOutsideOf::None)).then(|| {
            let border = style.border().resolve_or_zero(basis, resolve_calc_value);
            let padding = style.padding().resolve_or_zero(basis, resolve_calc_value);
            #[cfg(feature = "writing-mode")]
            let frame = self.layout_wm;
            #[cfg(not(feature = "writing-mode"))]
            let frame = acss_taffy::Frame::default();
            let [margin, border, padding] =
                [margin, border, padding].map(|sides| insets(frame.physical_rect(sides)));
            // (`logical_size` is its own inverse)
            let size = frame.logical_size(size);
            let boxes = ClipFrame {
                border_box: Rect::new(0.0, 0.0, size.width.into(), size.height.into()),
                margin,
                border,
                padding,
            };
            let zoom = computed.effective_zoom();
            let around = resolve(computed.groups.shape_margin(), basis.unwrap_or(0.0), zoom);
            let around = f64::from(around.max(0.0));
            let corner = boxes.rect(GeometryBox::MarginBox);
            let (is_turned, is_from_right) = (frame.swaps_axes(), !frame.is_vertical_lr());
            let map = |at: Point| {
                let at = at - corner.origin().to_vec2();
                match (is_turned, is_from_right) {
                    (false, _) => at,
                    (true, false) => Point::new(at.y, at.x),
                    (true, true) => Point::new(at.y, corner.width() - at.x),
                }
            };
            let node = &self.nodes[node];
            match shape {
                ShapeOutsideOf::None => None,
                ShapeOutsideOf::Image(image) => {
                    let image = crate::preload::used_image(self.viewport(), image).0;
                    let of = (&**computed, node.element_data()?);
                    let area = boxes.rect(GeometryBox::ContentBox);
                    let is_dark = computed.groups.color_scheme().is_dark(self.prefers_dark());
                    let pictures = image::Pictures { of, zoom, is_dark };
                    pictures.outline(image, area, around, map, is_turned)
                }
                ShapeOutsideOf::Shape(shape, of) => {
                    let of = of.unwrap_or(GeometryBox::MarginBox);
                    let path = match shape {
                        Some(shape) => {
                            let (area, zoom) = (boxes.rect(of), f64::from(zoom));
                            crate::css_paths::basic_shape(computed, shape, area, zoom)
                        }
                        None => box_path(node, &boxes, of),
                    };
                    Some(Outline::new(&path, around, map))
                }
            }
        });
        let outline = outline.flatten().map(Rc::new);
        drop(style);
        let mut known = self.float_shapes.0.borrow_mut();
        known.has_shapes |= outline.is_some();
        let room = Room {
            side,
            size: outer,
            basis,
            outline,
        };
        known.floats.insert(node, room);
    }

    /// Notes that the float `node` takes `size` at the side `side`, whatever its size
    pub(super) fn note_room(&self, node: NodeId, side: FloatDirection, size: Size<f32>) {
        let mut known = self.float_shapes.0.borrow_mut();
        if let Some(room) = known.floats.get_mut(&node) {
            (room.side, room.size) = (side, size);
        }
    }
}

fn insets(of: taffy::Rect<f32>) -> Insets {
    let of = of.map(f64::from);
    Insets::new(of.left, of.top, of.right, of.bottom)
}

/// The box `of` of `node` with its corners: those of the border box, less round inside of it and
/// rounder outside (CSS Shapes 1 §3.2)
fn box_path(node: &crate::Node, boxes: &ClipFrame, of: GeometryBox) -> BezPath {
    let own = boxes.border_box;
    let radii = crate::layout::offset::corner_radii(node, own.size());
    let [a, b, c, d] = radii;
    let fits = [
        (own.width(), a.x + b.x),
        (own.height(), b.y + c.y),
        (own.width(), c.x + d.x),
        (own.height(), d.y + a.y),
    ];
    let fits = (fits.into_iter().filter(|(side, wanted)| wanted > side))
        .fold(1.0, |least: f64, (side, wanted)| least.min(side / wanted));
    let inset = boxes.inset(of);
    let one = |radius: f64, inset: f64| {
        let radius = radius * fits;
        match (radius > 0.0, -inset) {
            (false, _) => 0.0,
            (true, out) if out > radius => radius + out * (1.0 + (radius / out - 1.0).powi(3)),
            (true, out) => (radius + out).max(0.0),
        }
    };
    let radii = [
        Vec2::new(one(a.x, inset.x0), one(a.y, inset.y0)),
        Vec2::new(one(b.x, inset.x1), one(b.y, inset.y0)),
        Vec2::new(one(c.x, inset.x1), one(c.y, inset.y1)),
        Vec2::new(one(d.x, inset.x0), one(d.y, inset.y1)),
    ];
    crate::css_paths::rounded_rect(boxes.rect(of), radii)
}
