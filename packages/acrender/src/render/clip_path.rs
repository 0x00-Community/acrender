use super::ElementCx;
use crate::values;
use acdom::acss::properties::keywords::Position;
use acdom::acss::values::effects::ClipOf;
use acdom::acss::values::shape::{ClipPathOf, GeometryBox};
use kurbo::{BezPath, Rect, Shape};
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

    /// The clip-path (if any) for this element, and the rule for what is inside it.
    /// Returns `None` if clip-path is `none` or unsupported.
    pub(super) fn clip_path_shape(&self) -> Option<(Fill, BezPath)> {
        match self.style.groups.clip_path() {
            ClipPathOf::None => None,
            // URL references (e.g. `clip-path: url(#myClip)`) are not yet supported
            ClipPathOf::Url(_) => None,
            ClipPathOf::Shape(shape, geometry_box) => {
                let reference_box =
                    self.resolve_geometry_box(geometry_box.unwrap_or(GeometryBox::BorderBox));
                Some(match shape {
                    Some(shape) => (
                        acdom::css_paths::fill_rule(shape),
                        acdom::css_paths::basic_shape(
                            &self.style,
                            shape,
                            reference_box,
                            f64::from(self.style.effective_zoom()),
                        ),
                    ),
                    None => (Fill::NonZero, reference_box.into_path(0.1)),
                })
            }
        }
    }

    /// Resolve a geometry box to a concrete rectangle (x, y, width, height) in CSS px (zoomed)
    ///
    /// For SVG elements without associated CSS layout box, the used value for content-box and padding-box is fill-box and for border-box and margin-box is stroke-box.
    /// For elements with associated CSS layout box, the used value for fill-box is content-box and for stroke-box and view-box is border-box.
    fn resolve_geometry_box(&self, geometry_box: GeometryBox) -> Rect {
        let border_box = Rect::from_origin_size(
            (0.0, 0.0),
            (
                self.frame.border_box.width() / self.scale,
                self.frame.border_box.height() / self.scale,
            ),
        );
        match geometry_box {
            GeometryBox::BorderBox | GeometryBox::StrokeBox | GeometryBox::ViewBox => border_box,
            // acss parses `half-border-box` (not valid for clip-path); the border box
            GeometryBox::HalfBorderBox => border_box,
            GeometryBox::PaddingBox => Rect::from_origin_size(
                (
                    self.frame.border_width.x0 / self.scale,
                    self.frame.border_width.y0 / self.scale,
                ),
                (
                    self.frame.padding_box.width() / self.scale,
                    self.frame.padding_box.height() / self.scale,
                ),
            ),
            GeometryBox::FillBox | GeometryBox::ContentBox => Rect::from_origin_size(
                (
                    (self.frame.border_width.x0 + self.frame.padding_width.x0) / self.scale,
                    (self.frame.border_width.y0 + self.frame.padding_width.y0) / self.scale,
                ),
                (
                    self.frame.content_box.width() / self.scale,
                    self.frame.content_box.height() / self.scale,
                ),
            ),
            // Margin box is not tracked in CssBox, fall back to border box
            GeometryBox::MarginBox => border_box,
        }
    }
}
