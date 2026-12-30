//! acrender: the `<foreignObject>`s of an `<svg>` drawn from its DOM
//! are painted among its shapes, in the frame painted whole and in the cached one alike, and an
//! `<svg>` whose content stays in its box takes no clip

#![cfg(feature = "svg")]

mod support;

use acdom::maps::HashSet;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::traits::shell::{ColorScheme, Viewport};
use acdom::{BaseDocument, DocumentConfig};
use support::dump::{self, Dumper};

const PAGE: (f64, u32, u32) = (1.0, 400, 400);

fn page(svg: &str) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
        ..DocumentConfig::default()
    };
    let style =
        "<style>body { margin: 0 } svg { display: block } foreignObject * { height: 20px }</style>";
    let mut doc = support::load(&format!("<!DOCTYPE html>{style}{svg}"), config);
    doc.resolve(0.0);
    doc
}

/// The page painted whole, after checking that the cached frame is the same
fn paint(doc: &mut BaseDocument, cache: &mut acrender::PaintCache) -> Vec<RenderCommand> {
    let none = HashSet::default();
    let mut whole = Scene::new();
    acrender::paint_scene_reference(&mut whole, doc, PAGE, true, &none);
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    acrender::paint_scene_cached(&mut scene, &mut pieces, doc, PAGE, cache, true, &none);
    for piece in &pieces {
        for command in &piece.commands[piece.range.clone()] {
            scene
                .commands
                .push(acrender::placed(command.clone(), piece.transform));
        }
    }
    let mut dumper = Dumper::default();
    let want = dumper.commands(&whole.commands);
    let got = dumper.commands(&scene.commands);
    assert_eq!(want.len(), got.len(), "{want:#?}\n{got:#?}");
    for (w, g) in want.iter().zip(&got) {
        assert!(dump::same_within(w, g, 1e-6), "whole {w}\ncached {g}");
    }
    whole.commands
}

/// What is painted, in order: a letter for a fill of one of the colours used here, brackets round a
/// layer, parentheses round a clip
fn order(commands: &[RenderCommand]) -> String {
    let mut open = Vec::new();
    let mut out = String::new();
    for command in commands {
        match command {
            RenderCommand::PushLayer(_) => {
                open.push(']');
                out.push('[');
            }
            RenderCommand::PushClipLayer(_) => {
                open.push(')');
                out.push('(');
            }
            RenderCommand::PopLayer => out.extend(open.pop()),
            RenderCommand::Fill(fill) => {
                let Paint::Solid(color) = &fill.brush else {
                    continue;
                };
                match color.to_rgba8().to_u8_array() {
                    [255, 0, 0, 255] => out.push('r'),
                    [0, 128, 0, 255] => out.push('g'),
                    [0, 0, 255, 255] => out.push('b'),
                    _ => {}
                }
            }
            _ => {}
        }
    }
    out
}

fn painted(svg: &str) -> String {
    order(&paint(&mut page(svg), &mut acrender::PaintCache::default()))
}

const GREEN: &str = "<div style='background: green'></div>";

#[test]
fn a_foreign_object_is_painted_among_the_shapes() {
    let got = painted(&format!(
        "<svg width=100 height=100><rect width=50 height=50 fill=red />\
         <foreignObject width=50 height=50 style='overflow: visible'>{GREEN}</foreignObject>\
         <rect width=50 height=50 fill=blue /></svg>"
    ));
    assert_eq!(got, "rgb");
}

#[test]
fn the_effects_around_a_foreign_object_are_on_it_once() {
    let got = painted(&format!(
        "<svg width=100 height=100><g opacity=0.5><rect width=50 height=50 fill=red />\
         <foreignObject width=50 height=50 style='overflow: visible; opacity: 0.5'>{GREEN}\
         </foreignObject></g></svg>"
    ));
    assert_eq!(got, "[r[g]]");
}

#[test]
fn copies_of_a_foreign_object_paint_its_box_again() {
    let svg = format!(
        "<svg width=300 height=100><foreignObject id=f width=50 height=50 \
         style='overflow: visible'>{GREEN}</foreignObject>\
         <use href='#f' x=100 /><use href='#f' x=200 /></svg>"
    );
    let commands = paint(&mut page(&svg), &mut acrender::PaintCache::default());
    assert_eq!(order(&commands), "ggg");
    let across = commands.iter().filter_map(|c| match c {
        RenderCommand::Fill(fill) => Some(fill.transform.as_coeffs()[4]),
        _ => None,
    });
    let across: Vec<f64> = across.collect();
    assert_eq!(across[across.len() - 3..], [0.0, 100.0, 200.0]);
}

#[test]
fn a_change_in_a_copied_box_shows_in_every_copy_of_the_cached_frame() {
    let mut doc = page(
        "<svg width=300 height=100><foreignObject id=f width=50 height=50 \
         style='overflow: visible'><div id=d style='background: green'></div></foreignObject>\
         <use href='#f' x=100 /></svg>",
    );
    let mut cache = acrender::PaintCache::default();
    assert_eq!(order(&paint(&mut doc, &mut cache)), "gg");
    let div = doc.get_element_by_id("d").unwrap();
    let style = acdom::qual_name!("style");
    doc.mutate().set_attribute(div, style, "background: blue");
    doc.resolve(0.0);
    assert_eq!(order(&paint(&mut doc, &mut cache)), "bb");
}

