//! acrender: a box whose layout runs past what f32 holds (`calc(infinity * 1px)` computes to
//! f32::MAX, and two borders or paddings sum to infinity) is left out of the paint, but the rest
//! of the page still paints. Its infinite size reaches every ancestor's overflow, and the check
//! for geometry f32 cannot hold looked at the overflow, so it left out the root with the whole
//! page. Laid out, each place and size is saturated at 2^25 device pixels as Blink's LayoutUnit
//! is, so a box in the flow with such borders paints at that size, as in Chrome.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::Shape as _;

/// The bounding boxes of the fills painting `html` on an 800 x 600 page in `rgb`
fn fills_in(html: &str, rgb: [u8; 3]) -> Vec<kurbo::Rect> {
    let mut doc = support::load(html, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill) => match &fill.brush {
                Paint::Solid(color) => {
                    let c = color.to_rgba8();
                    ([c.r, c.g, c.b] == rgb).then(|| {
                        fill.transform
                            .transform_rect_bbox(fill.shape.bounding_box())
                    })
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

#[test]
fn a_box_too_large_for_f32_leaves_the_rest_of_the_page_painted() {
    let boxes = [
        "<div style='height: 100px'><div style='border: calc(infinity * 1px) solid red'></div></div>",
        "<div style='height: 100px'><div style='padding: calc(infinity * 1px); background: red'></div></div>",
        "<div style='position: absolute; border: calc(infinity * 1px) double red'></div>",
        "<div style='height: 100px; overflow: hidden'><div style='border: calc(infinity * 1px) solid red'></div></div>",
    ];
    for style in boxes {
        let html = format!(
            "<!doctype html><style>body {{ margin: 0 }}</style>\
             <div style='width: 20px; height: 20px; background: rgb(0, 128, 0)'></div>\
             {style}\
             <div style='position: absolute; left: 40px; top: 0; width: 20px; height: 20px; background: rgb(0, 0, 255)'></div>"
        );
        let square = kurbo::Rect::new(0.0, 0.0, 20.0, 20.0);
        assert_eq!(
            fills_in(&html, [0, 128, 0]),
            [square],
            "{style}: the square before the box paints"
        );
        assert_eq!(
            fills_in(&html, [0, 0, 255]),
            [square + kurbo::Vec2::new(40.0, 0.0)],
            "{style}: the square placed beside the box after it paints"
        );
    }
}

#[test]
fn a_box_in_the_flow_with_infinite_borders_paints_them_at_the_layout_limit() {
    let html = "<!doctype html><style>body { margin: 0 }</style>\
        <div style='width: 20px; height: 20px; background: rgb(0, 128, 0)'></div>\
        <div style='border: calc(infinity * 1px) double; border-color: rgb(255, 0, 0) purple blue rgb(255, 165, 0)'></div>";
    let viewport = kurbo::Rect::new(0.0, 0.0, 800.0, 600.0);
    let shows = |rgb| {
        fills_in(html, rgb)
            .iter()
            .any(|r| !r.intersect(viewport).is_zero_area())
    };
    assert_eq!(
        fills_in(html, [0, 128, 0]),
        [kurbo::Rect::new(0.0, 0.0, 20.0, 20.0)]
    );
    assert!(shows([255, 0, 0]), "the top border shows below the square");
    assert!(
        shows([255, 165, 0]),
        "the left border shows below the square"
    );
}
