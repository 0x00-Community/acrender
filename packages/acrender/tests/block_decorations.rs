//! acrender: `text-decoration` of a block is drawn under the text of the blocks in it, and only under
//! text. What is expected was measured in Chrome 159
mod support;

use acdom::maps::HashSet;

use acde_scene::{RenderCommand, Scene};
use acdom::BaseDocument;
use kurbo::Shape as _;

const STYLE: &str = "<!DOCTYPE html><style>body { margin: 0; font: 20px/30px sans-serif } \
    p, div, ul { margin: 0; padding: 0 } i { font: inherit } \
    .u { text-decoration: underline; text-decoration-skip-ink: none }</style>";

/// The lines that are drawn: where each starts and ends, and in which row of 30 px
fn lines(scene: &Scene) -> Vec<(i32, i32, i32)> {
    let mut found: Vec<_> = (scene.commands.iter())
        .filter_map(|command| match command {
            RenderCommand::Stroke(stroke) => {
                let line = (stroke.transform * stroke.shape.to_path(0.1)).bounding_box();
                let row = (line.y0 / 30.0).floor() as i32;
                Some((line.x0.round() as i32, line.x1.round() as i32, row))
            }
            _ => None,
        })
        .collect();
    found.sort_by_key(|&(x0, _, row)| (row, x0));
    found
}

fn painted(doc: &mut BaseDocument) -> Scene {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 800, 600, 0, 0);
    scene
}

/// The rows of lines with a line under them
fn rows(html: &str) -> Vec<i32> {
    let mut doc = support::resolved(&format!("{STYLE}{html}"));
    let lines = lines(&painted(&mut doc));
    lines.into_iter().map(|(_, _, row)| row).collect()
}

#[test]
fn the_lines_of_a_block_go_on_in_the_blocks_in_it() {
    for (html, wanted) in [
        (
            "<div class=u><p>one</p><div><p>two</p></div>three</div>",
            &[0, 1, 2][..],
        ),
        ("<ul class=u><li>one</li><li>two</li></ul>", &[0, 1]),
        ("<div class=u style='display: flex'><p>one</p></div>", &[0]),
        (
            "<div class=u><table cellspacing=0 cellpadding=0><tr><td>one</table></div>",
            &[0],
        ),
        ("<i class=u>a<p>one</p>b</i>", &[0, 1, 2]),
        (
            "<div class=u><p style='text-decoration: none'>one</p></div>",
            &[0],
        ),
        // one of its own and that of the block around
        ("<div class=u><p class=u>one</p></div>", &[0, 0]),
    ] {
        assert_eq!(rows(html), wanted, "{html}");
    }
}

#[test]
fn a_box_that_is_not_in_the_flow_or_one_in_a_line_has_none_of_them() {
    for style in [
        "float: left",
        "position: absolute",
        "display: inline-block",
        "display: inline-flex",
        "display: inline-table",
    ] {
        let html = format!("<div class=u><div style='{style}'><p>one</p></div></div>");
        assert!(rows(&html).is_empty(), "{style}");
    }
}

/// No line is under the padding of an element in a line, an image or an inline block
#[test]
fn only_text_has_a_line_under_it() {
    for between in [
        "<i style='padding: 0 20px'>b</i>",
        "<canvas style='width: 20px; height: 5px'></canvas>b",
        "<b style='display: inline-block; width: 20px; height: 5px'></b>b",
    ] {
        let html = format!("{STYLE}<div class=u>a{between}c</div>");
        let mut doc = support::resolved(&html);
        let lines = lines(&painted(&mut doc));
        let gaps = lines.windows(2).map(|pair| pair[1].0 - pair[0].1);
        let gaps: Vec<_> = gaps.collect();
        assert!(!gaps.is_empty(), "{between}: {lines:?}");
        assert!(
            gaps.iter().all(|gap| (19..=21).contains(gap)),
            "{between}: {lines:?}"
        );
    }
}

/// What is kept of a paragraph is painted again when the lines of a block around it are others
#[test]
fn a_change_of_the_lines_paints_the_text_in_the_blocks_again() {
    let paragraphs: String = (0..30)
        .map(|i| format!("<p>row {i} <i>text</i></p>"))
        .collect();
    let html = format!("{STYLE}<div id=d><div>{paragraphs}</div></div>");
    let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    let mut shown = |doc: &mut BaseDocument| {
        let (mut scene, mut pieces) = (Scene::new(), Vec::new());
        let none = HashSet::default();
        let size = (1.0, 400, 600);
        acrender::paint_scene_cached(&mut scene, &mut pieces, doc, size, &mut cache, true, &none);
        let in_pieces = pieces
            .iter()
            .flat_map(|piece| &piece.commands[piece.range.clone()]);
        let mut colors: Vec<_> = (scene.commands.iter().chain(in_pieces))
            .filter_map(|command| match command {
                RenderCommand::Stroke(stroke) => Some(format!("{:?}", stroke.brush)),
                _ => None,
            })
            .collect();
        let count = colors.len();
        colors.dedup();
        (count, colors.len())
    };
    assert_eq!(shown(&mut doc), (0, 0));
    let block = support::by_id(&doc, "d");
    let mut set = |doc: &mut BaseDocument, value| {
        let property = "text-decoration";
        doc.mutate().set_style_property(block, property, value);
        doc.resolve(0.0);
        shown(doc)
    };
    let (many, colors) = set(&mut doc, "underline red");
    assert!(many >= 20 && colors == 1, "{many} {colors}");
    assert_eq!(set(&mut doc, "underline blue"), (many, 1));
    assert_eq!(set(&mut doc, "none"), (0, 0));
}

/// One line goes on under what `vertical-align` moves by a part of a pixel, wherever the block starts
#[test]
fn a_line_is_one_under_what_is_moved_by_a_part_of_a_pixel() {
    for top in [0.0, 0.3, 0.5, 0.7] {
        for (around, inside) in [("", "class=u"), ("class=u", "")] {
            let html = format!(
                "<div {around} style='padding-top: {top}px'>\
                 <i {inside}>x<b style='vertical-align: 5.25px'>y</b>z</i></div>"
            );
            assert_eq!(rows(&html).len(), 1, "{html}");
        }
    }
}
