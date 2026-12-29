//! acrender: what a multi-column container paints: each box in the columns it is in, a rule
//! between the columns, and both again where a change puts them (`layout::multicol` of acdom).

mod support;

use std::collections::HashSet;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::BaseDocument;
use kurbo::{Rect, Shape};

/// A box higher than the columns, a scroller that is not broken, and rules
const PAGE: &str = "<!doctype html><style>
    html, body { margin: 0; background: #fff; }
    #m { width: 320px; height: 100px; columns: 3; column-gap: 10px; column-fill: auto;
         column-rule: 4px solid rgb(0, 0, 204); }
    #a { height: 150px; background: rgb(204, 0, 0); }
    #b { height: 80px; overflow: hidden; background: rgb(0, 204, 0); }
    #late { width: 200px; height: 10px; background: rgb(204, 204, 0); }
    </style><div id=m><div id=a></div><div id=b></div></div><div id=late></div>";

const RED: [u8; 3] = [204, 0, 0];
const GREEN: [u8; 3] = [0, 204, 0];
const BLUE: [u8; 3] = [0, 0, 204];

type Shown = Vec<([u8; 3], [f64; 4])>;

/// What shows of each plain fill: its box cut by the clips it is painted in, in the order of
/// their colours and places
fn shown(commands: &[RenderCommand]) -> Shown {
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
                let painted = (fill.transform * fill.shape.clone()).bounding_box();
                let rect = clips.iter().fold(painted, |r, clip| r.intersect(*clip));
                if rect.area() > 0.0 && [c.r, c.g, c.b] != [255; 3] {
                    let rect = [rect.x0, rect.y0, rect.x1, rect.y1].map(f64::round);
                    shown.push(([c.r, c.g, c.b], rect));
                }
            }
            _ => {}
        }
    }
    shown.sort_by_key(|(color, rect)| (*color, rect.map(|v| v as i64)));
    shown
}

fn painted_whole(doc: &mut BaseDocument) -> Shown {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 400, 300, 0, 0);
    shown(&scene.commands)
}

fn painted_cached(doc: &mut BaseDocument, cache: &mut acrender::PaintCache) -> Shown {
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    let none = HashSet::new();
    let size = (1.0, 400, 300);
    acrender::paint_scene_cached(&mut scene, &mut pieces, doc, size, cache, true, &none);
    let mut commands = scene.commands;
    for piece in &pieces {
        for command in &piece.commands[piece.range.clone()] {
            commands.push(acrender::placed(command.clone(), piece.transform));
        }
    }
    shown(&commands)
}

#[test]
fn boxes_and_rules_are_painted_in_their_columns() {
    const YELLOW: [u8; 3] = [204, 204, 0];
    let mut doc = support::load(PAGE, support::config(400, 300, 1.0, None));
    let mut cache = acrender::PaintCache::default();
    let set = |doc: &mut BaseDocument, id: &str, style: &str| {
        let node = support::by_id(doc, id);
        let name = acdom::QualName::new(None, acdom::ns!(), acdom::local_name!("style"));
        doc.mutate().set_attribute(node, name, style);
    };
    let below = (YELLOW, [0.0, 100.0, 200.0, 110.0]);
    let three = vec![
        (BLUE, [103.0, 0.0, 107.0, 100.0]),
        (BLUE, [213.0, 0.0, 217.0, 100.0]),
        (GREEN, [220.0, 0.0, 320.0, 80.0]),
        (RED, [0.0, 0.0, 100.0, 100.0]),
        (RED, [110.0, 0.0, 210.0, 50.0]),
        below,
    ];
    // Chrome 159: the client rectangles of the boxes, and rules in the middle of the gaps
    let steps: [(&str, &str, Shown); 5] = [
        ("m", "", three.clone()),
        (
            "m",
            "columns: 2; width: 210px",
            vec![
                (BLUE, [103.0, 0.0, 107.0, 100.0]),
                (GREEN, [220.0, 0.0, 320.0, 80.0]),
                (BLUE, [213.0, 0.0, 217.0, 100.0]),
                (RED, [0.0, 0.0, 100.0, 100.0]),
                (RED, [110.0, 0.0, 210.0, 50.0]),
                below,
            ],
        ),
        (
            "m",
            "columns: auto; column-rule: none",
            vec![
                (GREEN, [0.0, 150.0, 320.0, 230.0]),
                (RED, [0.0, 0.0, 320.0, 150.0]),
                below,
            ],
        ),
        ("m", "", three),
        (
            "a",
            "height: 60px",
            vec![
                (BLUE, [103.0, 0.0, 107.0, 100.0]),
                (GREEN, [110.0, 0.0, 210.0, 80.0]),
                (RED, [0.0, 0.0, 100.0, 60.0]),
                below,
            ],
        ),
    ];
    for (id, style, mut expected) in steps {
        expected.sort_by_key(|(color, rect)| (*color, rect.map(|v| v as i64)));
        set(&mut doc, id, style);
        doc.resolve(0.0);
        assert_eq!(painted_whole(&mut doc), expected, "whole, {id}: {style:?}");
        let cached = painted_cached(&mut doc, &mut cache);
        assert_eq!(cached, expected, "through the cache, {id}: {style:?}");
    }
}

#[test]
fn rules_in_the_gaps_of_a_grid_are_under_its_items_and_past_its_box() {
    let html = "<!doctype html><style>html, body { margin: 0; background: #fff }
        #g { display: grid; grid-template: 20px 20px / 30px 30px; gap: 10px; width: 50px;
             height: 30px; column-rule: 4px solid rgb(0, 0, 204); row-rule: 2px solid rgb(204, 0, 0) }
        i { position: relative; z-index: 0; background: rgb(0, 204, 0) }
        </style><div id=g><i></i><i style='margin-right: -10px'></i></div>";
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let of_columns = (BLUE, [33.0, 0.0, 37.0, 50.0]);
    let of_rows = (RED, [0.0, 24.0, 70.0, 26.0]);
    let mut expected = vec![
        (GREEN, [0.0, 0.0, 30.0, 20.0]),
        (GREEN, [40.0, 0.0, 80.0, 20.0]),
        of_columns,
        of_rows,
    ];
    expected.sort_by_key(|(color, rect)| (*color, rect.map(|v| v as i64)));
    assert_eq!(painted_whole(&mut doc), expected);

    let id = doc.query_selector("#g").unwrap().unwrap();
    let attribute = acdom::qual_name!("style");
    (doc.mutate()).set_attribute(
        id,
        attribute,
        "column-rule-style: none; rule-visibility-items: between",
    );
    doc.resolve(0.0);
    expected.retain(|(color, _)| *color == GREEN);
    assert_eq!(painted_whole(&mut doc), expected);
}
