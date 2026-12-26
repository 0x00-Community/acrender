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
