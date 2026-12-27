//! acrender: the rows and row groups of a table paint as Chrome's do: those with an effect as a
//! layer with their cells in it, and their backgrounds, shadows and outlines placed by their box.

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::collections::HashSet;

use acde_scene::{RenderCommand, Scene};
use acdom::BaseDocument;
use support::dump::{self, Dumper};

const WHITE: [u8; 3] = [255; 3];
const GREEN: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// The colours of the `points` of a table of two rows of two 20px cells, 10px apart, whose rows
/// are at 10px and 40px, with `style`
fn colours(style: &str, points: &[(usize, usize)]) -> Vec<[u8; 3]> {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} table {{ border-spacing: 10px }} \
         td {{ width: 20px; height: 20px; padding: 0 }} caption {{ height: 10px; background: #00f }} \
         {style}</style><table><colgroup id=g><col><col></colgroup><tbody id=b>\
         <tr id=r><td><td></tr><tr id=s><td><td></tr></tbody></table>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let shot = raster::rasterize(&scene, (100, 100)).on_white();
    let at = |&(x, y): &(usize, usize)| {
        let at = (y * 100 + x) * 4;
        [shot.rgba[at], shot.rgba[at + 1], shot.rgba[at + 2]]
    };
    points.iter().map(at).collect()
}

/// In the first cell, between the cells of the first row, in the second one, and in the second row
const POINTS: [(usize, usize); 4] = [(20, 20), (35, 20), (50, 20), (20, 50)];

#[test]
fn a_row_with_an_effect_is_a_layer_with_its_cells() {
    let faded = colours("#r { opacity: .5; background: #0f0 }", &POINTS);
    assert!(faded[0][0].abs_diff(128) < 3 && faded[0][1] == 255);
    assert_eq!(faded[1..], [WHITE, faded[0], WHITE]);
    let own = colours("#r { opacity: .5 } td { background: #0f0 }", &POINTS);
    assert_eq!(own, [faded[0], WHITE, faded[0], GREEN]);

    let moved = "#r { transform: translateY(30px); background: #0f0 }";
    assert_eq!(colours(moved, &POINTS), [WHITE, WHITE, WHITE, GREEN]);
    let cut = "#r { clip-path: inset(0 30px 0 0); background: #0f0 }";
    assert_eq!(colours(cut, &POINTS), [GREEN, WHITE, WHITE, WHITE]);
    let inverted = "#b { filter: invert(1) } #r { background: #ff0 } #s { background: #f0f }";
    assert_eq!(colours(inverted, &POINTS), [BLUE, WHITE, BLUE, GREEN]);
    // a row in a group that is one, each a layer
    let both = "#b { transform: translateX(30px) } #r { transform: translateY(30px) } \
                #r td { background: #0f0 }";
    let at = [(20, 20), (50, 20), (50, 50), (80, 50), (20, 50)];
    assert_eq!(colours(both, &at), [WHITE, WHITE, GREEN, GREEN, WHITE]);
}

#[test]
fn images_shadows_and_outlines_are_of_the_box_of_a_row_or_column() {
    let halves = "linear-gradient(90deg, #0f0 50%, #00f 50%)";
    for (part, second_row) in [("#r", WHITE), ("#b", GREEN), ("#g", GREEN)] {
        let shown = colours(&format!("{part} {{ background: {halves} }}"), &POINTS);
        assert_eq!(shown, [GREEN, WHITE, BLUE, second_row], "{part}");
        // the same as a layer
        let style = format!("{part} {{ background: {halves}; will-change: transform }}");
        assert_eq!(colours(&style, &POINTS), shown, "{part}");
    }
    let shown = colours(
        &format!("col {{ background: {halves} }}"),
        &[(15, 20), (25, 50)],
    );
    assert_eq!(shown, [GREEN, BLUE]);

    let at = [(7, 20), (20, 7), (35, 20), (20, 33), (20, 20)];
    let shadow = "#r { box-shadow: 0 0 0 5px #0f0 }";
    assert_eq!(colours(shadow, &at), [GREEN, GREEN, WHITE, GREEN, WHITE]);
    let inset = "#r { box-shadow: inset 0 0 0 5px #0f0; border-radius: 10px }";
    let inside = [(12, 12), (35, 12), (35, 20)];
    assert_eq!(colours(inset, &inside), [GREEN, GREEN, WHITE]);
    let outline = "#r { outline: 5px solid #0f0 } td { background: #00f }";
    assert_eq!(colours(outline, &at), [GREEN, GREEN, WHITE, GREEN, BLUE]);
}

#[test]
fn a_table_does_not_clip_its_caption() {
    let html = |style: &str| {
        format!(
            "<!DOCTYPE html><style>body {{ margin: 0 }} table {{ border-spacing: 0; {style} }} \
             td {{ width: 40px; height: 20px; padding: 0 }} td i {{ display: block; width: 90px; \
             height: 20px; margin-right: -50px; background: #0f0 }} \
             caption {{ height: 20px; background: #00f }}</style>\
             <table><caption></caption><tr><td><i></i></td></tr></table>"
        )
    };
    for (style, past) in [
        ("", GREEN),
        ("overflow: hidden", WHITE),
        ("overflow: clip", WHITE),
        ("overflow: hidden; position: relative; z-index: 1", WHITE),
    ] {
        let mut doc = support::resolved(&html(style));
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 50, 0, 0);
        let shot = raster::rasterize(&scene, (100, 50)).on_white();
        let at = |x: usize, y: usize| shot.rgba[(y * 100 + x) * 4..][..3].to_vec();
        assert_eq!(
            [at(20, 10), at(20, 30), at(70, 30)],
            [BLUE, GREEN, past],
            "{style}"
        );
    }
}

