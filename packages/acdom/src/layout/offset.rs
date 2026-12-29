//! acrender: motion paths (motion-1): `offset-path` puts the anchor of a box somewhere on a path, turned as that goes
//! there. It is a part of the transform of the box, between `scale` and `transform`.
//!
//! As in Chrome, the coordinates of `path()` are from the top left of the box itself. Those of the other shapes, of
//! the element `url()` names, of a ray and of a box alone are of a box of its containing block.

use acss::ComputedStyle;
use acss::properties::Groups;
use acss::properties::keywords::Position;
use acss::values::angle::ComputedAngle;
use acss::values::shape::{
    ClipPathOf, ComputedOffsetShape, GeometryBox, OffsetPositionOf, OffsetShapeOf, RaySize, ShapeOf,
};
use acss::values::transform::ComputedPositionPair;
use kurbo::{BezPath, Rect, Size, Vec2};

use crate::along::Along;
use crate::css_values::{position_px, resolve};
use crate::layout::damage::RestyleDamage;
use crate::{BaseDocument, Node, NodeId};

/// Where a box is on its path, in unzoomed px
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Offset {
    /// The place of its anchor, from the top left of its border box
    pub(crate) at: Vec2,
    pub(crate) degrees: f64,
    /// The anchor, when that is not the transform origin
    pub(crate) anchor: Option<Vec2>,
}

/// The box of the containing block that a path is in, in unzoomed px
struct Around {
    size: Size,
    /// Where the box that moves is in it
    own: Vec2,
    /// The radii of its corners
    radii: [Vec2; 4],
    /// Half of the longer side of the box that moves
    reach: f64,
}

pub(crate) fn has_offset(groups: &Groups) -> bool {
    !matches!(groups.offset_path(), ClipPathOf::None)
}

pub(crate) fn offset_changed(o: &Groups, n: &Groups) -> bool {
    o.offset_path() != n.offset_path()
        || o.offset_distance() != n.offset_distance()
        || o.offset_rotate() != n.offset_rotate()
        || o.offset_anchor() != n.offset_anchor()
        || o.offset_position() != n.offset_position()
}

/// A place on a path and the direction there, in degrees
type Place = (Vec2, f64);

fn px_of(style: &ComputedStyle, position: &ComputedPositionPair, size: Size) -> Vec2 {
    Vec2::new(
        position_px(style, &position.x, size.width, 1.0),
        position_px(style, &position.y, size.height, 1.0),
    )
}

/// The place `offset-distance` is at on `path`
fn along(style: &ComputedStyle, path: &BezPath) -> Place {
    let start = match path.elements().first() {
        Some(kurbo::PathEl::MoveTo(start)) => start.to_vec2(),
        _ => return (Vec2::ZERO, 0.0),
    };
    let track = Along::new(path, false, |_| 0.0);
    // (all of it is its end, or its start again, to the last digit)
    let length = track.length as f32;
    let distance = style.groups.offset_distance().resolve(length);
    let closed = matches!(path.elements().last(), Some(kurbo::PathEl::ClosePath));
    let distance = match closed && length > 0.0 {
        true => distance.rem_euclid(length),
        false => distance.clamp(0.0, length),
    };
    track
        .at(f64::from(distance).min(track.length))
        .map_or((start, 0.0), |place| {
            let [a, b, ..] = place.as_coeffs();
            (place.translation(), b.atan2(a).to_degrees())
        })
}

/// How long the ray from `from` in the direction `towards` is in a box of the size `size`
fn ray_length(size: RaySize, from: Vec2, towards: Vec2, Size { width, height }: Size) -> f64 {
    let sides = [from.x, width - from.x, from.y, height - from.y].map(f64::abs);
    let corners = [(0.0, 0.0), (width, 0.0), (0.0, height), (width, height)]
        .map(|corner| (Vec2::from(corner) - from).hypot());
    let nearest = |all: [f64; 4]| all.into_iter().fold(f64::INFINITY, f64::min);
    let farthest = |all: [f64; 4]| all.into_iter().fold(0.0, f64::max);
    match size {
        RaySize::ClosestSide => nearest(sides),
        RaySize::FarthestSide => farthest(sides),
        RaySize::ClosestCorner => nearest(corners),
        RaySize::FarthestCorner => farthest(corners),
        RaySize::Sides => {
            let is_inside = (0.0..=width).contains(&from.x) && (0.0..=height).contains(&from.y);
            if !is_inside {
                return 0.0;
            }
            let until = |from: f64, towards: f64, side: f64| match towards {
                0.0 => f64::INFINITY,
                _ if towards > 0.0 => (side - from) / towards,
                _ => -from / towards,
            };
            until(from.x, towards.x, width).min(until(from.y, towards.y, height))
        }
    }
}

