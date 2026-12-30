//! acrender: how large replaced content is in its box (css-images-3 `object-fit`), and where the
//! document that an `<object>` or an `<embed>` shows is in it

use acss::ComputedStyle;
use acss::values::transform::ComputedPositionPair;
use acss::values::ui::ObjectFit;
use taffy::Size;

use crate::css_values::resolve_position;
use crate::layout::replaced::{IntrinsicSizes, is_replaced_element};
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node, local_name};

/// The size of an `object` of that size in a content box of `container`
pub fn compute_object_fit(container: Size<f32>, object: Size<f32>, fit: ObjectFit) -> Size<f32> {
    let scales = Size {
        width: container.width / object.width,
        height: container.height / object.height,
    };
    let contained = object.map(|side| side * scales.width.min(scales.height));
    let covering = object.map(|side| side * scales.width.max(scales.height));
    match fit {
        ObjectFit::None => object,
        ObjectFit::Fill => container,
        ObjectFit::Cover => covering,
        ObjectFit::Contain => contained,
        // `scale-down` (with `cover`: css-images-4's `cover scale-down`): as `contain` (or `cover`),
        // but never larger than the object
        ObjectFit::ScaleDown { cover } => {
            let fitted = if cover { covering } else { contained };
            match object.width < fitted.width {
                true => object,
                false => fitted,
            }
        }
    }
}

impl IntrinsicSizes {
    /// In a box with that `zoom`
    pub fn zoomed(self, zoom: f32) -> Self {
        Self {
            width: self.width.map(|width| width * zoom),
            height: self.height.map(|height| height * zoom),
            ratio: self.ratio,
        }
    }

    /// The CSS default sizing algorithm without a specified size (css-images-3 §4.3), with
    /// `container` for the default object size
    pub fn default_size(self, container: Size<f32>) -> Size<f32> {
        let (width, height) = match (self.width, self.height, self.ratio) {
            (Some(width), Some(height), _) => (width, height),
            (Some(width), None, ratio) => (width, ratio.map_or(container.height, |r| width / r)),
            (None, Some(height), ratio) => (ratio.map_or(container.width, |r| height * r), height),
            (None, None, Some(ratio)) => {
                let height = (container.width / ratio).min(container.height);
                (height * ratio, height)
            }
            (None, None, None) => (container.width, container.height),
        };
        Size { width, height }
    }
}

impl BaseDocument {
    /// Where the document that the frame `node_id` shows is, in CSS pixels from its content box, when it
    /// is not all over that: one with natural sizes, an SVG in an `<object>` or an `<embed>`, is where
    /// `object-fit` and `object-position` have it (an `<iframe>` has none, as in Chrome)
    pub fn place_of_frame(&self, node_id: NodeId) -> Option<kurbo::Rect> {
        let node = self.get_node(node_id)?;
        let container = node.final_layout().content_box_size();
        let is_plugin = node.data.is_element_with_tag_name(&local_name!("object"))
            || node.data.is_element_with_tag_name(&local_name!("embed"));
        let sizes = (self.content_sizes.get(&node_id)).filter(|_| is_plugin)?;
        let style = node.style()?;
        let fit = *style.groups.object_fit();
        let natural = sizes.zoomed(style.effective_zoom());
        let object = natural.default_size(container);
        let has_area = |size: Size<f32>| size.width > 0.0 && size.height > 0.0;
        if !has_area(container) || fit != ObjectFit::Fill && !has_area(object) {
            return None;
        }
        // (what has no ratio is as large as the box to fill it or to be in it)
        if matches!(fit, ObjectFit::Contain | ObjectFit::Cover) && natural.ratio.is_none() {
            return None;
        }
        let place = place_of_object(style, container, object);
        let whole = kurbo::Size::new(container.width.into(), container.height.into());
        (place != whole.to_rect()).then_some(place)
    }

