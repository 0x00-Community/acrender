//! acrender: a box out of view is culled by its ink overflow (acdom `layout::ink`), the area it
//! and what it holds may paint, rather than by its scrollable overflow, which has no text past
//! the box, no shadow and no outline: what of those reaches into view is painted, as in Chrome.

mod support;

use std::collections::HashSet;

use acde_scene::{Paint, RenderCommand, Scene};

/// The painted commands of `html` in a 400 x 300 viewport: the page painted whole, then its
/// cached frame (the scene with its fragments placed)
fn paint(html: &str) -> [Vec<RenderCommand>; 2] {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let none = HashSet::new();
    let mut reference = Scene::new();
    acrender::paint_scene_reference(&mut reference, &mut doc, (1.0, 400, 300), true, &none);
    let mut cache = acrender::PaintCache::default();
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    acrender::paint_scene_cached(
        &mut scene,
        &mut pieces,
        &mut doc,
        (1.0, 400, 300),
        &mut cache,
        true,
        &none,
    );
    let mut cached = scene.commands.clone();
    for piece in &pieces {
        for command in &piece.commands[piece.range.clone()] {
            cached.push(acrender::placed(command.clone(), piece.transform));
        }
    }
    [reference.commands, cached]
}

fn rgb(paint: &Paint) -> Option<[u8; 3]> {
    let Paint::Solid(color) = paint else {
        return None;
    };
    let c = color.to_rgba8();
    Some([c.r, c.g, c.b])
}

/// The glyph runs of `colour` text in `commands`
fn runs(commands: &[RenderCommand], colour: [u8; 3]) -> usize {
    commands
        .iter()
        .filter(|c| matches!(c, RenderCommand::GlyphRun(g) if rgb(&g.brush) == Some(colour)))
        .count()
}

/// Chrome 159 (headless, scale 1) paints the part in view of a word that runs out of a 100px box
/// placed 300px left of the viewport (by a margin, in a scroll container, or by relative
/// position): the letters from x 0 on. acrender culled the box by its scrollable overflow, which
/// is only its border box (text overflow is not in it), and painted none of them
#[test]
fn text_out_of_a_box_out_of_view_is_painted_where_it_is_in_view() {
    const A: [u8; 3] = [200, 0, 0];
    const B: [u8; 3] = [0, 0, 200];
    const C: [u8; 3] = [0, 150, 0];
    let word = "x".repeat(60);
    let html = format!(
        "<style>body {{ margin: 0; font: 16px/20px monospace }}</style>\
         <div style='margin-left: -300px; width: 100px; height: 20px; color: rgb(200, 0, 0)'>{word}</div>\
         <div style='height: 20px; width: 300px; overflow: auto'>\
           <div style='margin-left: -300px; width: 100px; height: 20px; color: rgb(0, 0, 200)'>{word}</div></div>\
         <div style='position: relative; left: -300px; width: 100px; height: 20px; color: rgb(0, 150, 0)'>{word}</div>"
    );
    for (which, commands) in ["reference", "cached"].iter().zip(paint(&html)) {
        for (name, colour) in [("margin", A), ("scroller", B), ("relative", C)] {
            assert_eq!(runs(&commands, colour), 1, "{which}: {name}: {commands:?}");
        }
    }
}

/// Chrome 159 paints the shadow (offset 400px) and the outline (offset 200px) of a box placed
/// 300px left of the viewport, as they reach into it; acrender culled the box, as its scrollable
/// overflow has neither
#[test]
fn the_shadow_and_outline_of_a_box_out_of_view_are_painted_where_they_are_in_view() {
    const SHADOW: [u8; 3] = [255, 0, 0];
    const OUTLINE: [u8; 3] = [0, 128, 0];
    let html = "<style>body { margin: 0 }</style>\
         <div style='margin-left: -300px; width: 100px; height: 20px; box-shadow: 400px 0 0 rgb(255, 0, 0)'></div>\
         <div style='margin: 220px 0 0 -300px; width: 100px; height: 20px; \
           outline: 10px solid rgb(0, 128, 0); outline-offset: 200px'></div>";
    for (which, commands) in ["reference", "cached"].iter().zip(paint(html)) {
        let shadow = commands.iter().any(|c| match c {
            RenderCommand::BoxShadow(s) => {
                let c = s.brush.to_rgba8();
                [c.r, c.g, c.b] == SHADOW
            }
            RenderCommand::Fill(f) => rgb(&f.brush) == Some(SHADOW),
            _ => false,
        });
        assert!(shadow, "{which}: shadow: {commands:?}");
        let outline = commands.iter().any(|c| match c {
            RenderCommand::Stroke(s) => rgb(&s.brush) == Some(OUTLINE),
            RenderCommand::Fill(f) => rgb(&f.brush) == Some(OUTLINE),
            _ => false,
        });
        assert!(outline, "{which}: outline: {commands:?}");
    }
}