/// The place on the path of `shape` in the box `around`, from the top left of that
fn on_shape(
    doc: &BaseDocument,
    style: &ComputedStyle,
    shape: &ComputedOffsetShape,
    around: &Around,
) -> Place {
    let groups = &style.groups;
    let center = (around.size / 2.0).to_vec2();
    let start = match groups.offset_position() {
        OffsetPositionOf::Normal => center,
        OffsetPositionOf::Auto => around.own,
        OffsetPositionOf::Position(position) => px_of(style, position, around.size),
    };
    match shape {
        OffsetShapeOf::Ray {
            angle,
            size,
            contain,
            at,
        } => {
            let ComputedAngle::Deg(degrees) = angle else {
                return (start, 0.0);
            };
            let from = (at.as_ref()).map_or(start, |at| px_of(style, at, around.size));
            let degrees = degrees % 360.0;
            let (sin, cos) = degrees.to_radians().sin_cos();
            // (sines of whole quarters are not quite zero)
            let exact = |n: f64| if n.abs() < 1e-12 { 0.0 } else { n };
            let towards = Vec2::new(exact(sin), exact(-cos));
            let length = ray_length(*size, from, towards, around.size);
            let length = match contain {
                true => (length - around.reach).max(0.0),
                false => length,
            };
            let distance = f64::from(groups.offset_distance().resolve(length as f32));
            (from + towards * distance, degrees - 90.0)
        }
        OffsetShapeOf::Url(url) => {
            #[cfg(feature = "svg")]
            let outline = crate::svg::outline_linked(doc, &url.href);
            #[cfg(not(feature = "svg"))]
            let outline = {
                let _ = (doc, url);
                None
            };
            // (without a shape it is `path("m 0 0")`)
            outline.map_or((around.own, 0.0), |outline| along(style, &outline))
        }
        OffsetShapeOf::Basic(shape) => {
            let path = crate::css_paths::basic_shape_from(
                style,
                shape,
                around.size.to_rect(),
                1.0,
                start.to_point(),
            );
            along(style, &path)
        }
    }
}

/// The place on a path that is from the top left of the box itself, if `offset-path` is one
fn on_own_path(style: &ComputedStyle) -> Option<Place> {
    let ClipPathOf::Shape(Some(shape), _) = style.groups.offset_path() else {
        return None;
    };
    let OffsetShapeOf::Basic(ShapeOf::Path(_, commands)) = &**shape else {
        return None;
    };
    let path = crate::css_paths::svg_path(commands).map(|path| path.path);
    Some(along(style, &path.unwrap_or_default()))
}

/// Whether the initial containing block is that of the box `node`, not the root element `root`
fn is_beyond(node: &Node, root: &Node) -> bool {
    let (Some(style), Some(root)) = (node.style(), root.style()) else {
        return false;
    };
    let holds_fixed = root.establishes_fixed_containing_block();
    match style.groups.position() {
        Position::Fixed => !holds_fixed,
        Position::Absolute => {
            let holds = holds_fixed || root.establishes_absolute_containing_block();
            !holds && *root.groups.position() == Position::Static
        }
        _ => false,
    }
}

/// The radii of `border-radius` of `node` in a box of the size `size` of it, from the top left clockwise. A box
/// alone as a path is `inset(0 round …)` with them, so they are not smaller inside the border
pub(crate) fn corner_radii(node: &Node, size: Size) -> [Vec2; 4] {
    let Some(style) = node.style() else {
        return [Vec2::ZERO; 4];
    };
    let (groups, zoom) = (&style.groups, style.effective_zoom());
    [
        groups.border_top_left_radius(),
        groups.border_top_right_radius(),
        groups.border_bottom_right_radius(),
        groups.border_bottom_left_radius(),
    ]
    .map(|radius| {
        let side = |lp: &_, of: f64| f64::from(resolve(lp, of as f32, zoom));
        let (across, down) = (&radius.horizontal, &radius.vertical);
        Vec2::new(side(across, size.width), side(down, size.height))
    })
}

