//! acrender: the background of the root element, which paints the whole canvas
#[path = "support/raster.rs"]
mod raster;
mod support;

/// It is positioned against the root element's box, also when that has margins
#[test]
fn the_canvas_background_starts_at_the_root_elements_box() {
    let html = "<!DOCTYPE html><style>html { margin: 20px; height: 40px; \
                background: linear-gradient(#f00 10px, #0f0 10px) } body { margin: 0 }</style>";
    let mut doc = support::resolved(html);
    let mut scene = acde_scene::Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let shot = raster::rasterize(&scene, (100, 100)).on_white();
    let red = |y: usize| shot.rgba[(y * 100 + 5) * 4] > 128;
    let ys = [5, 25, 35, 62, 75, 95];
    assert_eq!(ys.map(red), [false, true, false, true, false, false]);
}

/// A page that uses a dark color scheme is on Chrome's dark color, not on what its host painted
#[test]
fn a_dark_page_without_a_background_is_dark() {
    for (html, colors) in [
        ("<style>:root { color-scheme: dark }</style>", [18, 18, 18]),
        (
            "<meta name=color-scheme content=dark><style>body { opacity: 0 }</style>",
            [18, 18, 18],
        ),
        (
            "<style>:root { color-scheme: dark; background: #0f0 }</style>",
            [0, 255, 0],
        ),
        (
            "<style>body { color-scheme: dark }</style>",
            [255, 255, 255],
        ),
    ] {
        let mut doc = support::resolved(&format!("<!DOCTYPE html>{html}"));
        let shot = |doc: &mut acdom::BaseDocument| {
            let mut scene = acde_scene::Scene::new();
            acrender::paint_scene(&mut scene, doc, 1.0, 100, 100, 0, 0);
            let shot = raster::rasterize(&scene, (100, 100)).on_white();
            [shot.rgba[20_000], shot.rgba[20_001], shot.rgba[20_002]]
        };
        doc.set_page_base(Some(acde_scene::peniko::Color::WHITE));
        assert_eq!(shot(&mut doc), colors, "{html}");
        doc.set_page_base(None);
        let through = if colors[0] == 18 { [255; 3] } else { colors };
        assert_eq!(
            shot(&mut doc),
            through,
            "{html}, over what is behind its window"
        );
    }
}
