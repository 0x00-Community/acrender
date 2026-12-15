//! acrender: an `<object>` shows its fallback content until the host says it shows a document (a
//! frame, as Chrome's `<object data=x.pdf>` does). From then on it is a replaced box, 300 x 150 by
//! default or its `width` / `height`, its fallback content is not drawn, and its picture (the
//! document, as the host draws it) fills it, as an `<iframe>`'s does. When the host takes the
//! document away (the resource failed to load), the fallback content flows again.
mod support;

use std::sync::Arc;

use acde_scene::{Paint, PaintScene, RenderCommand, Scene};
use acdom::BaseDocument;
use kurbo::{Affine, Rect, Shape};
use peniko::{Color, Fill};

const PAGE: &str = "<body style=\"margin:0; font: 16px sans-serif\">\
    <p id=p>A <object id=o data=x.pdf><span>fallback words</span></object> B</p>\
    <p><object id=sized data=y.pdf width=200 height=100>more fallback</object></p></body>";

/// The child document's picture, in CSS px: a red box at 10,10, 50 x 20
fn picture() -> Scene {
    let mut scene = Scene::new();
    let red = Color::from_rgba8(255, 0, 0, 255);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        red,
        None,
        &Rect::new(10.0, 10.0, 60.0, 30.0),
    );
    scene
}

/// The page painted: how many glyphs it draws, and where the red picture box lands
fn painted(doc: &mut BaseDocument) -> (usize, Option<Rect>) {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 800, 600, 0, 0);
    let glyphs = scene
        .commands
        .iter()
        .map(|c| match c {
            RenderCommand::GlyphRun(run) => run.glyphs.len(),
            _ => 0,
        })
        .sum();
    let red = scene.commands.iter().find_map(|c| match c {
        RenderCommand::Fill(f)
            if matches!(&f.brush, Paint::Solid(c) if c.components == [1.0, 0.0, 0.0, 1.0]) =>
        {
            Some((f.transform * f.shape.clone()).bounding_box())
        }
        _ => None,
    });
    (glyphs, red)
}

fn size(doc: &BaseDocument, id: &str) -> (f32, f32) {
    let layout = doc
        .get_node(support::by_id(doc, id))
        .unwrap()
        .final_layout();
    (layout.size.width, layout.size.height)
}

#[test]
fn an_object_is_a_replaced_box_while_it_shows_a_document_and_its_fallback_otherwise() {
    let mut doc = support::load(PAGE, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let object = support::by_id(&doc, "o");
    let sized = support::by_id(&doc, "sized");
    doc.set_canvas_picture(object, Some(Arc::new(picture())));
    assert!(
        doc.get_node(object).unwrap().is_non_atomic_inline(),
        "an <object> with no document is an inline span of its fallback"
    );
    let (fallback_glyphs, red) = painted(&mut doc);
    assert_eq!(red, None, "no picture while the fallback shows");

    doc.set_object_shows_document(object, true);
    doc.set_object_shows_document(sized, true);
    doc.resolve(0.0);
    assert!(!doc.get_node(object).unwrap().is_non_atomic_inline());
    assert_eq!(size(&doc, "o"), (300.0, 150.0), "the default object size");
    assert_eq!(size(&doc, "sized"), (200.0, 100.0), "its width and height");
    let (glyphs, red) = painted(&mut doc);
    assert_eq!(
        glyphs,
        fallback_glyphs - "fallback words".len() - "more fallback".len(),
        "only the text around them: no fallback"
    );
    let at = doc.get_node(object).unwrap().absolute_position(0.0, 0.0);
    let want = Rect::new(
        at.x as f64 + 10.0,
        at.y as f64 + 10.0,
        at.x as f64 + 60.0,
        at.y as f64 + 30.0,
    );
    assert_eq!(red, Some(want), "the picture is drawn in the object's box");

    doc.set_object_shows_document(object, false);
    doc.set_object_shows_document(sized, false);
    doc.resolve(0.0);
    assert!(doc.get_node(object).unwrap().is_non_atomic_inline());
    let (glyphs, red) = painted(&mut doc);
    assert_eq!(red, None);
    assert_eq!(glyphs, fallback_glyphs, "the fallback flows again");
}