impl Offset {
    fn new(style: &ComputedStyle, (at, degrees): Place, reference: Rect) -> Self {
        let groups = &style.groups;
        let turn = groups.offset_rotate();
        let anchor = match groups.offset_anchor() {
            OffsetPositionOf::Position(anchor) => {
                Some(reference.origin().to_vec2() + px_of(style, anchor, reference.size()))
            }
            _ => None,
        };
        Self {
            at,
            degrees: if turn.auto { degrees } else { 0.0 } + f64::from(turn.angle.unwrap_or(0.0)),
            anchor,
        }
    }

    /// What `style` alone tells of it, for an element in an `<svg>`; `reference` is its reference box
    #[cfg(feature = "svg")]
    pub(crate) fn of_style(style: &ComputedStyle, reference: Rect) -> Option<Self> {
        Some(Self::new(style, on_own_path(style)?, reference))
    }
}

impl BaseDocument {
    /// Where `offset-path` puts the box `node`; `reference` is the box its transforms are of, in layout px
    pub(crate) fn offset_of(&self, node: &Node, reference: Rect) -> Option<Offset> {
        let style = node.style().filter(|style| has_offset(&style.groups))?;
        let zoom = match f64::from(style.effective_zoom()) {
            zoom if zoom > 0.0 => zoom,
            _ => 1.0,
        };
        let place = match style.groups.offset_path() {
            // (a `url()` is a shape here, as it may have a box beside it)
            ClipPathOf::None | ClipPathOf::Url(_) => return None,
            ClipPathOf::Shape(shape, of) => match on_own_path(style) {
                Some(place) => place,
                None => {
                    let around = self.around(node, of.unwrap_or(GeometryBox::BorderBox), zoom);
                    let (at, degrees) = match shape {
                        Some(shape) => on_shape(self, style, shape, &around),
                        None => {
                            let path =
                                crate::css_paths::rounded_rect(around.size.to_rect(), around.radii);
                            along(style, &path)
                        }
                    };
                    (at - around.own, degrees)
                }
            },
        };
        Some(Offset::new(
            style,
            place,
            reference.scale_from_origin(1.0 / zoom),
        ))
    }

    /// The box `of` of the containing block of `node`, in px that are `zoom` of those of the layout
    fn around(&self, node: &Node, of: GeometryBox, zoom: f64) -> Around {
        let layout = node.final_layout();
        let own_size = (layout.size.width.max(layout.size.height)) / 2.0;
        let mut own = Vec2::new(layout.location.x.into(), layout.location.y.into());
        let mut block = node.containing_block().and_then(|id| self.nodes.get(id));
        while let Some(inner) = block.filter(|block| super::is_no_containing_block(block)) {
            let at = inner.final_layout().location;
            own += Vec2::new(at.x.into(), at.y.into());
            block = (inner.containing_block()).and_then(|id| self.nodes.get(id));
        }
        // (its boxes that are in no other are kept with the root element)
        if let Some(root) = block.filter(|block| block.id == self.root_element().id)
            && is_beyond(node, root)
        {
            let at = root.final_layout().location;
            own += Vec2::new(at.x.into(), at.y.into());
            block = None;
        }
        let (area, radii) = match block.filter(|block| block.is_element()) {
            Some(block) => {
                let area = block.clip_frame().rect(of);
                (area, corner_radii(block, area.size()))
            }
            None => {
                let (width, height) = self.page_size();
                let size = Size::new(width.into(), height.into());
                (size.to_rect(), [Vec2::ZERO; 4])
            }
        };
        Around {
            size: area.size() / zoom,
            own: (own - area.origin().to_vec2()) / zoom,
            radii: radii.map(|radius| radius / zoom),
            reach: f64::from(own_size) / zoom,
        }
    }

