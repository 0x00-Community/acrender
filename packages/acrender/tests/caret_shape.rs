//! acrender: the caret of a text field in the shapes and the colours of `caret-shape` and `caret-color`, as
//! Chrome 159 has them
mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::Shape as _;

type Rgba = [u8; 4];
/// A caret: its colour, from which letter to which it is, and how high in px
type Caret = (Rgba, f64, f64, f64);
/// Glyphs: their colour and how many
type Glyphs = (Rgba, usize);

const RED: Rgba = [255, 0, 0, 255];
const BLACK: Rgba = [0, 0, 0, 255];
const BLUE: Rgba = [0, 0, 255, 255];

fn rgba(paint: &Paint) -> Rgba {
    match paint {
        Paint::Solid(color) => color.to_rgba8().to_u8_array(),
        _ => panic!("not a colour: {paint:?}"),
    }
}

/// What is painted of a field with `text` in a monospace font whose caret is before the letter `at`
fn painted_in(text: &str, css: &str, at: usize) -> (Caret, Vec<Glyphs>) {
    let mut doc = support::resolved(&format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} input {{ all: unset; display: block; color: black; \
         font: 20px/60px monospace; width: 400px; {css} }}</style><input id=f value=\"{text}\">"
    ));
    let field = support::by_id(&doc, "f");
    doc.set_focus_to(field);
    doc.with_text_input(field, |mut driver| driver.move_to_byte(at));
    doc.resolve(0.0);
    let letter = doc.zero_advance(field);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let (mut caret, mut glyphs) = (None, Vec::new());
    for command in &scene.commands {
        match command {
            RenderCommand::Fill(fill) if fill.shape.bounding_box().width() < 100.0 => {
                let bounds = fill.shape.bounding_box();
                let across = [bounds.x0, bounds.x1].map(|x| (x / letter * 10.0).round() / 10.0);
                caret = Some((rgba(&fill.brush), across[0], across[1], bounds.height()));
            }
            RenderCommand::GlyphRun(run) => glyphs.push((rgba(&run.brush), run.glyphs.len())),
            _ => {}
        }
    }
    (caret.expect("a caret"), glyphs)
}

fn painted(css: &str, at: usize) -> (Caret, Vec<Glyphs>) {
    painted_in("abcd", css, at)
}

#[test]
fn a_block_is_on_the_character_after_the_caret() {
    let ((color, from, to, height), glyphs) = painted("caret-shape: block", 1);
    assert_eq!((color, from, to), ([0, 0, 0, 128], 1.0, 2.0));
    assert!(
        (20.0..30.0).contains(&height),
        "as high as the font: {height}"
    );
    assert_eq!(glyphs, [(BLACK, 4)]);
    let ((_, from, to, _), _) = painted("caret-shape: block", 4);
    assert_eq!((from, to), (4.0, 5.0), "a \"0\" after the last");
}

#[test]
fn an_underscore_is_a_line_under_the_character() {
    let ((color, from, to, height), _) = painted("caret-shape: underscore; caret-color: red", 2);
    assert_eq!((color, from, to, height), (RED, 2.0, 3.0, 1.0));
}

#[test]
fn the_second_colour_is_that_of_the_character_on_a_block() {
    let css = "caret-shape: block; caret-color: red blue";
    let (caret, glyphs) = painted(css, 1);
    assert_eq!(caret.0, RED);
    assert_eq!(glyphs, [(BLACK, 3), (BLUE, 1)]);
    let (_, glyphs) = painted("caret-color: red blue", 1);
    assert_eq!(glyphs, [(BLACK, 4)], "a bar is on none");
}

#[test]
fn a_bar_is_as_it_is_without_a_shape() {
    let (bar, _) = painted("caret-shape: bar", 1);
    let (auto, _) = painted("", 1);
    assert_eq!(bar, auto);
    let (_, x0, x1, height) = bar;
    assert_eq!(x0, 1.0);
    assert!(x1 < 1.2, "a px: {x1} letters");
    let ((.., empty), _) = painted_in("", "", 0);
    assert_eq!(height, empty, "as high as the font, not as the line");
    assert!((20.0..30.0).contains(&height), "{height}");
}

