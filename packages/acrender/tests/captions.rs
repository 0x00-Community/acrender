//! acrender: the captions of a table, laid out above and below its grid in one box with it (CSS2
//! §17.4), and painted outside its background and border
#[path = "support/mod.rs"]
mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::BaseDocument;
use kurbo::{Rect, Shape as _};

const STYLE: &str = "body { margin: 0; width: 200px; font: 0/20px monospace } \
                     i { display: inline-block; width: 60px; height: 10px; vertical-align: top } \
                     b { display: inline-block; width: 90px; height: 30px } \
                     table { border-spacing: 0 } td { padding: 0 }";

fn page(body: &str) -> BaseDocument {
    support::resolved(&format!("<!DOCTYPE html><style>{STYLE}</style>{body}"))
}

/// The border boxes of the elements of class `r`: x, y, width and height
fn boxes(doc: &BaseDocument) -> Vec<[f32; 4]> {
    let found = doc.query_selector_all(".r").unwrap();
    let of = |id: &acdom::NodeId| {
        let node = doc.get_node(*id).unwrap();
        let at = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        [at.x, at.y, size.width, size.height]
    };
    found.iter().map(of).collect()
}

/// What Chrome 159 gives
#[test]
fn a_table_is_as_large_as_its_grid_and_captions() {
    let cases: &[(&str, &str, &[[f32; 4]])] = &[
        (
            "above the grid",
            "<table class=r><caption class=r><i></i></caption><tr><td class=r><b></b></table>",
            &[
                [0.0, 0.0, 90.0, 60.0],
                [0.0, 0.0, 90.0, 20.0],
                [0.0, 20.0, 90.0, 40.0],
            ],
        ),
        (
            "below it",
            "<table class=r><caption class=r style='caption-side:bottom'><i></i></caption><tr><td class=r><b></b></table>",
            &[
                [0.0, 0.0, 90.0, 60.0],
                [0.0, 40.0, 90.0, 20.0],
                [0.0, 0.0, 90.0, 40.0],
            ],
        ),
        (
            "both, with margins",
            "<table class=r><caption class=r style='margin:3px 0 7px'><i></i></caption><caption class=r align=bottom style='margin-top:4px'><i></i></caption><tr><td class=r><b></b></table>",
            &[
                [0.0, 0.0, 90.0, 94.0],
                [0.0, 3.0, 90.0, 20.0],
                [0.0, 74.0, 90.0, 20.0],
                [0.0, 30.0, 90.0, 40.0],
            ],
        ),
        (
            "a caption wider than the grid",
            "<table class=r><caption class=r style='padding:0 20px'><i></i></caption><tr><td class=r><b style='width:20px'></b></table>",
            &[
                [0.0, 0.0, 100.0, 60.0],
                [0.0, 0.0, 100.0, 20.0],
                [0.0, 20.0, 100.0, 40.0],
            ],
        ),
        (
            "one that wraps in the width of the grid",
            "<table class=r><caption class=r><i></i> <i></i></caption><tr><td class=r><b style='width:70px'></b></table>",
            &[
                [0.0, 0.0, 70.0, 80.0],
                [0.0, 0.0, 70.0, 40.0],
                [0.0, 40.0, 70.0, 40.0],
            ],
        ),
        (
            "a width",
            "<table class=r style='width:150px'><caption class=r><i></i></caption><tr><td class=r><b></b></table>",
            &[
                [0.0, 0.0, 150.0, 60.0],
                [0.0, 0.0, 150.0, 20.0],
                [0.0, 20.0, 150.0, 40.0],
            ],
        ),
        (
            "a height, of the grid alone",
            "<table class=r style='height:80px'><caption class=r><i></i></caption><tr><td class=r><b></b></table>",
            &[
                [0.0, 0.0, 90.0, 100.0],
                [0.0, 0.0, 90.0, 20.0],
                [0.0, 20.0, 90.0, 80.0],
            ],
        ),
        (
            "after the rows in the document",
            "<table class=r><tr><td class=r><b></b><caption class=r><i></i></caption></table>",
            &[
                [0.0, 0.0, 90.0, 60.0],
                [0.0, 20.0, 90.0, 40.0],
                [0.0, 0.0, 90.0, 20.0],
            ],
        ),
        (
            "a flex item",
            "<div style='display:flex'><table class=r style='width:10px'><caption class=r><i></i></caption><tr><td class=r><b></b></table><b class=r></b></div>",
            &[
                [0.0, 0.0, 90.0, 60.0],
                [0.0, 0.0, 90.0, 20.0],
                [0.0, 20.0, 90.0, 40.0],
                [90.0, 0.0, 90.0, 30.0],
            ],
        ),
        (
            "an item in a column",
            "<div style='display:flex;flex-direction:column;height:20px'><table class=r><caption class=r><i></i></caption><tr><td class=r><b></b></table><b class=r></b></div>",
            &[
                [0.0, 0.0, 200.0, 60.0],
                [0.0, 0.0, 200.0, 20.0],
                [0.0, 20.0, 200.0, 40.0],
                [0.0, 60.0, 90.0, 0.0],
            ],
        ),
        (
            "a positioned table",
            "<table class=r style='position:absolute;width:10px;height:5px'><caption class=r><i></i></caption><tr><td class=r><b></b></table>",
            &[
                [0.0, 0.0, 90.0, 60.0],
                [0.0, 0.0, 90.0, 20.0],
                [0.0, 20.0, 90.0, 40.0],
            ],
        ),
        (
            "an inline table",
            "<div class=r><b class=r></b><table class=r style='display:inline-table'><caption class=r><i></i></caption><tr><td class=r><b></b></table></div>",
            &[
                [0.0, 0.0, 200.0, 70.0],
                [0.0, 30.0, 90.0, 30.0],
                [90.0, 0.0, 90.0, 60.0],
                [90.0, 0.0, 90.0, 20.0],
                [90.0, 20.0, 90.0, 40.0],
            ],
        ),
    ];
    for (name, body, expected) in cases {
        assert_eq!(boxes(&page(body)), *expected, "{name}");
    }
}

