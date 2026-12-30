mod support;

use acde_scene::{RenderCommand, Scene};
use kurbo::{Point, Shape};

/// Where the marker and the text of an item in `html` are drawn (device px), from the left: the first
/// glyph of a text, the top left of a shape
fn drawn(html: &str) -> Vec<(f64, f64)> {
    let mut doc = support::resolved(html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let mut runs: Vec<(f64, f64)> = scene
        .commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::GlyphRun(run) => {
                let glyph = run.glyphs.first()?;
                let at = run.transform * Point::new(glyph.x as f64, glyph.y as f64);
                Some((at.x, at.y))
            }
            RenderCommand::Fill(fill) => {
                let at = (fill.transform * fill.shape.clone())
                    .bounding_box()
                    .origin();
                (at != Point::ZERO).then_some((at.x, at.y))
            }
            _ => None,
        })
        .collect();
    runs.sort_by(|a, b| a.0.total_cmp(&b.0));
    runs
}

/// Chrome 159 draws the outside marker of an empty list item on the baseline of a line of the
/// item's own font and line height at the top of its content box, where the first line of text
/// would put it: an empty `<li>` and one holding `x` have their squares at the same height, and a
/// block in the item that starts lower takes the marker with it
#[test]
fn an_outside_marker_is_on_the_items_first_line() {
    for kind in ["square", "decimal"] {
        let page = |text: &str| {
            format!(
                "<style>body {{ margin: 0; font: 32px/40px monospace }} \
                 ul {{ margin: 0; padding-left: 80px; list-style-type: {kind} }}</style>\
                 <ul><li>{text}</li></ul>"
            )
        };
        let (empty, text) = (drawn(&page("")), drawn(&page("x")));
        assert_eq!(empty.len(), 1, "the marker alone: {empty:?}");
        assert_eq!(text.len(), 2, "the marker and the text: {text:?}");
        assert_eq!(empty[0], text[0], "the marker of the empty item");
        let lower = drawn(&page("<p style='margin: 0; padding-top: 7px'>x"));
        assert_eq!(lower[0], (text[0].0, text[0].1 + 7.0));
    }
}

/// A marker that reaches higher above the baseline than the text takes the text down with it: with
/// a 30px `::marker` in 10px/20px Go Mono the text is 7px lower and the item 27px high (Chrome 159
/// with Arial: 7 and 27)
#[test]
fn a_tall_marker_takes_the_text_down() {
    let page = |size: &str| {
        format!(
            "<style>body {{ margin: 0; font: 10px/20px monospace; -webkit-font-smoothing: antialiased }} \
             ul {{ margin: 0; padding-left: 80px; list-style-type: decimal }} \
             ::marker {{ font-size: {size} }}</style><ul><li><p id=p style='margin: 0'>x</p></li></ul>"
        )
    };
    let (small, large) = (drawn(&page("10px")), drawn(&page("30px")));
    assert_eq!(small[0].1, small[1].1);
    assert_eq!(large[0].1, large[1].1);
    assert_eq!(large[1].1 - small[1].1, 7.0);
}

/// The triangle of a disclosure points along the line where it is closed and to where the blocks go where it
/// is open, 0.4em before the text
#[cfg(feature = "writing-mode")]
#[test]
fn the_triangle_of_a_disclosure_turns_with_its_line() {
    // (its corners from the middle of its box)
    let pointing = |style: &str, open: &str| {
        let mut doc = support::resolved(&format!(
            "<style>body {{ margin: 0; font: 100px monospace; {style} }}</style>\
             <details {open}><summary>x</summary></details>"
        ));
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
        let triangle = scene.commands.iter().find_map(|c| match c {
            RenderCommand::Fill(fill) => {
                let path = fill.transform * fill.shape.to_path(0.1);
                (path.elements().len() == 4).then_some(path)
            }
            _ => None,
        });
        let path = triangle.expect("a triangle");
        let tip = match path.elements()[1] {
            kurbo::PathEl::LineTo(tip) => tip,
            other => panic!("{other:?}"),
        };
        let away = tip - path.bounding_box().center();
        match away.x.abs() > away.y.abs() {
            true if away.x > 0.0 => "right",
            true => "left",
            false if away.y > 0.0 => "down",
            false => "up",
        }
    };
    for (style, closed, open) in [
        ("", "right", "down"),
        ("direction: rtl", "left", "down"),
        ("writing-mode: vertical-rl", "down", "left"),
        ("writing-mode: vertical-lr", "down", "right"),
        ("writing-mode: vertical-rl; direction: rtl", "up", "left"),
        ("writing-mode: sideways-lr", "up", "right"),
    ] {
        assert_eq!(pointing(style, ""), closed, "{style}");
        assert_eq!(pointing(style, "open"), open, "{style} open");
    }
    let drawn =
        drawn("<style>body { margin: 0; font: 100px monospace }</style><details><summary>x");
    let gap = drawn[1].0 - drawn[0].0;
    assert!((gap - 106.0).abs() < 0.1, "{drawn:?}");
}
