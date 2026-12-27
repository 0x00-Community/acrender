//! acrender: what of a box takes hits: its border box with rounded corners, less what its
//! `clip-path` or `clip` cuts off.

use acss::properties::keywords::Position;
use acss::values::effects::ClipOf;
use acss::values::image::ImageOf;
use acss::values::shape::{ClipPathOf, GeometryBox};
use kurbo::{Point, Rect, Shape, Vec2};

use super::Node;
use crate::css_values::resolve;

/// How a corner is cut: its radii and the exponent of its curve (2 for an ellipse)
#[derive(Clone, Copy)]
struct Corner {
    radius: Vec2,
    exponent: f64,
}

impl Corner {
    /// Whether what is `in_x` and `in_y` from the two sides that meet here is inside
    fn holds(self, in_x: f64, in_y: f64) -> bool {
        let Vec2 { x, y } = self.radius;
        if in_x >= x || in_y >= y {
            return true;
        }
        let part = |inside: f64, radius: f64| ((radius - inside) / radius).powf(self.exponent);
        part(in_x, x) + part(in_y, y) <= 1.0
    }
}

impl Node {
    /// The corners of the border box, from the top left clockwise; none when none is cut
    fn corners(&self) -> Option<[Corner; 4]> {
        let style = self.style()?;
        let groups = &style.groups;
        let size = self.final_layout().size;
        let zoom = style.effective_zoom();
        let radii = [
            groups.border_top_left_radius(),
            groups.border_top_right_radius(),
            groups.border_bottom_right_radius(),
            groups.border_bottom_left_radius(),
        ]
        .map(|radius| {
            let x = f64::from(resolve(&radius.horizontal, size.width, zoom)).max(0.0);
            let y = f64::from(resolve(&radius.vertical, size.height, zoom)).max(0.0);
            Vec2::new(x, y)
        });
        if radii.iter().all(|r| r.x == 0.0 || r.y == 0.0) {
            return None;
        }
        // corners that would overlap are all made smaller alike
        let [top_left, top_right, bottom_right, bottom_left] = radii;
        let (width, height) = (f64::from(size.width), f64::from(size.height));
        let fit = [
            width / (top_left.x + top_right.x),
            width / (bottom_left.x + bottom_right.x),
            height / (top_left.y + bottom_left.y),
            height / (top_right.y + bottom_right.y),
        ]
        .into_iter()
        .fold(1.0, f64::min);
        let shapes = [
            groups.corner_top_left_shape().0,
            groups.corner_top_right_shape().0,
            groups.corner_bottom_right_shape().0,
            groups.corner_bottom_left_shape().0,
        ];
        let corner = |i: usize| Corner {
            radius: radii[i] * fit,
            exponent: f64::from(shapes[i]).exp2(),
        };
        Some([corner(0), corner(1), corner(2), corner(3)])
    }

    /// Whether `(x, y)` in this box's border-box space, inside `rect` there, is so inside its corners
    /// too; `inset`: how far the sides of `rect` are inside the border box
    fn is_inside_corners(&self, x: f32, y: f32, rect: taffy::Rect<f32>) -> bool {
        let Some(corners) = self.corners() else {
            return true;
        };
        let size = self.final_layout().size;
        let inset = rect.map(f64::from);
        let from_left = f64::from(x) - inset.left;
        let from_right = f64::from(size.width - x) - inset.right;
        let from_top = f64::from(y) - inset.top;
        let from_bottom = f64::from(size.height - y) - inset.bottom;
        let holds = |i: usize, in_x: f64, side_x: f64, in_y: f64, side_y: f64| {
            let radius = corners[i].radius - Vec2::new(side_x, side_y);
            let corner = Corner {
                radius: Vec2::new(radius.x.max(0.0), radius.y.max(0.0)),
                ..corners[i]
            };
            corner.holds(in_x, in_y)
        };
        holds(0, from_left, inset.left, from_top, inset.top)
            && holds(1, from_right, inset.right, from_top, inset.top)
            && holds(2, from_right, inset.right, from_bottom, inset.bottom)
            && holds(3, from_left, inset.left, from_bottom, inset.bottom)
    }