    /// Where the picture of the replaced element `node` is that its `overflow` does not cut in both
    /// axes, as [`place_of_picture`](Self::place_of_picture) says
    pub(crate) fn ink_of_picture(&self, node: &Node) -> Option<kurbo::Rect> {
        node.element_data().filter(|e| is_replaced_element(e))?;
        match node.overflow_clip().is_some_and(|clip| clip.is_whole()) {
            true => None,
            false => self.place_of_picture(node),
        }
    }

    /// Where the picture of the replaced element `node` is, in CSS pixels from its border box.
    /// `None` for an `<svg>`, which is not one picture, and where `object-view-box` shows a part of
    /// it
    pub fn place_of_picture(&self, node: &Node) -> Option<kurbo::Rect> {
        let element = node.element_data().filter(|e| is_replaced_element(e))?;
        if element.name.local == local_name!("svg") {
            return None;
        }
        let style = node.style()?;
        if style.groups.object_view_box().0.is_some() {
            return None;
        }
        let layout = node.final_layout();
        let container = layout.content_box_size();
        let object = self.natural_sizes_of(node).0.default_size(container);
        let has_area = |size: Size<f32>| size.width > 0.0 && size.height > 0.0;
        let corner = kurbo::Vec2::new(
            (layout.border.left + layout.padding.left).into(),
            (layout.border.top + layout.padding.top).into(),
        );
        (has_area(object) && has_area(container))
            .then(|| place_of_object(style, container, object) + corner)
    }
}

/// Where `object-fit` and `object-position` have an `object` of that size in a content box of
/// `container`
fn place_of_object(style: &ComputedStyle, container: Size<f32>, object: Size<f32>) -> kurbo::Rect {
    let size = compute_object_fit(container, object, *style.groups.object_fit());
    let ComputedPositionPair { x, y } = style.groups.object_position();
    let at = (
        resolve_position(style, x, container.width - size.width),
        resolve_position(style, y, container.height - size.height),
    );
    kurbo::Rect::from_origin_size(
        (f64::from(at.0), f64::from(at.1)),
        (f64::from(size.width), f64::from(size.height)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_is_placed_as_an_image_of_its_size() {
        let place = |css: &str, sizes: [Option<f32>; 3]| {
            let html = format!(
                "<!doctype html><embed style='width: 96px; height: 64px; padding: 1px; {css}'>"
            );
            let mut doc = crate::test_html::load(&html, Default::default());
            let node = doc.query_selector_all("embed").unwrap()[0];
            let [width, height, ratio] = sizes;
            doc.set_content_sizes(
                node,
                Some(IntrinsicSizes {
                    width,
                    height,
                    ratio,
                }),
            );
            doc.resolve(0.0);
            let place = doc.place_of_frame(node)?;
            Some([place.x0, place.y0, place.width(), place.height()])
        };
        let sized = [Some(16.0), Some(8.0), Some(2.0)];
        let shaped = [None, None, Some(2.0)];
        assert_eq!(place("", sized), None);
        assert_eq!(
            place("object-position: top 3px right 2px", sized),
            Some([-2.0, 3.0, 96.0, 64.0])
        );
        assert_eq!(
            place("object-fit: contain", sized),
            Some([0.0, 8.0, 96.0, 48.0])
        );
        assert_eq!(
            place("object-fit: cover", sized),
            Some([-16.0, 0.0, 128.0, 64.0])
        );
        assert_eq!(
            place("object-fit: none", sized),
            Some([40.0, 28.0, 16.0, 8.0])
        );
        let corner = "object-fit: scale-down; object-position: right 2px bottom 3px";
        assert_eq!(place(corner, sized), Some([78.0, 53.0, 16.0, 8.0]));
        assert_eq!(
            place("object-fit: none", shaped),
            Some([0.0, 8.0, 96.0, 48.0])
        );
        assert_eq!(place("object-fit: contain", [None; 3]), None);
        assert_eq!(
            place("object-fit: none", [Some(16.0), None, None]),
            Some([40.0, 0.0, 16.0, 64.0])
        );
    }
}
