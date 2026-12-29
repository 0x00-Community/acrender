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

fn paint(html: &str) -> Vec<RenderCommand> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene.commands
}

/// The commands from the first layer `first` picks to its pop
fn layer_range(
    list: &[RenderCommand],
    first: impl Fn(&RenderCommand) -> bool,
) -> std::ops::Range<usize> {
    let push = list
        .iter()
        .position(first)
        .unwrap_or_else(|| panic!("no such layer: {list:?}"));
    let mut depth = 0;
    let len = list[push..]
        .iter()
        .position(|command| {
            match command {
                RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) => depth += 1,
                RenderCommand::PopLayer => depth -= 1,
                _ => {}
            }
            depth == 0
        })
        .expect("the layer is closed");
    push..push + len
}

/// The fills and strokes of solid `rgb`: their index and page bounds
fn painted(list: &[RenderCommand], rgb: [u8; 3]) -> Vec<(usize, kurbo::Rect)> {
    use acde_scene::Paint;
    use kurbo::Shape as _;
    let solid = |paint: &Paint| match paint {
        Paint::Solid(c) => {
            let c = c.to_rgba8();
            [c.r, c.g, c.b] == rgb
        }
        _ => false,
    };
    list.iter()
        .enumerate()
        .filter_map(|(i, command)| match command {
            RenderCommand::Fill(f) if solid(&f.brush) => {
                Some((i, f.transform.transform_rect_bbox(f.shape.bounding_box())))
            }
            RenderCommand::Stroke(s) if solid(&s.brush) => {
                Some((i, s.transform.transform_rect_bbox(s.shape.bounding_box())))
            }
            _ => None,
        })
        .collect()
}

fn half(command: &RenderCommand) -> bool {
    matches!(command, RenderCommand::PushLayer(l) if l.alpha == 0.5)
}

/// Chrome 159 fades what a box with `opacity: 0.5` paints past its border box with it: a child
/// taller than it (red at half strength over y 35..94 for a 20px box at 35 with a 60px child), its
/// outset shadow (y 65..84 at half strength) and its outline (y 21..68). acrender's layer was the
/// border box: the child was cut at y 54 and the shadow, drawn before the layer, was at full
/// strength
#[test]
fn a_boxs_opacity_layer_holds_its_overflow_shadow_and_outline() {
    let rows = [
        "<div class=b><div style='height: 60px; background: rgb(255, 0, 0)'></div></div>",
        "<div class=b style='box-shadow: 0 30px 0 rgb(255, 0, 0)'></div>",
        "<div class=b style='outline: 4px solid rgb(255, 0, 0); outline-offset: 10px'></div>",
    ];
    for row in rows {
        let list = paint(&format!(
            "<style>body {{ margin: 0; padding: 35px 20px }} \
             .b {{ opacity: 0.5; height: 20px; width: 100px }}</style>{row}"
        ));
        let group = layer_range(&list, half);
        let RenderCommand::PushLayer(layer) = &list[group.start] else {
            unreachable!()
        };
        let clip = {
            use kurbo::Shape as _;
            layer
                .transform
                .transform_rect_bbox(layer.clip.bounding_box())
        };
        let red = painted(&list, [255, 0, 0]);
        assert!(!red.is_empty(), "{row}: nothing red painted: {list:?}");
        for (at, bounds) in red {
            assert!(
                group.contains(&at) && clip.union(bounds) == clip,
                "{row}: red {bounds:?} (command {at}) not in the layer {clip:?} ({group:?})"
            );
        }
    }
}

