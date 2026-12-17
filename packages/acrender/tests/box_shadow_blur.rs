mod support;

use acde_scene::{BoxShadowCommand, RenderCommand, Scene};

/// The box shadows painted for a 40px blue box with `shadow`, at `zoom` and device `scale`
fn shadows(shadow: &str, zoom: f32, scale: f64) -> Vec<BoxShadowCommand> {
    let html = format!(
        "<body style=\"margin:0\"><div style=\"zoom: {zoom}; width: 40px; height: 40px; background: rgb(0, 0, 255); box-shadow: {shadow}\"></div></body>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, scale, 800, 600, 0, 0);
    scene
        .commands
        .into_iter()
        .filter_map(|c| match c {
            RenderCommand::BoxShadow(s) => Some(s),
            _ => None,
        })
        .collect()
}

/// CSS Backgrounds 3: a shadow's blur is a Gaussian with "a standard deviation equal to half the
/// blur radius", as Chrome draws it. Chrome 159 at 1x, luminance outside a 160px black box at
/// 1/5/10/20/30/40px: `0 0 40px` 129 148 171 210 236 249 (sigma 20: 130 150 174 213 237 249;
/// sigma 28.3, 40 / √2: 130 144 161 193 217 234), `0 0 10px` 137 205 247 255 255 255; inside a
/// white box, `inset 0 0 20px` 145 181 219 252 255 255 (sigma 10: 143 181 218 250 255 255).
#[test]
fn a_box_shadow_s_deviation_is_half_its_blur_radius() {
    for (zoom, scale) in [(1.0, 1.0), (2.0, 1.0), (1.0, 2.0)] {
        let s = f64::from(zoom) * scale;
        for (shadow, blur, spread) in [
            ("0 0 10px black", 10.0, 0.0),
            ("0 0 40px black", 40.0, 0.0),
            ("3px 4px 20px 10px black", 20.0, 10.0),
            ("inset 0 0 20px black", 20.0, 0.0),
            ("inset 0 0 40px 5px black", 40.0, -5.0),
        ] {
            let [one] = &shadows(shadow, zoom, scale)[..] else {
                panic!("{shadow} at zoom {zoom}, scale {scale}: one box shadow");
            };
            assert_eq!(
                one.std_dev,
                blur / 2.0 * s,
                "{shadow} at zoom {zoom}, scale {scale}"
            );
            let side = (40.0 + 2.0 * spread) * s;
            assert_eq!(
                (one.rect.width(), one.rect.height()),
                (side, side),
                "{shadow} at zoom {zoom}, scale {scale}: the spread box"
            );
        }
    }
}