#[test]
fn copies_of_copies_of_boxes_come_to_an_end() {
    let mut inner = GREEN.to_owned();
    for level in 0..6 {
        let uses = format!("<use href='#f{level}' />").repeat(40);
        inner = format!(
            "<svg width=50 height=50><foreignObject id=f{level} width=50 height=50>{inner}\
             </foreignObject>{uses}</svg>"
        );
    }
    let mut doc = page(&inner);
    let mut scene = Scene::new();
    acrender::paint_scene_reference(&mut scene, &mut doc, PAGE, true, &HashSet::default());
    assert!(scene.commands.len() < 1 << 22, "{}", scene.commands.len());
}

#[test]
fn an_svg_is_clipped_only_when_something_leaves_it() {
    let rect = |width| {
        painted(&format!(
            "<svg width=100 height=100><rect width={width} height=50 fill=red /></svg>"
        ))
    };
    assert_eq!(rect(100), "r");
    assert_eq!(rect(101), "(r)");
    let round = "<svg width=100 height=100 style='border-radius: 9px'>\
                 <rect width=100 height=50 fill=red /></svg>";
    assert_eq!(painted(round), "(r)");
    let foreign = |height: u32| {
        painted(&format!(
            "<svg width=100 height=100><foreignObject width=50 height=50 style='overflow: visible'>\
             <div style='background: green; height: {height}px'></div></foreignObject></svg>"
        ))
    };
    assert_eq!(foreign(100), "g");
    assert_eq!(foreign(101), "(g)");
}

#[test]
fn a_mask_that_is_not_there_hides_a_css_box_and_no_shape() {
    let mask = "style='mask: url(#none); background: green'";
    let hidden = painted(&format!("<div {mask}>x</div>"));
    assert_eq!(hidden, "[g[[]]]");
    let shown = painted(&format!(
        "<svg width=100 height=100><rect width=9 height=9 fill=red {mask} /></svg>"
    ));
    assert_eq!(shown, "r");
}

#[test]
fn what_is_skipped_masks_nothing_outside() {
    let of = |id: &str, css: &str| {
        painted(&format!(
            "<div style='{css}'><svg width=0 height=0><mask id=m><rect width=99 height=99 fill=white /></mask></svg></div>\
             <div style='mask: url(#{id}); background: green'>x</div>"
        ))
    };
    let hidden = "content-visibility: hidden";
    assert_eq!(of("m", hidden), of("none", hidden));
    assert_ne!(of("m", ""), of("none", ""));
}

/// What a box refers to by a name that nothing has yet is not looked up once only
#[test]
fn a_reference_shows_in_the_cached_frame_once_there_is_something_of_its_name() {
    let rows = |style: &str| -> String {
        (0..20)
            .map(|i| {
                format!("<div id=r{i} style='height: 20px; background: green; {style}'></div>")
            })
            .collect()
    };
    let defs = "<svg width=0 height=0 style='position: absolute'>\
         <clipPath id=c><rect width=9 height=9 /></clipPath>\
         <filter id=f><feOffset dx=4 /></filter></svg>";
    for (id, style) in [("c", "clip-path: url(#late)"), ("f", "filter: url(#late)")] {
        let mut doc = page(&format!(
            "{defs}<div style='width: 90px'>{}</div>",
            rows(style)
        ));
        let mut cache = acrender::PaintCache::default();
        let layers = |commands: &[RenderCommand]| {
            (commands.iter())
                .filter(|command| {
                    matches!(
                        command,
                        RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_)
                    )
                })
                .count()
        };
        let before = layers(&paint(&mut doc, &mut cache));
        paint(&mut doc, &mut cache);
        let named = support::by_id(&doc, id);
        let name = acdom::qual_name!("id");
        doc.mutate().set_attribute(named, name, "late");
        doc.resolve(0.0);
        assert_eq!(layers(&paint(&mut doc, &mut cache)), before + 20, "{style}");
    }
}

/// An inline element with one of these is a stacking context, wherever it is positioned
#[test]
fn an_inline_element_is_cut_and_masked_with_what_is_in_it() {
    let span = |style: &str| {
        painted(&format!(
            "<div>x<span style='background: green; {style}'>x<b style='background: blue'>x</b></span></div>"
        ))
    };
    assert_eq!(span(""), "gb");
    assert_eq!(span("clip-path: inset(2px)"), "[[gb]]");
    assert_eq!(span("position: relative; clip-path: inset(2px)"), "[[gb]]");
    assert!(span("mask: linear-gradient(red, blue)").starts_with("[[gb]["));
    // (a reference to nothing: no clip, but a mask that lets nothing show)
    assert_eq!(span("clip-path: url(#none)"), "[gb]");
}
