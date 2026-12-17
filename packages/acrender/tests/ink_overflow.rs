//! acrender: effect layers are bounded by ink overflow (acdom `layout::ink`): the area a box or
//! span and what it holds may paint, its shadows, outlines and text ink included, as Chrome
//! bounds a paint layer, rather than by its border box or its lines. A change to a shadow or an
//! outline, which needs no layout, moves that bound in the cached frame as in the page painted
//! whole.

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

/// The cached frame, checked against the page painted whole; the reference frame's commands
fn check(
    doc: &mut BaseDocument,
    cache: &mut acrender::PaintCache,
    what: &str,
) -> Vec<RenderCommand> {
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
    reference.commands
}

/// The page bounds of the clip of the first layer at half opacity
fn half_layer(list: &[RenderCommand]) -> kurbo::Rect {
    use kurbo::Shape as _;
    list.iter()
        .find_map(|c| match c {
            RenderCommand::PushLayer(l) if l.alpha == 0.5 => {
                Some(l.transform.transform_rect_bbox(l.clip.bounding_box()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("no layer at half opacity: {list:?}"))
}

/// Whether the layer (second) grew as it should from the one without the change (first)
type Grown = fn(kurbo::Rect, kurbo::Rect) -> bool;

/// A text shadow or an outline given to an element in a span with opacity, in a row of a long list
/// (rows are boundaries of the fragment cache), grows the span's layer in the cached frame as in
/// the page painted whole: down past the shadow, out past the outline, and back when removed
#[test]
fn a_shadow_or_outline_inside_an_opacity_span_grows_its_layer_in_the_cached_frame() {
    let rows: String = (0..20)
        .map(|i| format!("<div class=r>row {i}</div>"))
        .collect();
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px monospace }} .r {{ height: 20px }}</style>\
         {rows}<div style='padding-top: 10px'><span style='opacity: 0.5'>aa <b id=b>bb</b></span></div>"
    );
    let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    let plain = half_layer(&check(&mut doc, &mut cache, "first"));
    check(&mut doc, &mut cache, "reused");
    let b = support::by_id(&doc, "b");
    let steps: [(&str, &str, Grown); 4] = [
        ("text-shadow", "0 60px 0 red", |p, l| l.y1 >= p.y1 + 50.0),
        ("text-shadow", "none", |p, l| l == p),
        ("outline", "4px solid red", |p, l| {
            l.y0 <= p.y0 - 4.0 && l.y1 >= p.y1 + 4.0
        }),
        ("outline", "none", |p, l| l == p),
    ];
    for (property, value, grown) in steps {
        doc.mutate().set_style_property(b, property, value);
        doc.resolve(0.0);
        let layer = half_layer(&check(
            &mut doc,
            &mut cache,
            &format!("{property}: {value}"),
        ));
        assert!(
            grown(plain, layer),
            "{property}: {value}: the layer {layer:?} (without it {plain:?})"
        );
    }
}

/// Where the layers at half opacity of a frame clip, in scene order
fn half_layers(list: &[RenderCommand]) -> Vec<kurbo::Rect> {
    use kurbo::Shape as _;
    list.iter()
        .filter_map(|c| match c {
            RenderCommand::PushLayer(l) if l.alpha == 0.5 => {
                Some(l.transform.transform_rect_bbox(l.clip.bounding_box()))
            }
            _ => None,
        })
        .collect()
}

/// The opacity group of a span grows with the ink of a box in it that records a fragment of its
/// own (a positioned inline block), in the cached frame as in the page painted whole
#[test]
fn an_opacity_spans_layer_grows_with_the_ink_of_a_fragment_in_it() {
    let html = "<style>body { margin: 0; font: 16px/20px monospace }</style>\
         <div style='padding-top: 20px'><span style='opacity: 0.5'>aa \
         <span id=ib style='display: inline-block; position: relative; z-index: 0'>bb</span>\
         </span></div>";
    let mut doc = support::load(html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    let before = half_layers(&check(&mut doc, &mut cache, "first"));
    check(&mut doc, &mut cache, "reused");
    let ib = support::by_id(&doc, "ib");
    doc.mutate()
        .set_style_property(ib, "box-shadow", "0 70px rgb(255, 0, 0)");
    doc.resolve(0.0);
    let after = half_layers(&check(&mut doc, &mut cache, "shadow"));
    assert_eq!(before.len(), 1, "{before:?}");
    assert!(
        after[0].y1 >= before[0].y1 + 40.0,
        "the span's layer {:?} (before {:?})",
        after[0],
        before[0]
    );
}
