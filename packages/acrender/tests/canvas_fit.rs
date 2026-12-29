//! acrender: the picture of a canvas in a box of another size

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::sync::Arc;

use acde_scene::{PaintScene, Scene};
use kurbo::Affine;
use peniko::{Blob, ImageAlphaType, ImageBrush, ImageData, ImageFormat};

/// Two pixels next to each other, red and blue
fn picture() -> Scene {
    let image = ImageData {
        data: Blob::from(vec![255, 0, 0, 255, 0, 0, 255, 255]),
        format: ImageFormat::Rgba8,
        alpha_type: ImageAlphaType::Alpha,
        width: 2,
        height: 1,
    };
    let mut scene = Scene::new();
    scene.draw_image(ImageBrush::new(image).as_ref(), Affine::IDENTITY);
    scene
}

fn colors(css: &str, places: &[(u32, u32)]) -> Vec<[u8; 3]> {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} canvas {{ display: block; {css} }}</style>\
         <canvas id=c width='2px' height=1></canvas>"
    );
    let base = Some("http://page.invalid/".to_owned());
    let mut doc = support::load(&html, support::config(100, 100, 1.0, base));
    let canvas = support::by_id(&doc, "c");
    doc.set_canvas_picture(canvas, Some(Arc::new(picture())));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let picture = raster::rasterize(&scene, (100, 100)).on_white();
    (places.iter())
        .map(|(x, y)| [0, 1, 2].map(|c| picture.rgba[((y * 100 + x) * 4) as usize + c]))
        .collect()
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const WHITE: [u8; 3] = [255; 3];

#[test]
fn a_canvas_shows_its_pixels_when_it_should() {
    let css = "width: 80px; height: 40px; image-rendering: pixelated";
    let places = [(1, 1), (38, 20), (42, 20), (78, 38)];
    assert_eq!(colors(css, &places), [RED, RED, BLUE, BLUE]);
    let smooth = colors("width: 80px; height: 40px", &places);
    assert!(smooth[1][2] > 60 && smooth[2][0] > 60, "{smooth:?}");
}

#[test]
fn a_canvas_that_covers_its_box_stays_in_it() {
    let css = "width: 20px; height: 40px; margin-left: 40px; object-fit: cover; \
               image-rendering: pixelated";
    let places = [(38, 20), (42, 20), (58, 20), (62, 20)];
    assert_eq!(colors(css, &places), [WHITE, RED, BLUE, WHITE]);
}