    /// Remembers where the box `id` is on its path, if it has one
    pub(crate) fn note_offset(&mut self, id: NodeId) {
        let node = &self.nodes[id];
        match node.style().is_some_and(|style| has_offset(&style.groups)) {
            true => {
                let offset = self.offset_of(node, node.transform_reference());
                self.offsets.insert(id, offset);
            }
            false if self.offsets.is_empty() => {}
            false => {
                self.offsets.remove(&id);
            }
        }
    }

    /// Has the boxes placed again whose paths are not where they were: a path is of the containing block, or of
    /// an SVG shape anywhere in the page
    pub(crate) fn follow_offset_paths(&mut self) {
        let mut offsets = std::mem::take(&mut self.offsets);
        offsets
            .retain(|id, _| (self.nodes.get(*id)).is_some_and(|node| node.flags.is_in_document()));
        for (&id, offset) in &offsets {
            let node = &self.nodes[id];
            if self.offset_of(node, node.transform_reference()) == *offset {
                continue;
            }
            let mut next = Some(id);
            while let Some(node) = next.and_then(|id| self.nodes.get_mut(id)) {
                node.insert_damage(RestyleDamage::RECALCULATE_OVERFLOW);
                next = node.containing_block();
            }
        }
        self.offsets = offsets;
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, QualName, ns, test_html};

    fn page(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.query_selector(&format!("#{id}")).unwrap().unwrap()
    }

    /// Where the middle of `#t`, a box of 20 × 10 px at (30, 40) in `#in`, one of 200 × 100 px, is in that, and
    /// how it is turned
    fn at(doc: &BaseDocument) -> [f64; 3] {
        let node = &doc.nodes[by_id(doc, "t")];
        let place = node.final_layout().location;
        let transform = node.transform().as_deref().copied().unwrap_or_default();
        let middle = transform * kurbo::Point::new(10.0, 5.0);
        let [a, b, ..] = transform.as_coeffs();
        [
            f64::from(place.x) + middle.x,
            f64::from(place.y) + middle.y,
            b.atan2(a).to_degrees(),
        ]
        .map(|n| (n * 10.0).round() / 10.0 + 0.0)
    }

    fn boxed(around: &str, css: &str) -> BaseDocument {
        page(&format!(
            "<style>#in {{ position: relative; width: 200px; height: 100px; {around} }}
             #t {{ position: absolute; left: 30px; top: 40px; width: 20px; height: 10px; {css} }}</style>
             <svg width=0 height=0><rect id=r x=5 y=5 width=10 height=10 /></svg>
             <div id=in><div id=t></div></div>"
        ))
    }

