mod support;

use acde_scene::{FilterEffect, RenderCommand, Scene};

fn effects(filter: &str, zoom: f32) -> Vec<FilterEffect> {
    let html = format!(
        "<body style=\"margin:0\"><div style=\"zoom: {zoom}; width: 40px; height: 40px; background: rgb(0, 0, 255); filter: {filter}\"></div></body>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene
        .commands
        .iter()
        .find_map(|c| match c {
            RenderCommand::PushLayer(l) => l.filter.as_ref().map(|f| f.effects().to_vec()),
            _ => None,
        })
        .expect("a filter layer")
}

#[test]
fn drop_shadow_s_third_length_is_the_standard_deviation_like_blur_s() {
    for zoom in [1.0, 2.0] {
        let [FilterEffect::DropShadow(shadow)] =
            effects("drop-shadow(2px 3px 10px black)", zoom)[..]
        else {
            panic!("one drop shadow at zoom {zoom}");
        };
        let s = f64::from(zoom);
        assert_eq!(
            (
                f64::from(shadow.dx),
                f64::from(shadow.dy),
                f64::from(shadow.std_deviation)
            ),
            (2.0 * s, 3.0 * s, 10.0 * s),
            "zoom {zoom}"
        );
        let [FilterEffect::GaussianBlur(blur)] = effects("blur(10px)", zoom)[..] else {
            panic!("one blur at zoom {zoom}");
        };
        assert_eq!(f64::from(blur.std_deviation), 10.0 * s, "zoom {zoom}");
    }
}
