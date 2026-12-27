//! acrender: `image-set()` shows the image that is right for the density of the screen, at the size in
//! CSS px that its own density gives it
mod support;

use std::sync::Arc;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use acdom::traits::shell::{ColorScheme, Viewport};
use acdom::{BaseDocument, DocumentConfig};
use image::ImageEncoder as _;

/// Answers `<n>.png` with a square picture of n by n pixels
struct Squares;

impl NetProvider for Squares {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let name = request.url.path().trim_start_matches('/');
        let side: u32 = name.trim_end_matches(".png").parse().unwrap();
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &vec![0; (side * side) as usize],
                side,
                side,
                image::ExtendedColorType::L8,
            )
            .unwrap();
        handler.bytes(request.url.to_string(), Bytes::from(png));
    }
}

const SET: &str = "image-set('20.png' 1x, '80.png' 2x, '30.webm' type('video/webm') 1x)";

fn load(body: &str) -> BaseDocument {
    let config = DocumentConfig {
        net_provider: Some(Arc::new(Squares)),
        ..support::config(400, 400, 1.0, Some("http://page.invalid/".into()))
    };
    support::load(
        &format!("<!DOCTYPE html><style>* {{ margin: 0 }}</style>{body}"),
        config,
    )
}

/// The pixels across that each image, or the part of one a border shows, has and the width it is drawn at, in CSS px, on a screen of `scale`
fn drawn(doc: &mut BaseDocument, scale: f32) -> Vec<(u32, f64)> {
    let side = (400.0 * scale) as u32;
    doc.set_viewport(Viewport::new(side, side, scale, ColorScheme::Light));
    (0..4).for_each(|_| doc.resolve(0.0));
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, scale.into(), side, side, 0, 0);
    let fills = scene.commands.iter().filter_map(|command| match command {
        RenderCommand::Fill(fill) => Some(fill),
        _ => None,
    });
    fills
        .filter_map(|fill| match &fill.brush {
            Paint::Image(brush) => {
                let shown = fill.transform * fill.brush_transform.unwrap_or_default();
                let width = f64::from(brush.image.width) * shown.as_coeffs()[0];
                Some((brush.image.width, (width / f64::from(scale)).round()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn a_background_is_the_image_for_the_screen_and_changes_with_it() {
    let mut doc = load(&format!(
        "<div style=\"width: 100px; height: 100px; background: {SET} no-repeat\"></div>"
    ));
    assert_eq!(drawn(&mut doc, 1.0), [(20, 20.0)]);
    assert_eq!(drawn(&mut doc, 2.0), [(80, 40.0)]);
    assert_eq!(drawn(&mut doc, 1.0), [(20, 20.0)]);
}

#[test]
fn a_picture_that_content_puts_in_has_the_size_its_density_gives() {
    let mut doc = load(&format!(
        "<style>div::before {{ content: {SET} }}</style><div></div>"
    ));
    assert_eq!(drawn(&mut doc, 1.0), [(20, 20.0)]);
    assert_eq!(drawn(&mut doc, 2.0), [(80, 40.0)]);
    assert_eq!(drawn(&mut doc, 1.0), [(20, 20.0)]);
}

#[test]
fn a_list_marker_and_a_border_are_drawn_from_a_set() {
    let mut doc = load(&format!(
        "<ul style=\"list-style: {SET} inside\"><li>a</li></ul>"
    ));
    assert_eq!(drawn(&mut doc, 2.0), [(80, 40.0)]);
    let mut doc = load(&format!(
        "<div style=\"width: 50px; height: 50px; border: 10px solid; border-image: {SET} 10\"></div>"
    ));
    // 10 of its 40px are a corner's
    assert_eq!(drawn(&mut doc, 2.0)[..2], [(20, 10.0), (40, 50.0)]);
}
