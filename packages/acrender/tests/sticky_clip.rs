//! acrender: a `position: sticky` box is painted where its sticky offset puts it, inside the clip
//! of the scroller it sticks in, though it is a stacking context of its own that its scroller
//! (not positioned, so not one) leaves to the page's stacking context (libacde#153).

mod support;

use std::collections::HashSet;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::BaseDocument;
use kurbo::{Rect, Shape};

const RED: [u8; 3] = [204, 0, 0];

/// A bar stuck to the bottom of a scroller, and one stuck 8px past the bottom of a scroller
/// inside wrappers that do not scroll (an editor's panel), above boxes it must not paint over
const PAGE: &str = "<!doctype html><style>
    html, body { margin: 0; background: #fff; }
    #box { width: 200px; height: 120px; overflow-y: auto; }
    .row { height: 40px; background: #0c0; }
    #bar { position: sticky; bottom: 0; height: 30px; background: rgb(204, 0, 0); }
    #below { width: 200px; height: 100px; background: #00c; }
    #dock { position: absolute; left: 210px; top: 0; width: 180px; height: 200px; overflow: hidden; }
    #pb { height: 120px; overflow-y: auto; }
    #actions { position: sticky; bottom: -8px; height: 30px; background: rgb(204, 0, 0); }
    #layers { height: 60px; background: #00c; }
    </style>
    <div id=box><div class=row></div><div class=row></div><div class=row></div><div class=row></div>
    <div class=row></div><div class=row></div><div class=row></div><div id=bar></div></div>
    <div id=below></div>
    <div id=dock><div id=panel><div id=pb><div id=props><div class=row></div><div class=row></div>
    <div class=row></div><div class=row></div><div class=row></div><div class=row></div><div class=row></div>
    <div id=actions></div></div></div></div><div id=layers></div></div>";

/// What of each red fill shows: its box cut by the clips it is painted in, in device px
fn red_shown(commands: &[RenderCommand]) -> Vec<Rect> {
    let mut clips: Vec<Rect> = Vec::new();
    let mut shown = Vec::new();
    for command in commands {
        match command {
            RenderCommand::PushLayer(layer) => {
                clips.push((layer.transform * layer.clip.clone()).bounding_box())
            }
            RenderCommand::PushClipLayer(clip) => {
                clips.push((clip.transform * clip.clip.clone()).bounding_box())
            }
            RenderCommand::PopLayer => _ = clips.pop(),
            RenderCommand::Fill(fill) => {
                let Paint::Solid(color) = &fill.brush else {
                    continue;
                };
                let c = color.to_rgba8();
                if [c.r, c.g, c.b] != RED {
                    continue;
                }
                let painted = (fill.transform * fill.shape.clone()).bounding_box();
                let rect = clips.iter().fold(painted, |r, clip| r.intersect(*clip));
                if rect.area() > 0.0 {
                    shown.push(rect);
                }
            }
            _ => {}
        }
    }
    shown
}

fn painted_whole(doc: &mut BaseDocument) -> Vec<Rect> {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 400, 300, 0, 0);
    red_shown(&scene.commands)
}

fn painted_cached(doc: &mut BaseDocument, cache: &mut acrender::PaintCache) -> Vec<Rect> {
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    let none = HashSet::new();
    acrender::paint_scene_cached(
        &mut scene,
        &mut pieces,
        doc,
        (1.0, 400, 300),
        cache,
        true,
        &none,
    );
    let mut commands = scene.commands;
    for piece in &pieces {
        for command in &piece.commands[piece.range.clone()] {
            commands.push(acrender::placed(command.clone(), piece.transform));
        }
    }
    red_shown(&commands)
}

/// Chrome 159 at 400x300: scrolled by the same amount, the boxes' scrollTop and the bars' client
/// rects (the bar always at y 90; the actions at 98 until their place in the flow comes up to
/// it), painted as far as the scrollers' bottom edge at y 120 and no further
#[test]
fn a_stuck_bar_is_painted_where_it_sticks_inside_its_scrollers_clip() {
    let mut doc = support::load(PAGE, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let scroller = doc.get_element_by_id("box").unwrap();
    let pb = doc.get_element_by_id("pb").unwrap();
    let mut cache = acrender::PaintCache::default();
    let chrome = [(0.0, 98.0), (50.0, 98.0), (150.0, 98.0), (190.0, 90.0)];
    for (scroll, actions) in chrome {
        for node in [scroller, pb] {
            doc.scroll_to(node, 0.0, scroll, acdom::ScrollBehavior::Instant);
        }
        doc.resolve(0.0);
        let expected = vec![
            Rect::new(0.0, 90.0, 200.0, 120.0),
            Rect::new(210.0, actions, 390.0, 120.0),
        ];
        assert_eq!(
            painted_whole(&mut doc),
            expected,
            "painted whole, at {scroll}"
        );
        assert_eq!(
            painted_cached(&mut doc, &mut cache),
            expected,
            "painted through the cache, at {scroll}"
        );
    }
}
