mod support;

#[path = "support/raster.rs"]
mod raster;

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

/// The colour at each of `points` of a 100px box with the `style`
fn colours(style: &str, points: [(usize, usize); 4]) -> [&'static str; 4] {
    let html = format!(
        "<body style=\"margin:0\"><div style=\"box-sizing: border-box; width: 100px; height: 100px; {style}\"></div></body>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let picture = raster::rasterize(&scene, (100, 100)).on_white();
    points.map(|(x, y)| match picture.rgba[(y * 100 + x) * 4..][..3] {
        [255, 0, 0] => "red",
        [255, 255, 255] => "white",
        _ => "between",
    })
}

/// CSS Backgrounds 3, "the corners of the box with a spread": the hole of an inset shadow has the
/// corners of the padding box, each smaller by the spread
#[test]
fn the_hole_of_an_inset_shadow_has_smaller_corners_than_the_box() {
    // the corners of the hole are 10px round
    let ring = "border-radius: 30px; box-shadow: inset 0 0 0 20px red";
    assert_eq!(
        colours(ring, [(20, 20), (24, 24), (79, 20), (75, 24)]),
        ["red", "white", "red", "white"]
    );
    // and 20px round at the top left only
    let ring = "border-radius: 40px 0 0 0; box-shadow: inset 0 0 0 20px red";
    assert_eq!(
        colours(ring, [(24, 24), (28, 28), (79, 20), (80, 20)]),
        ["red", "white", "white", "red"]
    );
}

/// A shadow that leaves no hole fills the box, blurred or not (the thumbs of Doxygen's scrollbars are
/// drawn so)
#[test]
fn an_inset_shadow_without_a_hole_fills_the_box() {
    for shadow in ["inset 0 0 0 60px red", "inset 0 0 12px 60px red"] {
        let style =
            format!("border: 2px solid transparent; border-radius: 6px; box-shadow: {shadow}");
        assert_eq!(
            colours(&style, [(50, 50), (4, 50), (97, 50), (0, 50)]),
            ["red", "red", "red", "white"],
            "{shadow}"
        );
    }
}

#[test]
fn a_blurred_shadow_keeps_the_radius_of_each_corner() {
    let of = |radius: &str| {
        let mut radii = (shadows(
            &format!("0 0 10px 2px black; border-radius: {radius}"),
            1.0,
            1.0,
        ))
        .iter()
        .map(|s| s.radius)
        .collect::<Vec<_>>();
        radii.dedup();
        radii
    };
    assert_eq!(of("8px"), [10.0]);
    assert_eq!(of("8px 8px 0 0"), [10.0, 0.0]);
    assert_eq!(of("8px 0 0 8px"), [10.0, 0.0]);
    assert_eq!(of("8px 4px 0 0"), [10.0, 6.0, 0.0]);
    // no rect of one radius: a blurred layer
    assert_eq!(of("20px / 10px"), [0.0; 0]);
}

#[test]
fn an_inset_shadow_that_ends_outside_the_box_leaves_no_edge() {
    let of = |shadow: &str| {
        let html = format!(
            "<body style=\"margin:0\"><div style=\"width: 100px; height: 100px; border-radius: 30px; background: white; box-shadow: {shadow}\"></div></body>"
        );
        let mut doc = support::resolved(&html);
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
        raster::rasterize(&scene, (100, 100)).on_white()
    };
    let is_white = |rgba: &[u8]| rgba.iter().all(|v| *v >= 250);
    assert!(is_white(&of("inset 0 0 0 -8px red").rgba));
    assert!(is_white(&of("inset 0 0 red").rgba));
    // seen at the top, not at the bottom
    let picture = of("inset 0 6px 0 0 red");
    assert_eq!(picture.rgba[(2 * 100 + 50) * 4..][..3], [255, 0, 0]);
    assert!(is_white(&picture.rgba[70 * 100 * 4..]));
}
