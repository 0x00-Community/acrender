//! acrender: the pictures of elements that are no `<img>` and link to one with an attribute of their own:
//! the `poster` of a `<video>`, and an `<object>` or an `<embed>` the host says is a picture. They are
//! loaded, laid out and drawn as an `<img>`'s
mod support;

use std::sync::Arc;

use acde_scene::{Paint, PaintScene, RenderCommand, Scene};
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use acdom::{BaseDocument, DocumentConfig, IntrinsicSizes, QualName, ns};
use image::ImageEncoder as _;
use kurbo::{Affine, Rect, Shape};
use peniko::{Color, Fill};

/// Answers `*.png` with a picture of 60 by 30 pixels, and nothing else
struct Pictures;

impl NetProvider for Pictures {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let mut png = Vec::new();
        let encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder
            .write_image(&[0; 1800], 60, 30, image::ExtendedColorType::L8)
            .unwrap();
        match request.url.path().ends_with(".png") {
            true => handler.bytes(request.url.to_string(), Bytes::from(png)),
            false => handler.bytes(request.url.to_string(), Bytes::from_static(b"no picture")),
        }
    }
}

fn load(body: &str) -> BaseDocument {
    let config = DocumentConfig {
        net_provider: Some(Arc::new(Pictures)),
        ..support::config(400, 400, 1.0, Some("http://page.invalid/".into()))
    };
    let style = "* { margin: 0 } video { object-fit: contain }";
    let mut doc = support::load(
        &format!("<!DOCTYPE html><style>{style}</style>{body}"),
        config,
    );
    (0..3).for_each(|_| doc.resolve(0.0));
    doc
}

fn size(doc: &mut BaseDocument, id: &str) -> (f32, f32) {
    (0..3).for_each(|_| doc.resolve(0.0));
    let node = doc.get_node(support::by_id(doc, id)).unwrap();
    let size = node.final_layout().size;
    (size.width, size.height)
}

/// A frame of a video
fn frame(width: f64, height: f64) -> Arc<Scene> {
    let mut scene = Scene::new();
    let red = Color::from_rgba8(255, 0, 0, 255);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        red,
        None,
        &Rect::new(0.0, 0.0, width, height),
    );
    Arc::new(scene)
}

/// Where the page draws images, and where it draws frames
fn drawn(doc: &mut BaseDocument) -> (Vec<Rect>, Vec<Rect>) {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 400, 400, 0, 0);
    let (mut images, mut frames) = (Vec::new(), Vec::new());
    for command in &scene.commands {
        let RenderCommand::Fill(fill) = command else {
            continue;
        };
        let area = (fill.transform * fill.shape.clone()).bounding_box();
        match &fill.brush {
            Paint::Image(_) => images.push(area),
            Paint::Solid(c) if c.components == [1.0, 0.0, 0.0, 1.0] => frames.push(area),
            _ => {}
        }
    }
    (images, frames)
}

#[test]
fn a_poster_gives_a_video_its_size_while_it_shows() {
    let mut doc = load(
        "<video id=a poster=a.png></video><video id=b poster=a.png style='width:100px'></video>\
         <video id=c poster=none></video><video id=d></video>",
    );
    assert_eq!(size(&mut doc, "a"), (60.0, 30.0));
    assert_eq!(size(&mut doc, "b"), (100.0, 50.0));
    assert_eq!(size(&mut doc, "c"), (300.0, 150.0));
    assert_eq!(size(&mut doc, "d"), (300.0, 150.0));

    let a = support::by_id(&doc, "a");
    doc.set_past_poster(a, true);
    assert_eq!(size(&mut doc, "a"), (60.0, 30.0));
    doc.set_video_size(a, Some((80.0, 80.0)));
    assert_eq!(size(&mut doc, "a"), (80.0, 80.0));
    doc.set_past_poster(a, false);
    assert_eq!(size(&mut doc, "a"), (60.0, 30.0));
    let c = support::by_id(&doc, "c");
    doc.set_video_size(c, Some((80.0, 80.0)));
    assert_eq!(size(&mut doc, "c"), (80.0, 80.0));
}

