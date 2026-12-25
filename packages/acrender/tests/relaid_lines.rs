//! acrender: a box whose lines are laid out again keeps the places of what did not change in them
#[path = "support/mod.rs"]
mod support;

use acdom::{BaseDocument, QualName, local_name, ns};

const STYLE: &str = "body { margin: 0; font: 12px/1.35 sans-serif } \
                     nav { display: flex; align-items: center; height: 60px } \
                     .inner { display: inline-block; padding: 4px 8px }";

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

/// The sizes a flex container measures its items in come from the layout cache of what is in them,
/// which has to keep the baselines with the sizes: Chrome 159 leaves an `inline-block` where it is
/// when a child comes to its block and goes again, and acdom moved it 2.6px up, for good
#[test]
fn a_box_in_a_line_stays_on_its_baseline_when_its_block_is_laid_out_again() {
    let blocks = [
        "<div class=r id=block><span class='r inner'>One</span></div>",
        "<div class=r id=block><span class='r inner'><i class=r style='display:block'>One</i></span></div>",
        "<div class=r id=block><span class='r inner'><i class=r style='display:flex'><b>One</b></i></span> two</div>",
        "<div class=r id=block><div class=r><span class='r inner'>One</span></div></div>",
        "<div class=r id=block><span class='r inner'>One</span><span class='r inner' style='padding:9px'>Two</span></div>",
    ];
    for block in blocks {
        for (style, takes_no_place) in [("position:fixed;top:40px", true), ("", false)] {
            let html = format!("<!DOCTYPE html><style>{STYLE}</style><nav>{block}</nav>");
            let mut doc = support::resolved(&html);
            let before = boxes(&doc);
            let parent = support::by_id(&doc, "block");
            let child = {
                let mut mutator = doc.mutate();
                let name = |local| QualName::new(None, ns!(html), local);
                let child = mutator.create_element(name(local_name!("div")), Vec::new());
                let attribute = QualName::new(None, ns!(), local_name!("style"));
                mutator.set_attribute(child, attribute, style);
                let text = mutator.create_text_node("List");
                mutator.append_children(child, &[text]);
                mutator.append_children(parent, &[child]);
                child
            };
            doc.resolve(0.0);
            if takes_no_place {
                assert_eq!(boxes(&doc), before, "with a fixed child: {block}");
            }
            doc.mutate().remove_and_drop_node(child);
            doc.resolve(0.0);
            assert_eq!(boxes(&doc), before, "without the child `{style}`: {block}");
        }
    }
}