#[test]
fn a_block_of_one_colour_shows_on_a_character_of_a_page() {
    for (css, wanted) in [
        ("", [0, 0, 0, 128]),
        ("caret-color: red", RED),
        ("caret-color: red blue", RED),
    ] {
        let mut doc = support::resolved(&format!(
            "<!DOCTYPE html><style>body {{ margin: 0 }} p {{ margin: 0; font: 20px/60px monospace; \
             color: black; caret-shape: block; {css} }}</style><p id=p>abcd"
        ));
        let element = support::by_id(&doc, "p");
        doc.set_text_caret(Some(acdom::TextCaret {
            element,
            range: (element, 1, 2),
        }));
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
        let fills = scene.commands.iter().filter_map(|command| match command {
            RenderCommand::Fill(fill) if fill.shape.bounding_box().width() < 100.0 => {
                Some(rgba(&fill.brush))
            }
            _ => None,
        });
        assert_eq!(fills.collect::<Vec<_>>(), [wanted], "{css}");
    }
}

/// Where the first glyph and the caret, which is at the end of the text, are in a field 400px wide, in px
fn placed(attributes: &str, css: &str) -> (Option<f64>, f64) {
    let mut doc = support::resolved(&format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} input {{ all: unset; display: block; \
         font: 20px/60px monospace; width: 400px; {css} }}</style><input id=f {attributes}>"
    ));
    let field = support::by_id(&doc, "f");
    doc.set_focus_to(field);
    doc.with_text_input(field, |mut driver| driver.move_to_text_end());
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let (mut text, mut caret) = (None, f64::NAN);
    for command in &scene.commands {
        match command {
            RenderCommand::Fill(fill) if fill.shape.bounding_box().width() < 100.0 => {
                let at = fill
                    .transform
                    .transform_rect_bbox(fill.shape.bounding_box());
                caret = at.x0;
            }
            RenderCommand::GlyphRun(run) => {
                let glyph = kurbo::Point::new(f64::from(run.glyphs[0].x), 0.0);
                text = Some((run.transform * glyph).x);
            }
            _ => {}
        }
    }
    (text, caret)
}

#[test]
fn the_text_of_a_field_is_where_its_alignment_and_its_indent_have_it() {
    let (text, end) = placed("value=abcd", "");
    assert_eq!(text, Some(0.0));
    let placed_at = |css: &str, from: f64, behind: f64| {
        let (at, caret) = placed("value=abcd", css);
        let at = at.expect("text");
        assert!((at - from).abs() < 1.0, "{css}: {at}, not {from}");
        assert!((caret - at - behind).abs() <= 1.0, "{css}: {caret}");
    };
    let wide = |css: &str, from: f64| placed_at(css, from, end);
    wide("text-align: right", 400.0 - end);
    wide("text-align: end", 400.0 - end);
    wide("text-align: center", 200.0 - end / 2.0);
    wide("text-indent: 30px", 30.0);
    wide("text-indent: 10%; text-align: right", 400.0 - end);
    wide("text-indent: 40px; text-align: center", 220.0 - end / 2.0);
    // (the text goes from left to right, its field from right to left, and so does the caret at its end)
    placed_at("direction: rtl", 400.0 - end, 0.0);
    placed_at("direction: rtl; text-align: left", 0.0, 0.0);
    wide("text-indent: -900px", -900.0);
}

#[test]
fn the_caret_is_in_the_field() {
    for css in ["text-align: right", "direction: rtl", "text-align: end"] {
        assert_eq!(placed("", css), (None, 399.0), "{css}");
    }
    assert_eq!(placed("", "text-align: center"), (None, 200.0));
    let (hint, caret) = placed("placeholder=abcd", "text-align: right");
    assert!(hint.is_some_and(|x| x < 380.0 && x > 300.0), "{hint:?}");
    assert_eq!(caret, 399.0);
}
