//! acrender: the fragment cache keeps up with how a boundary is painted in its parent's paint
//! order (see `Phase`): in each phase of its stacking context's walk, or whole in one of them (a
//! float, an inline block). A row of a long list (a boundary of its own) that becomes a float or
//! an inline block, or stops being one, while its list keeps its size, is painted where the page
//! painted whole paints it.

mod support;

use std::collections::HashSet;

use acde_scene::{RenderCommand, Scene};
use acdom::BaseDocument;
use support::dump::{self, Dumper};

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
    let mut reference = Scene::new();
    acrender::paint_scene_reference(&mut reference, doc, (1.0, 400, 600), true, &none);
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    acrender::paint_scene_cached(
        &mut scene,
        &mut pieces,
        doc,
        (1.0, 400, 600),
        cache,
        true,
        &none,
    );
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

#[test]
fn a_list_row_that_becomes_a_float_or_an_inline_block_is_painted_where_it_now_paints() {
    let rows: String = (0..20)
        .map(|i| format!("<div id=r{i} class=r>row {i} <span>text</span></div>"))
        .collect();
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px sans-serif }} \
         #list {{ height: 500px; width: 300px }} .r {{ height: 20px; background: rgb(230, 230, 250) }} \
         #r19 {{ width: 100px }}</style><div id=list>{rows}</div>\
         <div style='margin-top: -30px; height: 40px; background: rgb(0, 128, 255)'>over</div>"
    );
    let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    check(&mut doc, &mut cache, "first");
    check(&mut doc, &mut cache, "reused");
    let row = support::by_id(&doc, "r19");
    for (property, value) in [
        ("float", "left"),
        ("float", "none"),
        ("display", "inline-block"),
        ("display", "block"),
    ] {
        doc.mutate().set_style_property(row, property, value);
        doc.resolve(0.0);
        check(&mut doc, &mut cache, &format!("{property}: {value}"));
    }
}