/// Chrome 159 clips a box's outset shadow and outline by its `clip-path` and its `mask` (with
/// `clip-path: inset(0)`, or a mask image over the border box, neither shows); acrender drew both
/// outside them
#[test]
fn a_boxs_clip_path_and_mask_clip_its_shadow_and_outline() {
    for effect in [
        "clip-path: inset(0)",
        "mask-image: linear-gradient(black, black)",
    ] {
        let list = paint(&format!(
            "<style>body {{ margin: 0; padding: 35px 20px }}</style>\
             <div style='height: 20px; width: 100px; {effect}; \
             box-shadow: 0 30px 0 rgb(255, 0, 0); outline: 4px solid rgb(0, 0, 255); \
             outline-offset: 6px'></div>"
        ));
        let clip = layer_range(&list, |c| {
            matches!(
                c,
                RenderCommand::PushClipLayer(_) | RenderCommand::PushLayer(_)
            )
        });
        let (red, blue) = (painted(&list, [255, 0, 0]), painted(&list, [0, 0, 255]));
        assert!(!red.is_empty() && !blue.is_empty(), "{effect}: {list:?}");
        for (at, bounds) in red.into_iter().chain(blue) {
            assert!(
                clip.contains(&at),
                "{effect}: {bounds:?} (command {at}) outside its layer {clip:?}"
            );
        }
    }
}

/// A box laid out again without a change of its own (its container narrower, the viewport
/// smaller), its text wrapping onto more lines, keeps its opacity layer around all of it
#[test]
fn an_opacity_layer_follows_its_box_through_a_relayout_without_damage_of_its_own() {
    let words = "word ".repeat(40);
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
         <div id=w style='width: 380px'><div id=o style='opacity: 0.5'>{words}</div></div>"
    );
    let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    check(&mut doc, &mut cache, "first");
    let o = support::by_id(&doc, "o");
    let bottom = |doc: &BaseDocument| {
        let node = doc.get_node(o).unwrap();
        let at = node.absolute_position(0.0, 0.0);
        (at.y + node.final_layout().size.height) as f64
    };
    let w = support::by_id(&doc, "w");
    doc.mutate().set_style_property(w, "width", "100px");
    doc.resolve(0.0);
    let layer = half_layer(&check(&mut doc, &mut cache, "narrower"));
    assert!(
        layer.y1 >= bottom(&doc),
        "narrower: the layer {layer:?} ends above the box's bottom {}",
        bottom(&doc)
    );
    doc.mutate().set_style_property(w, "width", "auto");
    doc.set_viewport(acdom::traits::shell::Viewport::new(
        120,
        600,
        1.0,
        acdom::traits::shell::ColorScheme::Light,
    ));
    doc.resolve(0.0);
    let layer = half_layer(&check(&mut doc, &mut cache, "smaller viewport"));
    assert!(
        layer.y1 >= bottom(&doc),
        "smaller viewport: the layer {layer:?} ends above the box's bottom {}",
        bottom(&doc)
    );
}

/// The opacity layer of a box grows with the ink of a box in it that records a fragment of its
/// own (a row of a long list), in the cached frame as in the page painted whole
#[test]
fn an_opacity_layer_grows_with_the_ink_of_a_list_row_in_it() {
    let rows: String = (0..20)
        .map(|i| format!("<div id=r{i} class=r>row {i}</div>"))
        .collect();
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px monospace }} .r {{ height: 20px }}</style>\
         <div style='opacity: 0.5'>{rows}</div>"
    );
    let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    check(&mut doc, &mut cache, "first");
    check(&mut doc, &mut cache, "reused");
    let row = support::by_id(&doc, "r19");
    doc.mutate()
        .set_style_property(row, "box-shadow", "0 60px rgb(255, 0, 0)");
    doc.resolve(0.0);
    let after = half_layers(&check(&mut doc, &mut cache, "shadow"));
    assert!(
        after[0].y1 >= 400.0 + 60.0,
        "the block's layer {:?}",
        after[0]
    );
}

/// A box that clips its overflow keeps its effect layer to its own ink (border box, shadows,
/// outline), not the ink of the content it scrolls, as Chrome's ink overflow stops at the clip
#[test]
fn an_opacity_layer_of_a_scroller_keeps_to_the_scroller() {
    let list = paint(
        "<style>body { margin: 0 }</style>\
         <div style='opacity: 0.5; overflow: auto; height: 50px; width: 100px'>\
         <div style='height: 1000px; box-shadow: 0 100px red'></div></div>",
    );
    let layer = half_layers(&list)[0];
    // (and two pixels around it, for its edges)
    assert_eq!(layer, kurbo::Rect::new(-2.0, -2.0, 102.0, 52.0));
}

