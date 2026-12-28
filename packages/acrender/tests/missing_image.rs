//! acrender: what an `<img>` draws when its picture could not be had: an icon, its text after it, and
//! a frame around the place it keeps

#![cfg(feature = "svg")]

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::sync::Arc;

use acdom::DocumentConfig;
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};

/// Answers with nothing an image can be made of
struct Nothing;

impl NetProvider for Nothing {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        handler.bytes(request.url.to_string(), Bytes::new());
    }
}

const W: u32 = 120;
const H: u32 = 80;

/// The pixels that are not white, from left to right and from top to bottom
fn drawn(body: &str, scale: f32) -> Vec<(u32, u32)> {
    let (w, h) = ((W as f32 * scale) as u32, (H as f32 * scale) as u32);
    let config = DocumentConfig {
        net_provider: Some(Arc::new(Nothing)),
        ..support::config(w, h, scale, Some("http://page.invalid/".into()))
    };
    let style = "* { margin: 0 } body { font: 16px/20px sans-serif } img { display: block }";
    let page = format!("<!DOCTYPE html><style>{style}</style>{body}");
    let mut doc = support::load(&page, config);
    (0..3).for_each(|_| doc.resolve(0.0));
    let mut scene = acde_scene::Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, scale.into(), w, h, 0, 0);
    let shot = raster::rasterize(&scene, (w, h)).on_white();
    if let Ok(dir) = std::env::var("MISSING_IMAGE_OUT") {
        let name = body.replace(|c: char| !c.is_ascii_alphanumeric(), "");
        image::save_buffer(
            format!("{dir}/{name}.png"),
            &shot.rgba,
            w,
            h,
            image::ExtendedColorType::Rgba8,
        )
        .unwrap();
    }
    let pixels = shot.rgba.as_chunks::<4>().0.iter().enumerate();
    pixels
        .filter(|(_, px)| px[..3].iter().any(|c| *c < 0xf4))
        .map(|(at, _)| (at as u32 % w, at as u32 / w))
        .collect()
}

/// The box around `drawn`: left, top, right, bottom
fn bounds(points: &[(u32, u32)]) -> Option<(u32, u32, u32, u32)> {
    let xs = || points.iter().map(|p| p.0);
    let ys = || points.iter().map(|p| p.1);
    Some((xs().min()?, ys().min()?, xs().max()?, ys().max()?))
}

#[test]
fn a_broken_image_shows_an_icon_and_its_text() {
    for scale in [1.0, 2.0] {
        let s = |n: u32| (n as f32 * scale) as u32;
        let icon = drawn("<img src=x>", scale);
        let (left, top, right, bottom) = bounds(&icon).unwrap();
        assert!(
            left <= s(1) && top <= s(1) && right < s(16) && bottom < s(16),
            "{:?}",
            bounds(&icon)
        );
        assert!(
            right >= s(16) - 1 && bottom >= s(16) - 1,
            "{:?}",
            bounds(&icon)
        );

        let text = drawn("<img src=x alt=mmm>", scale);
        assert!(
            icon.iter().all(|p| text.contains(p)),
            "the icon is in its place"
        );
        assert!(bounds(&text).unwrap().2 > s(40), "its text follows it");
        assert!(text.iter().any(|p| p.0 > s(18)));
    }
}

#[test]
fn its_place_has_a_frame_and_an_icon_if_it_asks_for_a_picture() {
    let framed = drawn("<img src=x width=60 height=50>", 1.0);
    assert_eq!(bounds(&framed), Some((0, 0, 59, 49)));
    assert!(!framed.contains(&(40, 40)) && framed.contains(&(30, 0)) && framed.contains(&(0, 30)));
    assert_eq!(drawn("<img src=x alt='' width=60 height=50>", 1.0), framed);
    let empty = drawn("<img width=60 height=50>", 1.0);
    assert_eq!(bounds(&empty), Some((0, 0, 59, 49)));
    assert_eq!(empty.len(), 2 * 60 + 2 * 48, "no icon");
    assert_eq!(drawn("<img alt='' width=60 height=50>", 1.0), empty);
    let small = drawn("<img width=12 height=12>", 1.0);
    assert_eq!(small.len(), 2 * 12 + 2 * 10);
    for body in [
        "<img src=x alt=''>",
        "<img>",
        "<img src=x width=17 height=30>",
        "<img src=x alt='' height=30>",
    ] {
        assert_eq!(drawn(body, 1.0), [], "{body}");
    }
}

#[test]
fn nothing_of_it_is_outside_its_box() {
    let text = drawn(
        "<img src=x alt='mmmmmmmm mmmmm mmmmm' style='width: 40px; height: 24px; border-radius: 12px'>",
        1.0,
    );
    let (_, _, right, bottom) = bounds(&text).unwrap();
    assert!(right < 40 && bottom < 24, "{:?}", bounds(&text));
    assert!(!text.contains(&(1, 1)), "its corners are round");
    let place = drawn("<img src=x style='width: 18px; height: 18px'>", 1.0);
    let (_, _, right, bottom) = bounds(&place).unwrap();
    assert!(right < 18 && bottom < 18);
}

#[test]
fn right_to_left_the_icon_is_on_the_right() {
    let place = drawn("<img src=x dir=rtl width=60 height=50>", 1.0);
    let inner = place
        .iter()
        .filter(|p| (3..57).contains(&p.0) && (3..47).contains(&p.1));
    assert!(inner.clone().count() > 50 && inner.clone().all(|p| p.0 >= 41));
}