#[test]
fn a_poster_follows_its_attribute() {
    let mut doc = load("<video id=a></video>");
    let a = support::by_id(&doc, "a");
    let poster = || QualName::new(None, ns!(), "poster".into());
    doc.mutate().set_attribute(a, poster(), "a.png");
    assert_eq!(size(&mut doc, "a"), (60.0, 30.0));
    doc.mutate().clear_attribute(a, poster());
    assert_eq!(size(&mut doc, "a"), (300.0, 150.0));
    assert!(drawn(&mut doc).0.is_empty());
}

#[test]
fn a_poster_covers_the_frames_until_the_video_plays() {
    let mut doc = load(
        "<video id=a poster=a.png style='display:block;width:120px;height:120px'></video>\
         <video id=b poster=none style='display:block;width:120px;height:120px'></video>",
    );
    for id in ["a", "b"] {
        let video = support::by_id(&doc, id);
        doc.set_video_size(video, Some((120.0, 120.0)));
        doc.set_canvas_picture(video, Some(frame(120.0, 120.0)));
    }
    doc.resolve(0.0);
    let (first, second) = (
        Rect::new(0.0, 0.0, 120.0, 120.0),
        Rect::new(0.0, 120.0, 120.0, 240.0),
    );
    // the poster is fitted as a frame is; one that failed covers nothing
    let poster = Rect::new(0.0, 30.0, 120.0, 90.0);
    assert_eq!(drawn(&mut doc), (vec![poster], vec![second]));

    let a = support::by_id(&doc, "a");
    doc.set_past_poster(a, true);
    assert_eq!(drawn(&mut doc), (vec![], vec![first, second]));
    doc.set_past_poster(a, false);
    assert_eq!(drawn(&mut doc), (vec![poster], vec![second]));
}

#[test]
fn an_object_or_embed_that_is_a_picture_is_as_an_img() {
    let mut doc = load(
        "<object id=o data=a.png>fallback</object><embed id=e src=a.png style='width:30px'>\
         <embed id=none src=none>",
    );
    for (id, size_before) in [("o", None), ("e", Some((30.0, 150.0)))] {
        if let Some(before) = size_before {
            assert_eq!(size(&mut doc, id), before);
        }
        let node = support::by_id(&doc, id);
        doc.set_shows_image(node, true);
    }
    let none = support::by_id(&doc, "none");
    doc.set_shows_image(none, true);
    assert_eq!(size(&mut doc, "o"), (60.0, 30.0));
    assert_eq!(size(&mut doc, "e"), (30.0, 15.0));
    assert_eq!(size(&mut doc, "none"), (0.0, 0.0));
    assert_eq!(drawn(&mut doc).0.len(), 2);

    let object = support::by_id(&doc, "o");
    doc.set_shows_image(object, false);
    doc.resolve(0.0);
    assert_eq!(drawn(&mut doc).0.len(), 1);
    assert!(doc.image_url(object).is_none());
}

#[test]
fn a_document_gives_its_box_the_sizes_it_has() {
    let mut doc = load("<embed id=a><embed id=b style='width:100px'>");
    let sizes = |width, height, ratio| {
        Some(IntrinsicSizes {
            width,
            height,
            ratio,
        })
    };
    let (a, b) = (support::by_id(&doc, "a"), support::by_id(&doc, "b"));
    doc.set_content_sizes(a, sizes(Some(60.0), Some(30.0), Some(2.0)));
    doc.set_content_sizes(b, sizes(None, None, Some(4.0)));
    assert_eq!(size(&mut doc, "a"), (60.0, 30.0));
    assert_eq!(size(&mut doc, "b"), (100.0, 25.0));
    doc.set_content_sizes(a, sizes(Some(60.0), None, None));
    assert_eq!(size(&mut doc, "a"), (60.0, 150.0));
    doc.set_content_sizes(a, None);
    assert_eq!(size(&mut doc, "a"), (300.0, 150.0));
}