/// An outline or a box shadow given to a span in a row of a long list (rows are boundaries of the
/// fragment cache), and taken away again, is drawn in the cached frame as in the page painted
/// whole (the outline in the outline phase of the row's stacking context)
#[test]
fn a_spans_outline_and_shadow_come_and_go_in_the_cached_frame() {
    let rows: String = (0..20)
        .map(|i| format!("<div class=r>row {i} <span id=s{i}>text</span></div>"))
        .collect();
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px monospace }} .r {{ height: 20px }}</style>{rows}"
    );
    let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    check(&mut doc, &mut cache, "first");
    let span = support::by_id(&doc, "s7");
    // (the outline is the scene's one stroke)
    for (property, value, strokes) in [
        ("outline", "2px solid rgb(255, 0, 0)", 1),
        ("box-shadow", "0 4px rgb(0, 0, 255)", 1),
        ("outline", "none", 0),
        ("box-shadow", "none", 0),
    ] {
        doc.mutate().set_style_property(span, property, value);
        doc.resolve(0.0);
        let list = check(&mut doc, &mut cache, &format!("{property}: {value}"));
        let drawn = list
            .iter()
            .filter(|c| matches!(c, RenderCommand::Stroke(_)))
            .count();
        assert_eq!(drawn, strokes, "{property}: {value}: {list:?}");
    }
}

/// A box with an opacity that is not the containing block of an absolute child paints it in its
/// layer all the same, however far out it is: directly, under a second such box, spread by a
/// filter of its own, and as it moves, in the cached frame as in the page painted whole
#[test]
fn an_opacity_layer_holds_what_is_positioned_out_of_its_box() {
    let html = "<style>body { margin: 0 } .o { opacity: 0.5; height: 10px }\
         #a { position: absolute; left: 100px; top: 300px; width: 40px; height: 30px;\
              background: lime }</style>\
         <div id=s style='width: 60px; height: 50px; overflow: scroll'>\
         <div style='height: 20px'></div>\
         <div class=o><div class=o><div id=a></div></div></div>\
         <div style='height: 200px'></div></div>";
    let mut doc = support::load(html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut cache = acrender::PaintCache::default();
    let a = support::by_id(&doc, "a");
    let steps: [(&str, &str, kurbo::Rect); 5] = [
        ("top", "300px", kurbo::Rect::new(100.0, 300.0, 140.0, 330.0)),
        ("top", "400px", kurbo::Rect::new(100.0, 400.0, 140.0, 430.0)),
        (
            "box-shadow",
            "0 50px red",
            kurbo::Rect::new(100.0, 400.0, 140.0, 480.0),
        ),
        (
            "transform",
            "translateX(90px)",
            kurbo::Rect::new(190.0, 400.0, 230.0, 480.0),
        ),
        (
            "filter",
            "drop-shadow(60px 0 red)",
            kurbo::Rect::new(190.0, 400.0, 290.0, 480.0),
        ),
    ];
    for (property, value, inks) in steps {
        doc.mutate().set_style_property(a, property, value);
        doc.resolve(0.0);
        let what = format!("{property}: {value}");
        let layers = half_layers(&check(&mut doc, &mut cache, &what));
        assert_eq!(layers.len(), 2, "{what}");
        for layer in layers {
            assert!(
                layer.contains_rect(inks),
                "{what}: {inks:?} in the layer {layer:?}"
            );
        }
        check(&mut doc, &mut cache, "reused");
    }
    let s = support::by_id(&doc, "s");
    doc.scroll_to(s, 0.0, 40.0, acdom::ScrollBehavior::Instant);
    doc.resolve(0.0);
    let inks = kurbo::Rect::new(190.0, 400.0, 290.0, 480.0);
    for layer in half_layers(&check(&mut doc, &mut cache, "scrolled")) {
        assert!(
            layer.contains_rect(inks),
            "scrolled: {inks:?} in the layer {layer:?}"
        );
    }
}
