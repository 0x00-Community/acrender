//! acrender: an image drawn once is not mixed with its other end at its edges, as one that repeats is

#![cfg(feature = "svg")]

mod support;

use std::sync::Arc;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::DocumentConfig;
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use image::ImageEncoder as _;
use peniko::Extend;

/// Answers with a picture of 2 by 1 pixels
struct Picture;

impl NetProvider for Picture {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let mut png = Vec::new();
        image::codecs::png::PngEncoder::new(&mut png)
            .write_image(
                &[255, 0, 0, 255, 0, 0, 255, 255],
                2,
                1,
                image::ExtendedColorType::Rgba8,
            )
            .unwrap();
        handler.bytes(request.url.to_string(), Bytes::from(png));
    }
}

/// How the one image `body` shows goes on past its edges, across and down
fn extends(body: &str) -> (Extend, Extend) {
    let config = DocumentConfig {
        net_provider: Some(Arc::new(Picture)),
        svg_native: true,
        ..support::config(100, 100, 1.0, Some("http://page.invalid/".into()))
    };
    let style = "* { margin: 0 } div { width: 60px; height: 30px }";
    let mut doc = support::load(
        &format!("<!DOCTYPE html><style>{style}</style>{body}"),
        config,
    );
    (0..3).for_each(|_| doc.resolve(0.0));
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let mut found = scene.commands.iter().filter_map(|command| match command {
        RenderCommand::Fill(fill) => match &fill.brush {
            Paint::Image(brush) => Some((brush.sampler.x_extend, brush.sampler.y_extend)),
            _ => None,
        },
        _ => None,
    });
    let first = found.next().unwrap_or_else(|| panic!("no image in {body}"));
    assert_eq!(found.next(), None, "{body}");
    first
}

#[test]
fn an_image_shown_once_ends_at_its_edges() {
    let once = (Extend::Pad, Extend::Pad);
    for body in [
        "<img src=a.png width=60 height=30>",
        "<svg><image href='a.png' width='60' height='30'/></svg>",
        "<div style='background: url(a.png) no-repeat'></div>",
        "<div style='background: url(a.png) 0 0 / 60px 30px'></div>",
        "<div style='background: url(a.png) 0 0 / cover'></div>",
    ] {
        assert_eq!(extends(body), once, "{body}");
    }
}

#[test]
fn a_background_goes_on_along_the_axis_it_repeats_on() {
    let background =
        |css: &str| extends(&format!("<div style='background: url(a.png) {css}'></div>"));
    assert_eq!(
        background("0 0 / 20px 10px"),
        (Extend::Repeat, Extend::Repeat)
    );
    assert_eq!(background("0 0 / 20px 30px"), (Extend::Repeat, Extend::Pad));
    assert_eq!(
        background("0 0 / 20px 10px repeat-y"),
        (Extend::Pad, Extend::Repeat)
    );
    // moved by a part of itself, it is seen twice
    assert_eq!(
        background("10px 0 / 60px 30px"),
        (Extend::Repeat, Extend::Pad)
    );
}

/// Inside an `<svg>` a mask is a `<mask>`, but this is a CSS box
#[test]
fn a_picture_masks_a_foreign_object() {
    let body = "<svg><foreignObject width='60' height='30' style='mask: url(a.png) no-repeat'>\
                <p>x</p></foreignObject></svg>";
    assert_eq!(extends(body), (Extend::Pad, Extend::Pad));
}
