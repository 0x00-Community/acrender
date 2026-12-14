//! acrender: an <iframe>'s picture (its document, as the host draws it in CSS pixels) lands in the
//! iframe's content box at every device scale, as Chrome draws a frame's content.
mod support;

use std::sync::Arc;

use acde_scene::{Paint, PaintScene, RenderCommand, Scene};
use kurbo::{Affine, Rect, Shape};
use peniko::{Color, Fill};

/// A page with a 400 x 200 <iframe> at 10,20, with `style` added to it
fn page(style: &str) -> String {
    format!(
        "<body style=\"margin:0\"><iframe id=f style=\"position:absolute; left:10px; top:20px; \
         width:400px; height:200px; border:0; {style}\"></iframe></body>"
    )
}

/// The child document's picture, in CSS px: a red box at 100,50, 80 x 40
fn picture() -> Scene {
    let mut scene = Scene::new();
    let red = Color::from_rgba8(255, 0, 0, 255);
    scene.fill(
        Fill::NonZero,
        Affine::IDENTITY,
        red,
        None,
        &Rect::new(100.0, 50.0, 180.0, 90.0),
    );
    scene
}

/// Paints the page (its <iframe> styled `style`) with the picture on its <iframe> at `scale`: the red box's and the iframe
/// layer's clip's bounds in device px
fn painted(scale: f64, style: &str) -> (Rect, Rect) {
    let mut doc = support::load(&page(style), support::config(800, 600, scale as f32, None));
    doc.resolve(0.0);
    let frame = support::by_id(&doc, "f");
    doc.set_canvas_picture(frame, Some(Arc::new(picture())));
    let mut scene = Scene::new();
    let (w, h) = ((800.0 * scale) as u32, (600.0 * scale) as u32);
    acrender::paint_scene(&mut scene, &mut doc, scale, w, h, 0, 0);
    let commands = &scene.commands;
    let red = commands
        .iter()
        .position(|c| {
            matches!(c, RenderCommand::Fill(f) if matches!(&f.brush, Paint::Solid(c) if c.components == [1.0, 0.0, 0.0, 1.0]))
        })
        .expect("the picture is drawn");
    let RenderCommand::Fill(fill) = &commands[red] else {
        unreachable!()
    };
    let layer = commands[..red]
        .iter()
        .rev()
        .find_map(|c| match c {
            RenderCommand::PushLayer(l) => Some(l),
            _ => None,
        })
        .expect("the picture is drawn in a layer of its own");
    (
        (fill.transform * fill.shape.clone()).bounding_box(),
        (layer.transform * layer.clip.clone()).bounding_box(),
    )
}

fn near(a: Rect, b: Rect) -> bool {
    [(a.x0, b.x0), (a.y0, b.y0), (a.x1, b.x1), (a.y1, b.y1)]
        .iter()
        .all(|(a, b)| (a - b).abs() < 1e-6)
}

/// object-fit and object-position do not move a frame's document: Chrome draws it over the whole
/// content box (before the picture had its CSS size, `none` drew it half size at scale 2)
const STYLES: [&str; 3] = [
    "",
    "object-fit: none",
    "object-fit: scale-down; object-position: right bottom",
];

#[test]
fn an_iframe_picture_fills_its_content_box_at_every_scale() {
    for style in STYLES {
        for scale in [1.0, 2.0, 1.5] {
            let (red, clip) = painted(scale, style);
            let want = Rect::new(110.0 * scale, 70.0 * scale, 190.0 * scale, 110.0 * scale);
            assert!(
                near(red, want),
                "scale {scale}, {style:?}: the child's box at {red:?}, want {want:?}"
            );
            let content = Rect::new(10.0 * scale, 20.0 * scale, 410.0 * scale, 220.0 * scale);
            assert!(
                near(clip, content),
                "scale {scale}, {style:?}: the picture is clipped to {clip:?}, want {content:?}"
            );
        }
    }
}