/// A drop shadow of what is out of view, or cut off by the clip around it, falls where it is seen,
/// in Chrome 159: acrender painted neither the element nor what is in it, which the shadow is of
#[test]
fn the_drop_shadow_of_what_is_out_of_view_is_painted_where_it_is_in_view() {
    const BOX: [u8; 3] = [200, 0, 0];
    let child = "<div style='width: 40px; height: 40px; background: rgb(200, 0, 0)'></div>";
    let shadow = "filter: drop-shadow(200px 0 0 blue)";
    for html in [
        format!("<div style='position: absolute; left: -120px; {shadow}'>{child}</div>"),
        format!("<div style='position: absolute; left: -120px; {shadow}'><p>{child}</p></div>"),
        format!(
            "<div style='position: absolute; left: 100px; width: 200px; height: 100px; overflow: hidden'>\
             <div style='position: absolute; left: -120px; {shadow}'>{child}</div></div>"
        ),
        format!(
            "<div style='position: absolute; left: 100px; width: 200px; height: 100px; overflow: hidden'>\
             <span style='margin-left: -120px; {shadow}'><b style='display: inline-block'>{child}</b></span></div>"
        ),
    ] {
        for (which, commands) in ["reference", "cached"].iter().zip(paint(&html)) {
            let filtered =
                |c: &RenderCommand| matches!(c, RenderCommand::PushLayer(l) if l.filter.is_some());
            let drawn = |c: &RenderCommand| matches!(c, RenderCommand::Fill(f) if rgb(&f.brush) == Some(BOX));
            let layer = commands.iter().position(filtered);
            let source = commands.iter().position(drawn);
            assert!(
                layer.is_some() && layer < source,
                "{which}: {html}: {layer:?} {source:?}"
            );
        }
    }
}

/// What no filter spreads into view is culled as before
#[test]
fn what_no_shadow_brings_into_view_is_not_painted() {
    let html = "<div style='position: absolute; left: -500px; filter: drop-shadow(200px 0 0 blue)'>\
        <div style='width: 40px; height: 40px; background: rgb(200, 0, 0)'></div></div>";
    for (which, commands) in ["reference", "cached"].iter().zip(paint(html)) {
        let fills = commands
            .iter()
            .filter(|c| matches!(c, RenderCommand::Fill(_)));
        assert_eq!(fills.count(), 0, "{which}: {commands:?}");
    }
}

/// A layer that its clips hide says nothing about the layers after it, which are in none of them:
/// a tree of rows after the hidden one that measures them had no text
#[test]
fn a_layer_hidden_by_its_clip_hides_no_other_layer() {
    let hidden = "<div style='position: absolute; height: 0; overflow: hidden'>\
        <div style='position: relative; height: 100%; display: inline-block'></div></div>";
    let scrolled = "<div style='position: absolute; width: 50px; height: 50px; overflow: hidden'>\
        <div style='position: relative; top: 80px; height: 10px; background: red'></div></div>";
    let row = "<div style='position: relative; height: 50px; background: rgb(0, 0, 255)'></div>";
    for before in [hidden, scrolled] {
        let html = format!("<!doctype html><style>body {{ margin: 0 }}</style>{before}{row}{row}");
        for commands in paint(&html) {
            let is_row = |command: &&RenderCommand| match command {
                RenderCommand::Fill(fill) => rgb(&fill.brush) == Some([0, 0, 255]),
                _ => false,
            };
            assert_eq!(commands.iter().filter(is_row).count(), 2, "{before}");
        }
    }
}
