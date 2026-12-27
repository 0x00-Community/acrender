use super::{ElementCx, create_css_box};
use crate::values;
use acdom::acss::properties::keywords::Position;
use acdom::acss::values::effects::ClipOf;
use acdom::acss::values::shape::{ClipPathOf, GeometryBox};
use acdom::node::ClipFrame;
use kurbo::{Affine, BezPath, Insets, Rect};
use peniko::Fill;

impl ElementCx<'_, '_> {
    /// Compute the rectangle (in scaled pixels, relative to the border box origin) described by
    /// the CSS 2 `clip` property, if it applies. `clip` only applies to absolutely positioned
    /// elements; `auto` components resolve to the corresponding border box edge.
    pub(super) fn css_clip_rect(&self) -> Option<Rect> {
        let style = &*self.style;
        if !matches!(style.position(), Position::Absolute | Position::Fixed) {
            return None;
        }
        let ClipOf::Rect([top, right, bottom, left]) = style.groups.clip() else {
            return None;
        };

        let border_box = self.frame.border_box;
        // acss: `clip`'s lengths are unzoomed px
        let resolve = |component: &Option<f32>, auto: f64| match component {
            None => auto,
            Some(px) => values::zoomed(style, *px) as f64 * self.scale,
        };
        let x0 = resolve(left, 0.0);
        let y0 = resolve(top, 0.0);
        let x1 = resolve(right, border_box.width());
        let y1 = resolve(bottom, border_box.height());

        Some(Rect::new(x0, y0, x1.max(x0), y1.max(y0)))
    }

    /// The clip-path (if any) for this element, and the rule for what is inside it, in device px from
    /// the origin of [`Node::clip_frame`]. Returns `None` if clip-path is `none` or a `<clipPath>`,
    /// which `svg_effects` has.
    pub(super) fn clip_path_shape(&self) -> Option<(Fill, BezPath)> {
        let ClipPathOf::Shape(shape, geometry_box) = self.style.groups.clip_path() else {
            return None;
        };
        let frame = self.node.clip_frame();
        let of = geometry_box.unwrap_or(GeometryBox::BorderBox);
        let Some(shape) = shape else {
            // acrender: the box alone has the corners of the element's (CSS Shapes 1 §4)
            return Some((Fill::NonZero, self.reference_box_path(&frame, of)));
        };
        let zoom = f64::from(self.style.effective_zoom());
        let mut path = acdom::css_paths::basic_shape(&self.style, shape, frame.rect(of), zoom);
        path.apply_affine(Affine::scale(self.scale));
        Some((acdom::css_paths::fill_rule(shape), path))
    }

    /// acrender: the reference box `of` with its rounded corners, in device px
    fn reference_box_path(&self, frame: &ClipFrame, of: GeometryBox) -> BezPath {
        let sides = |of: Insets| taffy::Rect {
            left: of.x0 as f32,
            top: of.y0 as f32,
            right: of.x1 as f32,
            bottom: of.y1 as f32,
        };
        let (border, padding) = (sides(frame.border), sides(frame.padding));
        let whole = create_css_box(&self.style, frame.border_box, border, padding, self.scale);
        match of {
            GeometryBox::PaddingBox => whole.padding_box_path(),
            GeometryBox::FillBox | GeometryBox::ContentBox => whole.content_box_path(),
            GeometryBox::MarginBox => whole.grown_path(frame.margin * self.scale),
            GeometryBox::BorderBox
            | GeometryBox::StrokeBox
            | GeometryBox::ViewBox
            | GeometryBox::HalfBorderBox => whole.border_box_path(),
        }
    }
}