    /// Whether `(x, y)`, in this box's border-box space, is in its border box: its top and left
    /// edges are, its bottom and right ones are not, as in Chrome
    pub(super) fn border_box_contains(&self, x: f32, y: f32) -> bool {
        // acrender: a box in more than one column is where its parts are
        if let Some(parts) = &self.layout_data().parts {
            let mut seen = parts.iter().filter_map(|part| part.seen_at(x, y));
            return seen.any(|(x, y)| self.is_inside_corners(x, y, taffy::Rect::zero()));
        }
        let size = self.final_layout().size;
        (0.0..size.width).contains(&x)
            && (0.0..size.height).contains(&y)
            && self.is_inside_corners(x, y, taffy::Rect::zero())
    }

    /// Whether `(x, y)`, in this box's border-box space, is inside its overflow clip: its padding
    /// box, where what it clips is painted, with the same edges as
    /// [`border_box_contains`](Self::border_box_contains) (Chrome 159: a 100px scroller's content
    /// is hit at 109.6px from its top when its top is at 10px, the box under it at 110px)
    pub(crate) fn overflow_clip_contains(&self, x: f32, y: f32) -> bool {
        let layout = self.final_layout();
        let (size, border) = (layout.size, layout.border);
        (border.left..size.width - border.right).contains(&x)
            && (border.top..size.height - border.bottom).contains(&y)
            && self.is_inside_corners(x, y, border)
    }

    /// Whether its `clip-path` (a shape), its mask or its `clip` cuts `(x, y)`, in this box's border-box space,
    /// off it and all it holds
    pub(super) fn cuts_off(&self, x: f32, y: f32) -> bool {
        // (what cuts a box in an `<svg>` is in its tree)
        let Some(style) = self.style().filter(|_| !self.is_svg_foreign_object()) else {
            return false;
        };
        let groups = &style.groups;
        let zoom = f64::from(style.effective_zoom());
        let size = self.final_layout().size;
        let at = Point::new(f64::from(x), f64::from(y));
        if let ClipOf::Rect([top, right, bottom, left]) = groups.clip()
            && matches!(style.position(), Position::Absolute | Position::Fixed)
        {
            let px = |side: &Option<f32>, auto: f32| {
                side.map_or(f64::from(auto), |px| f64::from(px) * zoom)
            };
            let across = px(left, 0.0)..px(right, size.width);
            let down = px(top, 0.0)..px(bottom, size.height);
            if !across.contains(&at.x) || !down.contains(&at.y) {
                return true;
            }
        }
        // (a mask shows nothing outside the border box, wherever it paints, as in Chrome)
        let is_masked = (groups.mask_image().0.iter()).any(|image| !matches!(image, ImageOf::None));
        if is_masked && !Rect::new(0.0, 0.0, size.width.into(), size.height.into()).contains(at) {
            return true;
        }
        let ClipPathOf::Shape(shape, area) = groups.clip_path() else {
            return false;
        };
        let area = self.geometry_box(area.unwrap_or(GeometryBox::BorderBox));
        let Some(shape) = shape else {
            return !area.contains(at);
        };
        let path = crate::css_paths::basic_shape(style, shape, area, zoom);
        let around = path.winding(at);
        match crate::css_paths::fill_rule(shape) {
            acde_scene::peniko::Fill::NonZero => around == 0,
            acde_scene::peniko::Fill::EvenOdd => around % 2 == 0,
        }
    }

    fn geometry_box(&self, of: GeometryBox) -> Rect {
        let layout = self.final_layout();
        let inset = match of {
            GeometryBox::PaddingBox => layout.border,
            GeometryBox::FillBox | GeometryBox::ContentBox => layout.border + layout.padding,
            _ => taffy::Rect::zero(),
        };
        Rect::new(
            f64::from(inset.left),
            f64::from(inset.top),
            f64::from(layout.size.width - inset.right),
            f64::from(layout.size.height - inset.bottom),
        )
    }
}