#[test]
fn a_caption_that_changes_moves_the_grid() {
    let mut doc = page(
        "<table class=r><caption class=r id=caption><i></i></caption>\
         <tr><td class=r><b></b></table>",
    );
    let caption = support::by_id(&doc, "caption");
    for (style, height, below) in [
        ("line-height: 50px", 50.0, 0.0),
        ("caption-side: bottom", 20.0, 40.0),
        ("display: none", 0.0, 0.0),
        ("", 20.0, 0.0),
    ] {
        let name = acdom::QualName::new(None, acdom::ns!(), acdom::local_name!("style"));
        doc.mutate().set_attribute(caption, name, style);
        doc.resolve(0.0);
        let found = boxes(&doc);
        assert_eq!(found[0][3], 40.0 + height, "table: {style}");
        assert_eq!(
            found[2][1],
            if below > 0.0 { 0.0 } else { height },
            "cell: {style}"
        );
        if height > 0.0 {
            assert_eq!(
                (found[1][1], found[1][3]),
                (below, height),
                "caption: {style}"
            );
        }
    }
}

/// The bounding box of all that is filled or stroked with `color`
fn painted(scene: &Scene, color: [f32; 4]) -> Rect {
    let is_of_color =
        |brush: &Paint| matches!(brush, Paint::Solid(solid) if solid.components == color);
    let pieces = scene.commands.iter().filter_map(|command| match command {
        RenderCommand::Fill(fill) if is_of_color(&fill.brush) => {
            Some((fill.transform * fill.shape.to_path(0.1)).bounding_box())
        }
        RenderCommand::Stroke(line) if is_of_color(&line.brush) => {
            let path = line.transform * line.shape.to_path(0.1);
            let half = line.style.width / 2.0;
            Some(path.bounding_box().inflate(half, half))
        }
        _ => None,
    });
    pieces
        .reduce(|a, b| a.union(b))
        .unwrap_or_else(|| panic!("nothing in {color:?}"))
}

#[test]
fn the_background_and_border_go_around_the_grid_alone() {
    let mut doc = page(
        "<table style='background:#0000ff;border:5px solid #ff0000'>\
         <caption style='background:#00ff00'><i></i></caption>\
         <caption align=bottom style='background:#00ffff'><i></i></caption>\
         <tr><td><b></b></table>",
    );
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let grid = Rect::new(0.0, 20.0, 100.0, 70.0);
    assert_eq!(painted(&scene, [1.0, 0.0, 0.0, 1.0]), grid);
    assert!(grid.contains_rect(painted(&scene, [0.0, 0.0, 1.0, 1.0])));
    let above = Rect::new(0.0, 0.0, 100.0, 20.0);
    assert_eq!(painted(&scene, [0.0, 1.0, 0.0, 1.0]), above);
    let below = Rect::new(0.0, 70.0, 100.0, 90.0);
    assert_eq!(painted(&scene, [0.0, 1.0, 1.0, 1.0]), below);
}