    #[test]
    fn a_box_is_where_its_distance_puts_it_on_a_path() {
        for (css, expected) in [
            // from the top left of the box itself
            (
                "offset-path: path('M0 0 H100'); offset-distance: 25%",
                [55.0, 40.0, 0.0],
            ),
            (
                "offset-path: path('M0 0 V100'); offset-distance: 10px",
                [30.0, 50.0, 90.0],
            ),
            (
                "offset-path: path('M0 0 V100'); offset-rotate: 30deg",
                [30.0, 40.0, 30.0],
            ),
            (
                "offset-path: path('M0 0 H50'); offset-distance: 80px",
                [80.0, 40.0, 0.0],
            ),
            (
                "offset-path: url(#r); offset-distance: 15px",
                [15.0, 10.0, 90.0],
            ),
            ("offset-path: url(#none)", [30.0, 40.0, 0.0]),
            // of the containing block
            (
                "offset-path: ray(90deg); offset-distance: 10px",
                [110.0, 50.0, 0.0],
            ),
            ("offset-path: ray(0deg at 10px 20px)", [10.0, 20.0, -90.0]),
            (
                "offset-path: ray(90deg sides); offset-distance: 50%",
                [150.0, 50.0, 0.0],
            ),
            (
                "offset-path: ray(90deg contain); offset-distance: 100%",
                [140.0, 50.0, 0.0],
            ),
            (
                "offset-path: ray(90deg); offset-position: 0 0; offset-distance: 10px",
                [10.0, 0.0, 0.0],
            ),
            (
                "offset-path: ray(90deg); offset-position: auto",
                [30.0, 40.0, 0.0],
            ),
            (
                "offset-path: inset(10px); offset-distance: 20px",
                [30.0, 10.0, 0.0],
            ),
            (
                "offset-path: border-box; offset-distance: 250px",
                [200.0, 50.0, 90.0],
            ),
            (
                "offset-path: circle(20px); offset-rotate: 0deg",
                [120.0, 50.0, 0.0],
            ),
            // the anchor is there, not the middle
            (
                "offset-path: ray(90deg at 0 0); offset-anchor: 0 0; offset-distance: 4px",
                [14.0, 5.0, 0.0],
            ),
        ] {
            assert_eq!(at(&boxed("", css)), expected, "{css}");
        }
        let around = "border: 10px solid; padding: 5px";
        let css = "offset-path: content-box; offset-distance: 0px";
        assert_eq!(at(&boxed(around, css)), [15.0, 15.0, 0.0]);
        let css = "offset-path: padding-box url(#r)";
        assert_eq!(at(&boxed(around, css)), [15.0, 15.0, 0.0]);
        let around = "border: 10px solid; border-radius: 20% / 20px";
        let css = "offset-path: padding-box; offset-distance: 0px";
        assert_eq!(at(&boxed(around, css)), [50.0, 10.0, 0.0]);
        let css = "offset-path: path('M0 0 H50 V50 Z'); offset-distance: 100%";
        assert_eq!(at(&boxed("", css)), [30.0, 40.0, 0.0]);
        let css = "zoom: 2; offset-path: ray(90deg at 10px 10px)";
        // (its middle, at twice what `at` takes of it, is at (20, 20))
        assert_eq!(at(&boxed("", css))[..2], [10.0, 15.0]);
    }

    #[test]
    fn a_path_in_no_box_is_in_the_viewport() {
        let css = "offset-path: ray(90deg); offset-distance: 10px";
        for (root, expected) in [
            // (from the top left of the root element)
            ("", [403.0, 293.0, 0.0]),
            ("position: relative", [60.0, 25.0, 0.0]),
        ] {
            let doc = page(&format!(
                "<style>html {{ margin: 7px; width: 100px; height: 50px; {root} }}
                 #t {{ position: absolute; left: 30px; top: 40px; width: 20px; height: 10px; {css} }}
                 </style><div id=t></div>"
            ));
            assert_eq!(at(&doc), expected, "{root}");
        }
    }

    #[test]
    #[cfg(feature = "svg")]
    fn an_element_of_a_drawing_goes_along_a_path_too() {
        let doc = page(
            "<style>#e { offset-path: path('M10 10 V50'); offset-distance: 20px }</style>
             <svg width=200 height=100><rect id=e x=30 y=20 width=20 height=10 /></svg>",
        );
        let node = by_id(&doc, "e");
        let (_, matrix) = doc.svg_matrix(node, crate::svg::Space::Viewport).unwrap();
        let places = matrix.as_coeffs().map(|n| (n * 10.0).round() / 10.0 + 0.0);
        // (as in Chrome)
        assert_eq!(places, [0.0, 1.0, -1.0, 0.0, 10.0, 30.0]);
    }

    #[test]
    fn a_path_that_changes_takes_the_box_along() {
        let mut doc = boxed("", "offset-path: border-box; offset-distance: 0px");
        assert_eq!(at(&doc), [0.0, 0.0, 0.0]);
        let block = by_id(&doc, "in");
        let set = |doc: &mut BaseDocument, node: NodeId, name: &str, value: &str| {
            let name = QualName::new(None, ns!(), name.into());
            doc.mutate().set_attribute(node, name, value);
            doc.resolve(0.0);
        };
        set(&mut doc, block, "style", "border-radius: 30px");
        assert_eq!(at(&doc), [30.0, 0.0, 0.0]);

        let mut doc = boxed("", "offset-path: url(#r)");
        assert_eq!(at(&doc), [5.0, 5.0, 0.0]);
        let shape = by_id(&doc, "r");
        set(&mut doc, shape, "x", "25");
        assert_eq!(at(&doc), [25.0, 5.0, 0.0]);
    }
}