fn flatten(scene: &Scene, pieces: &[acrender::Piece]) -> Vec<RenderCommand> {
    let mut out = scene.commands.clone();
    for piece in pieces {
        for command in &piece.commands[piece.range.clone()] {
            out.push(acrender::placed(command.clone(), piece.transform));
        }
    }
    out
}

/// The cached frame, checked against the page painted whole
fn check(doc: &mut BaseDocument, cache: &mut acrender::PaintCache, what: &str) {
    let none = HashSet::new();
    let size = (1.0, 200, 200);
    let mut reference = Scene::new();
    acrender::paint_scene_reference(&mut reference, doc, size, true, &none);
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    acrender::paint_scene_cached(&mut scene, &mut pieces, doc, size, cache, true, &none);
    let mut dumper = Dumper::default();
    let want = dumper.commands(&reference.commands);
    let got = dumper.commands(&flatten(&scene, &pieces));
    assert_eq!(want.len(), got.len(), "{what}: commands");
    for (i, (w, g)) in want.iter().zip(&got).enumerate() {
        assert!(
            dump::same_within(w, g, 1e-6),
            "{what}: differs at {i}:\n  reference {w}\n  cached    {g}"
        );
    }
}

/// What a table paints of its columns, rows and groups follows every change of them and their
/// cells, in or out of a layer
#[test]
fn the_fragments_of_a_table_follow_its_parts() {
    let rows: String = (0..12)
        .map(|i| format!("<tr id=r{i}><td id=c{i}>ab<td id=d{i}>cd</tr>"))
        .collect();
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px sans-serif }} \
         #w {{ height: 150px; overflow: auto }} thead {{ position: sticky; top: 0 }} \
         td {{ width: 40px }} #h {{ background: #ccc }}</style><div id=w>\
         <table id=t><colgroup id=g><col id=k><col></colgroup><thead id=q><tr id=h><td id=e>ab<td>cd\
         </thead><tbody id=b>{rows}</tbody></table></div>"
    );
    let mut doc = support::load(&html, support::config(200, 200, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    check(&mut doc, &mut cache, "first");
    let changes = [
        ("r1", "background", "red"),
        ("r1", "opacity", "0.5"),
        ("r1", "background", "linear-gradient(red, blue)"),
        ("c1", "background", "green"),
        ("c1", "height", "30px"),
        ("d1", "opacity", "0.5"),
        ("b", "transform", "translateX(5px)"),
        ("r2", "background", "blue"),
        ("r2", "outline", "2px solid lime"),
        ("r1", "opacity", "1"),
        ("k", "background", "linear-gradient(red, blue)"),
        ("g", "background", "yellow"),
        ("b", "box-shadow", "0 0 3px red"),
        ("b", "transform", "none"),
        ("b", "box-shadow", "none"),
        ("h", "background", "orange"),
        ("e", "background", "purple"),
        ("e", "height", "25px"),
        ("r3", "position", "relative"),
        ("r3", "background", "silver"),
        ("r3", "visibility", "collapse"),
        ("t", "border-collapse", "collapse"),
        ("c4", "border", "4px solid red"),
        ("q", "position", "static"),
    ];
    for (id, property, value) in changes {
        let node = support::by_id(&doc, id);
        doc.mutate().set_style_property(node, property, value);
        doc.resolve(0.0);
        let what = format!("#{id} {{ {property}: {value} }}");
        check(&mut doc, &mut cache, &what);
        let scroller = support::by_id(&doc, "w");
        for y in [17.0, 40.0, 0.0] {
            doc.scroll_to(scroller, 0.0, y, acdom::ScrollBehavior::Instant);
            doc.resolve(0.0);
            check(&mut doc, &mut cache, &format!("{what} at {y}"));
        }
    }
}
