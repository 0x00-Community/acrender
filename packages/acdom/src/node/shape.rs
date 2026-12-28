//! acrender: what of a box takes hits: its border box with rounded corners, less what its
//! `clip-path` or `clip` cuts off; and what a `clip-path` is measured by.

use acss::properties::keywords::{Direction, Position};
use acss::values::effects::ClipOf;
use acss::values::shape::{ClipPathOf, GeometryBox};
use kurbo::{Insets, Point, Rect, Shape, Vec2};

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

/// The boxes that a `clip-path` may be measured by, in zoomed CSS px from where [`Node::clip_frame`]
/// says
#[derive(Debug, Clone, Copy)]
pub struct ClipFrame {
    pub border_box: Rect,
    pub margin: Insets,
    pub border: Insets,
    pub padding: Insets,
}

impl ClipFrame {
    /// The reference box `of`. A box of CSS has no geometry of SVG: `fill-box` is its content box,
    /// `stroke-box` and `view-box` its border box (CSS Masking 1)
    pub fn rect(&self, of: GeometryBox) -> Rect {
        let rect = self.border_box - self.inset(of);
        // (a box may be all border)
        Rect::new(rect.x0, rect.y0, rect.x1.max(rect.x0), rect.y1.max(rect.y0))
    }

    /// How far the sides of the reference box `of` are inside the border box
    pub fn inset(&self, of: GeometryBox) -> Insets {
        let (border, padding, margin) = (self.border, self.padding, self.margin);
        match of {
            GeometryBox::PaddingBox => border,
            GeometryBox::FillBox | GeometryBox::ContentBox => Insets::new(
                border.x0 + padding.x0,
                border.y0 + padding.y0,
                border.x1 + padding.x1,
                border.y1 + padding.y1,
            ),
            GeometryBox::MarginBox => Insets::new(-margin.x0, -margin.y0, -margin.x1, -margin.y1),
            // acss parses `half-border-box`, which is not one of `clip-path`'s
            GeometryBox::BorderBox
            | GeometryBox::StrokeBox
            | GeometryBox::ViewBox
            | GeometryBox::HalfBorderBox => Insets::ZERO,
        }
    }
}

fn insets(of: taffy::Rect<f32>) -> Insets {
    Insets::new(
        of.left.into(),
        of.top.into(),
        of.right.into(),
        of.bottom.into(),
    )
}

impl Node {
    /// What its `clip-path` is measured by, from the corner of its border box; for an inline element
    /// from the corner of what holds all of its pieces ([`inline_bounds`](Self::inline_bounds)), and
    /// its first piece (as in Chrome and Firefox; the specification does not say)
    pub fn clip_frame(&self) -> ClipFrame {
        let layout = self.final_layout();
        let Some((bounds, mut pieces)) = self.inline_bounds().zip(self.inline_fragment_boxes())
        else {
            return ClipFrame {
                border_box: Rect::new(
                    0.0,
                    0.0,
                    layout.size.width.into(),
                    layout.size.height.into(),
                ),
                margin: insets(layout.margin),
                border: insets(layout.border),
                padding: insets(layout.padding),
            };
        };
        let first = pieces.next().unwrap_or(taffy::Rect::zero());
        let goes_on = pieces.next().is_some();
        let first = Rect::new(
            first.left.into(),
            first.top.into(),
            first.right.into(),
            first.bottom.into(),
        );
        let basis = self.inline_root_ancestor().map_or(0.0, |root| {
            let layout = root.unrounded_layout();
            let edges = layout.padding + layout.border;
            layout.size.width - edges.left - edges.right
        });
        let [mut margin, mut border, mut padding] = self.inline_edges(basis).map(insets);
        if goes_on {
            let is_rtl = (self.style()).is_some_and(|s| *s.groups.direction() == Direction::Rtl);
            for edges in [&mut margin, &mut border, &mut padding] {
                match is_rtl {
                    true => edges.x0 = 0.0,
                    false => edges.x1 = 0.0,
                }
            }
        }
        ClipFrame {
            border_box: first - bounds.origin().to_vec2(),
            margin,
            border,
            padding,
        }
    }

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
            let radius = corners[i].radius;
            if radius.x == 0.0 || radius.y == 0.0 {
                return true;
            }
            let radius = radius - Vec2::new(side_x, side_y);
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
        let bars = self.scrollbar_insets();
        (border.left + bars.left..size.width - border.right - bars.right).contains(&x)
            && (border.top..size.height - border.bottom - bars.bottom).contains(&y)
            && self.is_inside_corners(x, y, border)
    }

    /// Whether its `clip-path` (a shape), its mask or its `clip` cuts `(x, y)`, in this box's border-box space,
    /// off it and all it holds. An inline element's space is that of [`clip_frame`](Self::clip_frame)
    pub(super) fn cuts_off(&self, x: f32, y: f32, walk: &super::HitWalk<'_>) -> bool {
        // (what cuts a box in an `<svg>` is in its tree)
        let Some(style) = self.style().filter(|_| !self.is_svg_foreign_object()) else {
            return false;
        };
        let groups = &style.groups;
        let zoom = f64::from(style.effective_zoom());
        let size = match self.inline_bounds() {
            Some(bounds) => taffy::Size {
                width: bounds.width() as f32,
                height: bounds.height() as f32,
            },
            None => self.final_layout().size,
        };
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
        let is_masked = crate::node::has_mask_image(groups);
        if is_masked && !Rect::new(0.0, 0.0, size.width.into(), size.height.into()).contains(at) {
            return true;
        }
        let (shape, area) = match groups.clip_path() {
            ClipPathOf::None => return false,
            ClipPathOf::Shape(shape, area) => (shape, area),
            #[cfg(feature = "svg")]
            ClipPathOf::Url(_) => {
                let effects = walk.doc.and_then(|doc| doc.svg_effects(self.id));
                let at = (at.to_vec2() / zoom).to_point();
                return effects.is_some_and(|effects| !effects.clips_show(at));
            }
            #[cfg(not(feature = "svg"))]
            ClipPathOf::Url(_) => return false,
        };
        let frame = self.clip_frame();
        let of = area.unwrap_or(GeometryBox::BorderBox);
        let area = frame.rect(of);
        let Some(shape) = shape else {
            let inset = frame.inset(of);
            let inset = taffy::Rect {
                left: inset.x0,
                top: inset.y0,
                right: inset.x1,
                bottom: inset.y1,
            };
            return !area.contains(at) || !self.is_inside_corners(x, y, inset.map(|v| v as f32));
        };
        let path = crate::css_paths::basic_shape(style, shape, area, zoom);
        let around = path.winding(at);
        match crate::css_paths::fill_rule(shape) {
            acde_scene::peniko::Fill::NonZero => around == 0,
            acde_scene::peniko::Fill::EvenOdd => around % 2 == 0,
        }
    }
}
