//! acrender: boxes nested deeper than a thread's stack holds frames for are painted
#[path = "support/mod.rs"]
mod support;

use std::collections::HashSet;

use acde_scene::{RenderCommand, Scene};
use acdom::{QualName, local_name, ns};

const DEPTH: usize = 1_000;
const RED: &str = "width: 30px; height: 20px; background: red";

/// The fills among `commands`
fn fills(commands: &[RenderCommand]) -> usize {
    let fill = |command: &&RenderCommand| matches!(command, RenderCommand::Fill(_));
    commands.iter().filter(fill).count()
}

/// With the fragment cache and without it, in boxes that are fragments of their own (`contain`) or
/// are painted with their parents
#[test]
fn a_thousand_nested_boxes_are_painted() {
    for style in ["", "display: flex", "contain: paint", "position: relative"] {
        let html = "<style>body { margin: 0 }</style><p id=p></p>";
        let mut doc = support::load(html, support::config(300, 300, 1.0, None));
        let mut at = doc.query_selector("p").unwrap().unwrap();
        let mut m = doc.mutate();
        let attribute = QualName::new(None, ns!(), local_name!("style"));
        for i in 1..=DEPTH {
            let div = QualName::new(None, ns!(html), local_name!("div"));
            let inner = m.create_element(div, vec![]);
            m.set_attribute(inner, attribute.clone(), [style, RED][i / DEPTH]);
            m.append_children(at, &[inner]);
            at = inner;
        }
        drop(m);
        doc.resolve(0.0);

        let (size, none) = ((1.0, 300, 300), HashSet::new());
        let mut whole = Scene::new();
        acrender::paint_scene_reference(&mut whole, &mut doc, size, false, &none);
        assert_eq!(fills(&whole.commands), 1, "{style}");

        let mut cache = acrender::PaintCache::default();
        let (mut scene, mut pieces) = (Scene::new(), Vec::new());
        acrender::paint_scene_cached(
            &mut scene,
            &mut pieces,
            &mut doc,
            size,
            &mut cache,
            false,
            &none,
        );
        let in_pieces = pieces.iter().map(|p| fills(&p.commands[p.range.clone()]));
        let cached = fills(&scene.commands) + in_pieces.sum::<usize>();
        assert_eq!(cached, 1, "{style}");
    }
}
