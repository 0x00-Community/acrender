//! acrender: `print-color-adjust` while printing without background graphics. The expected
//! colours are Chrome's: `Page.printToPDF` with `printBackground: false` of the same markup,
//! rasterised and sampled (Chrome 158).

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::Printing;

const PAGE: &str = "<body style=\"margin:0; font: 40px/50px sans-serif\">\
    <div style=\"background: rgb(255, 0, 0); color: rgb(240, 240, 240)\">a</div>\
    <div style=\"print-color-adjust: exact; background: rgb(255, 0, 0); color: rgb(240, 240, 240)\">b</div>\
    <div style=\"background-image: linear-gradient(blue, blue); color: rgb(250, 200, 200)\">c</div>\
    <div style=\"color: rgb(100, 100, 100)\">d</div>\
    <div><span style=\"background: rgb(0, 0, 255); color: rgb(0, 128, 0)\">e</span></div>\
    <table style=\"border-spacing: 0\"><tr style=\"background: rgb(0, 255, 0)\"><td>f</td></tr></table>\
    <div style=\"width: 100px; height: 40px; margin: 30px; box-shadow: 0 0 0 20px rgb(0, 0, 200)\"></div>\
    </body>";

fn paint(printing: Option<Printing>) -> Vec<RenderCommand> {
    paint_page(PAGE, printing)
}

fn paint_page(page: &str, printing: Option<Printing>) -> Vec<RenderCommand> {
    let mut doc = support::resolved(page);
    doc.set_printing(printing);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene.commands
}

/// Stands in for a fill that is not one colour (an image or gradient)
const NOT_SOLID: [u8; 3] = [1, 2, 3];

fn bytes(components: [f32; 4]) -> [u8; 3] {
    let [r, g, b, _] = components;
    [r, g, b].map(|c| (c * 255.0).round() as u8)
}

fn fills(commands: &[RenderCommand]) -> Vec<[u8; 3]> {
    commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::Fill(f) => match &f.brush {
                Paint::Solid(color) => Some(bytes(color.components)),
                _ => Some(NOT_SOLID),
            },
            RenderCommand::BoxShadow(shadow) => Some(bytes(shadow.brush.components)),
            _ => None,
        })
        .collect()
}

fn text(commands: &[RenderCommand]) -> Vec<[u8; 3]> {
    commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::GlyphRun(g) => match &g.brush {
                Paint::Solid(color) => Some(bytes(color.components)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

const ECONOMY: Option<Printing> = Some(Printing { backgrounds: false });

#[test]
fn without_background_graphics_backgrounds_print_white_unless_exact() {
    let fills = fills(&paint(ECONOMY));
    assert_eq!(
        fills.iter().filter(|c| **c == [255, 0, 0]).count(),
        1,
        "only the exact box keeps its red: {fills:?}"
    );
    assert!(!fills.contains(&[0, 0, 255]), "the inline box: {fills:?}");
    assert!(!fills.contains(&[0, 255, 0]), "the table row: {fills:?}");
    assert!(!fills.contains(&NOT_SOLID), "the gradient image: {fills:?}");
    assert_eq!(
        fills.iter().filter(|c| **c == [255, 255, 255]).count(),
        4,
        "white for the colour, image, inline and row backgrounds: {fills:?}"
    );
}

#[test]
fn without_background_graphics_light_text_is_darkened_as_chrome_does() {
    assert_eq!(
        text(&paint(ECONOMY)),
        [
            [156, 156, 156],
            [240, 240, 240],
            [166, 133, 133],
            [100, 100, 100],
            [0, 128, 0],
            [0, 0, 0],
        ]
    );
}

#[test]
fn box_shadows_still_print() {
    let fills = fills(&paint(ECONOMY));
    assert!(fills.contains(&[0, 0, 200]), "{fills:?}");
}

#[test]
fn with_background_graphics_or_on_screen_nothing_changes() {
    let screen = paint(None);
    let backgrounds = paint(Some(Printing { backgrounds: true }));
    assert_eq!(fills(&screen), fills(&backgrounds));
    assert_eq!(text(&screen), text(&backgrounds));
    let fills = fills(&screen);
    assert_eq!(fills.iter().filter(|c| **c == [255, 0, 0]).count(), 2);
    assert!(fills.contains(&[0, 0, 255]) && fills.contains(&[0, 255, 0]));
    assert_eq!(text(&screen)[0], [240, 240, 240]);
}

/// A dark page: the root's (or the body's, propagated to the canvas) background prints white and the light text
/// darker, as Chrome does (238 -> 154)
#[test]
fn a_dark_canvas_prints_white_with_darker_text() {
    for root in ["html", "body"] {
        let page = format!(
            "<style>{root} {{ background: rgb(17, 17, 17) }} body {{ margin: 0; color: rgb(238, 238, 238); \
             font: 40px/50px sans-serif }}</style><body>a</body>"
        );
        let commands = paint_page(&page, ECONOMY);
        let printed = fills(&commands);
        assert!(!printed.contains(&[17, 17, 17]), "{root}: {printed:?}");
        assert!(printed.contains(&[255, 255, 255]), "{root}: {printed:?}");
        assert_eq!(text(&commands), [[154, 154, 154]], "{root}");
        assert!(
            fills(&paint_page(&page, None)).contains(&[17, 17, 17]),
            "{root} on screen"
        );
    }
}
