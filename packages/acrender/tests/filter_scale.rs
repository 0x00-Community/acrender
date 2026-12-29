//! acrender: the lengths of a layer's filter are in the layer's own coordinates, whoever makes the
//! layer: its transform is all there is between them and device px

#![cfg(feature = "svg")]

mod support;

use std::sync::Arc;

use acde_scene::{FilterEffect, RenderCommand, Scene};
use acdom::DocumentConfig;
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use kurbo::Shape as _;

/// Answers `data:` URLs that are text
struct Data;

impl NetProvider for Data {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        match url.split_once(',') {
            Some((_, text)) => {
                let bytes: Vec<u8> = percent_encoding::percent_decode_str(text).collect();
                handler.bytes(url.clone(), Bytes::from(bytes));
            }
            None => handler.failed(url),
        }
    }
}

/// The deviation of the one blur in `body`, in CSS px of the page, and how much of the canvas its
/// layer covers past the 20 px square that is blurred, on each side
fn blur(body: &str, scale: f32) -> (f64, f64) {
    let config = DocumentConfig {
        net_provider: Some(Arc::new(Data)),
        ..support::config(400, 400, scale, Some("http://page.invalid/".into()))
    };
    let html = format!("<!DOCTYPE html><style>* {{ margin: 0 }}</style>{body}");
    let mut doc = support::load(&html, config);
    (0..3).for_each(|_| doc.resolve(0.0));
    let mut scene = Scene::new();
    let side = (400.0 * scale) as u32;
    let scale = f64::from(scale);
    acrender::paint_scene(&mut scene, &mut doc, scale, side, side, 0, 0);
    let blurs = scene.commands.iter().filter_map(|command| {
        let RenderCommand::PushLayer(layer) = command else {
            return None;
        };
        let deviation = layer
            .filter
            .iter()
            .flat_map(|f| f.effects())
            .find_map(|e| match e {
                FilterEffect::GaussianBlur(b) => Some(b.std_deviation),
                FilterEffect::DropShadow(s) => Some(s.std_deviation),
                _ => None,
            })?;
        let to_px = layer.transform.determinant().abs().sqrt() / scale;
        let area = (layer.transform * layer.clip.clone()).bounding_box();
        // (a layer has two pixels around what is in it, for the edges of that)
        let around = if body.contains("<div") { 4.0 } else { 0.0 };
        Some((
            f64::from(deviation) * to_px,
            (area.width() - around) / scale,
        ))
    });
    let blurs: Vec<_> = blurs.collect();
    let [(deviation, width)] = blurs[..] else {
        panic!("{} blurs in {body}", blurs.len());
    };
    let round = |v: f64| (v * 100.0).round() / 100.0;
    (round(deviation), round((width - 20.0) / 2.0))
}

#[track_caller]
fn both(body: &str, deviation: f64, reach: f64) {
    for scale in [1.0, 2.0] {
        assert_eq!(blur(body, scale), (deviation, reach), "{body} at {scale}x");
    }
}

const SQUARE: &str = "<rect x='40' y='40' width='20' height='20' filter='blur(4px)'/>";

#[test]
fn a_box() {
    let square = |style: &str| {
        format!("<div style='width: 20px; height: 20px; background: red; {style}'></div>")
    };
    both(&square("filter: blur(4px)"), 4.0, 12.0);
    both(&square("filter: drop-shadow(0 0 4px red)"), 4.0, 12.0);
    let zoomed = "zoom: 2; width: 10px; height: 10px; filter: blur(2px)";
    both(&square(zoomed), 4.0, 12.0);
    // one after the other they reach as far as both
    both(
        &square("filter: blur(4px) drop-shadow(0 0 0 red)"),
        4.0,
        12.0,
    );
}

#[test]
fn an_inline_svg() {
    both(
        &format!("<svg width='100' height='100'>{SQUARE}</svg>"),
        4.0,
        12.0,
    );
}

#[test]
fn an_svg_image() {
    let svg =
        format!("<svg xmlns='http://www.w3.org/2000/svg' width='100' height='100'>{SQUARE}</svg>");
    let escaped = percent_encoding::utf8_percent_encode(&svg, percent_encoding::NON_ALPHANUMERIC);
    both(
        &format!("<img src='data:image/svg+xml,{escaped}'>"),
        4.0,
        12.0,
    );
}

#[test]
fn what_a_view_box_scales() {
    let square = "<rect x='20' y='20' width='10' height='10' filter='blur(2px)'/>";
    both(
        &format!("<svg width='100' height='100' viewBox='0 0 50 50'>{square}</svg>"),
        4.0,
        12.0,
    );
}

#[test]
fn a_shadow_of_text() {
    for scale in [1.0, 2.0] {
        let text = "<p style='text-shadow: 0 0 8px red'>Hi</p>";
        assert_eq!(blur(text, scale).0, 4.0, "{scale}x");
        let svg = "<svg><text y='40' style='text-shadow: 0 0 8px red'>Hi</text></svg>";
        assert_eq!(blur(svg, scale).0, 4.0, "in an SVG at {scale}x");
    }
}
