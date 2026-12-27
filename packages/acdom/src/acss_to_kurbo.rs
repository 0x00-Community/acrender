//! acrender: an element's 2D transform from acss's computed values, as a kurbo [`Affine`].
//!
//! css-transforms-2's individual `translate`, `rotate` and `scale`, then the place on the
//! `offset-path` (see `layout::offset`), then the `transform` list, all about `transform-origin`; a box turned out of the screen's plane is as it looks from the front
//! (one seen in perspective has a `layout::space::Space` instead). acss's lengths are
//! unzoomed, the box is laid out zoomed: everything is resolved against the unzoomed box and the
//! translations scaled by the effective zoom.

use acss::ComputedStyle;
use kurbo::{Affine, Rect};

use crate::layout::offset::Offset;
use crate::layout::space::Matrix4;

/// The transform of a box styled `style` whose reference box is `reference` (layout px, zoomed), in
/// CSS px about the box's border-box origin, when `offset` is where it is on its `offset-path`;
/// `None` when it is the identity
pub(crate) fn resolve_2d_transform(
    style: &ComputedStyle,
    reference: Rect,
    offset: Option<Offset>,
) -> Option<Affine> {
    let zoom = match f64::from(style.effective_zoom()) {
        zoom if zoom > 0.0 => zoom,
        _ => 1.0,
    };
    let reference = reference.scale_from_origin(1.0 / zoom);
    let resolved = seen(Matrix4::of_reference(style, reference, offset)?);
    let [a, b, c, d, e, f] = resolved.as_coeffs();
    let resolved = Affine::new([a, b, c, d, e * zoom, f * zoom]);
    (resolved != Affine::IDENTITY).then_some(resolved)
}

/// The transform `style` gives an element of an `<svg>` in the reference box `reference`, all in
/// unzoomed px, as it looks on the screen without perspective; `None` when it has none
#[cfg(feature = "svg")]
pub(crate) fn transform_about(style: &ComputedStyle, reference: Rect) -> Option<Affine> {
    let offset = Offset::of_style(style, reference);
    Matrix4::of_reference(style, reference, offset).map(seen)
}

/// `matrix` as it looks on the screen without perspective
fn seen(matrix: Matrix4) -> Affine {
    let seen = matrix.flattened();
    (seen.as_affine()).unwrap_or_else(|| seen.without_perspective())
}

#[cfg(test)]
mod tests {
    use crate::test_html;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, NodeId};

    fn transform_of(css: &str) -> Option<kurbo::Affine> {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(
            &format!("<style>#t {{ width: 100px; height: 50px; {css} }}</style><div id=t></div>"),
            config,
        );
        doc.resolve(0.0);
        let id: NodeId = doc
            .nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|e| e.attr(markup5ever::local_name!("id")) == Some("t"))
            })
            .map(|(k, _)| k)
            .unwrap();
        let node = &doc.nodes[id];
        super::resolve_2d_transform(node.style()?, node.transform_reference(), None)
    }

    fn close(a: kurbo::Affine, b: [f64; 6]) -> bool {
        a.as_coeffs()
            .iter()
            .zip(b)
            .all(|(x, y)| (x - y).abs() < 1e-4)
    }

    #[test]
    fn transforms_resolve_about_the_origin() {
        assert_eq!(transform_of(""), None);
        assert!(close(
            transform_of("transform: translate(10px, 50%)").unwrap(),
            [1.0, 0.0, 0.0, 1.0, 10.0, 25.0]
        ));
        // rotate(90deg) about the centre (50px, 25px)
        assert!(close(
            transform_of("transform: rotate(90deg)").unwrap(),
            [0.0, 1.0, -1.0, 0.0, 75.0, -25.0]
        ));
        assert!(close(
            transform_of("scale: 2; transform-origin: 0 0").unwrap(),
            [2.0, 0.0, 0.0, 2.0, 0.0, 0.0]
        ));
        assert!(close(
            transform_of("transform: translate3d(10px, 50%, 7px) scale3d(1, 1, 3)").unwrap(),
            [1.0, 0.0, 0.0, 1.0, 10.0, 25.0]
        ));
        assert!(close(
            transform_of("translate: 5px 6px").unwrap(),
            [1.0, 0.0, 0.0, 1.0, 5.0, 6.0]
        ));
        // turned about its middle, it looks lower
        assert!(close(
            transform_of("transform: rotateX(60deg)").unwrap(),
            [1.0, 0.0, 0.0, 0.5, 0.0, 12.5]
        ));
        assert!(close(
            transform_of("rotate: y 60deg; transform-origin: 0 0 20px").unwrap(),
            [0.5, 0.0, 0.0, 1.0, -17.320508, 0.0]
        ));
        // zoom 2: the box is 200x100 laid out, translations double
        assert!(close(
            transform_of("zoom: 2; transform: translate(10px, 50%)").unwrap(),
            [1.0, 0.0, 0.0, 1.0, 20.0, 50.0]
        ));
    }

    /// A transform changed by a class (acss counts it as a stacking change) moves the box
    #[test]
    fn a_changed_transform_is_resolved_again() {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(
            "<style>#t { width: 10px; height: 10px } #t.on { transform: translateX(30px) } #t.r { rotate: 90deg }</style><div id=t></div>",
            config,
        );
        doc.resolve(0.0);
        let id = doc.get_element_by_id("t").unwrap();
        assert_eq!(doc.nodes[id].transform().as_deref().copied(), None);
        let class =
            markup5ever::QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("class"));
        doc.mutate().set_attribute(id, class.clone(), "on");
        doc.resolve(0.0);
        let moved = doc.nodes[id]
            .transform()
            .as_deref()
            .copied()
            .expect("a transform");
        assert!(close(moved, [1.0, 0.0, 0.0, 1.0, 30.0, 0.0]), "{moved:?}");
        doc.mutate().set_attribute(id, class, "r");
        doc.resolve(0.0);
        let turned = doc.nodes[id]
            .transform()
            .as_deref()
            .copied()
            .expect("a transform");
        assert!(
            close(turned, [0.0, 1.0, -1.0, 0.0, 10.0, 0.0]),
            "{turned:?}"
        );
    }
}
