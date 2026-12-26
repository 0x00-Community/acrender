//! acrender: an element's 2D transform from acss's computed values, as a kurbo [`Affine`].
//!
//! css-transforms-2's individual `translate`, `rotate` and `scale`, then the `transform` list, all
//! about `transform-origin`; transforms that turn a box out of the screen's plane are not applied
//! (`None` from the list). acss's lengths are
//! unzoomed, the box is laid out zoomed: everything is resolved against the unzoomed box and the
//! translations scaled by the effective zoom.

use acss::ComputedStyle;
use acss::values::angle::ComputedAngle;
use acss::values::transform::{
    ComputedRotate, ComputedRotateAxis, ComputedScale, ComputedTranslate,
};
use kurbo::{Affine, Rect, Vec2};

fn radians(angle: &ComputedAngle) -> Option<f64> {
    match angle {
        ComputedAngle::Deg(degrees) => Some(degrees.to_radians()),
        ComputedAngle::Percent(_) | ComputedAngle::Tree(_) => None,
    }
}

/// The transform of a box `width` × `height` (layout px, zoomed) styled `style`, in CSS px about
/// the box's border-box origin; `None` when it is the identity or not 2D
pub fn resolve_2d_transform(style: &ComputedStyle, width: f32, height: f32) -> Option<Affine> {
    let zoom = style.effective_zoom();
    let (w, h) = if zoom > 0.0 {
        (width / zoom, height / zoom)
    } else {
        (width, height)
    };
    let resolved = transform_about(style, Rect::new(0.0, 0.0, w.into(), h.into()))?;
    let [a, b, c, d, e, f] = resolved.as_coeffs();
    let z = zoom as f64;
    let resolved = Affine::new([a, b, c, d, e * z, f * z]);
    (resolved != Affine::IDENTITY).then_some(resolved)
}

/// The transform `style` gives in the reference box `reference`, all in unzoomed px; `None` when it
/// has none or it is not 2D
pub(crate) fn transform_about(style: &ComputedStyle, reference: Rect) -> Option<Affine> {
    let groups = &style.groups;
    let (w, h) = (reference.width() as f32, reference.height() as f32);
    let translate = match groups.translate() {
        ComputedTranslate::None => None,
        ComputedTranslate::Offsets(x, y, _z) => {
            Some(Vec2::new(x.resolve(w) as f64, y.resolve(h) as f64))
        }
    };
    let rotate = match groups.rotate() {
        ComputedRotate::None => None,
        ComputedRotate::Around(ComputedRotateAxis::Z, angle) => radians(angle),
        ComputedRotate::Around(ComputedRotateAxis::Vector(x, y, z), angle)
            if *x == 0.0 && *y == 0.0 && *z != 0.0 =>
        {
            radians(angle).map(|r| r * z.signum() as f64)
        }
        ComputedRotate::Around(_, _) => None,
    };
    let scale = match *groups.scale() {
        ComputedScale::None => None,
        ComputedScale::Factors(x, y, _z) => Some(Vec2::new(x as f64, y as f64)),
    };
    let list = groups.transform();
    let transform = if list.0.is_empty() {
        None
    } else {
        list.to_matrix(w, h)
            .filter(is_2d_flattened)
            .map(|m| Affine::new([m[0], m[1], m[4], m[5], m[12], m[13]].map(f64::from)))
    };
    if translate.is_none() && rotate.is_none() && scale.is_none() && transform.is_none() {
        return None;
    }

    let origin = groups.transform_origin();
    let origin = Affine::translate(Vec2::new(
        reference.x0 + origin.x.resolve(w) as f64,
        reference.y0 + origin.y.resolve(h) as f64,
    ));
    let mut resolved = Affine::IDENTITY;
    if let Some(t) = translate {
        resolved *= Affine::translate(t);
    }
    if let Some(r) = rotate {
        resolved *= Affine::rotate(r);
    }
    if let Some(s) = scale {
        resolved *= Affine::scale_non_uniform(s.x, s.y);
    }
    if let Some(t) = transform {
        resolved *= t;
    }
    Some(origin * resolved * origin.inverse())
}

/// Whether a 4×4 matrix (row-major, translation in the last row) leaves the plane of a box parallel
/// to the screen, undistorted by perspective. How far it moves that plane to or from the viewer is
/// not seen, so its 2D components are all there is to it then
fn is_2d_flattened(m: &[f32; 16]) -> bool {
    let zero = |i: usize| m[i] == 0.0;
    zero(2) && zero(3) && zero(6) && zero(7) && m[15] == 1.0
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
        let size = node.final_layout().size;
        super::resolve_2d_transform(node.style()?, size.width, size.height)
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
        assert_eq!(transform_of("transform: rotateX(30deg)"), None);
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
