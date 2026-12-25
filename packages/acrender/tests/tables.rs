//! acrender: the widths of the columns and the heights of the rows of tables, against Chrome 159.
//! `data/tables.tsv` holds a name, a page and its border boxes (x, y, width and height of each
//! element of class `r`) by line
#[path = "support/mod.rs"]
mod support;

use acdom::BaseDocument;

const STYLE: &str = "body { margin: 0; position: absolute; width: 200px; height: 200px; \
                     font: 0/20px monospace }";

fn page(body: &str) -> BaseDocument {
    support::resolved(&format!("<!DOCTYPE html><style>{STYLE}</style>{body}"))
}

fn boxes(doc: &BaseDocument) -> Vec<f32> {
    let found = doc.query_selector_all(".r").unwrap();
    let of = |id: &acdom::NodeId| {
        let node = doc.get_node(*id).unwrap();
        let at = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        [at.x, at.y, size.width, size.height]
    };
    found.iter().flat_map(of).collect()
}

/// Our boxes are in whole pixels
fn is_near(ours: f32, chrome: f32) -> bool {
    match chrome.fract() == 0.0 {
        true => ours == chrome,
        false => (ours - chrome).abs() <= 1.0,
    }
}

#[test]
fn tables_are_sized_as_in_chrome() {
    let mut wrong = Vec::new();
    for case in include_str!("data/tables.tsv").lines() {
        let mut fields = case.split('\t');
        let mut next = || fields.next().unwrap();
        let (name, body, expected) = (next(), next(), next());
        let expected: Vec<f32> = expected
            .split(&['x', ',', ' ', '/'][..])
            .filter(|number| !number.is_empty())
            .map(|number| number.parse().unwrap())
            .collect();
        let ours = boxes(&page(body));
        let near = |(ours, chrome): (&f32, &f32)| is_near(*ours, *chrome);
        if ours.len() != expected.len() || !ours.iter().zip(&expected).all(near) {
            wrong.push(format!("{name}\n  {expected:?}\n  {ours:?}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The text of a cell moves to the baseline of its row with the cell's other contents, and its
/// padding stays what it was
#[test]
fn cells_are_aligned_by_their_baselines_again_after_a_change() {
    let mut doc = page(
        "<div style='display:table'>\
         <div class=r style='display:table-cell;padding-top:3px'><b class=r style='display:block;height:10px'></b></div>\
         <div class=r style='display:table-cell'><b class=r id=tall style='display:block;height:40px'></b></div></div>",
    );
    let tops = |doc: &BaseDocument| (boxes(doc)[5], boxes(doc)[3]);
    assert_eq!(tops(&doc), (30.0, 40.0));
    let cell = doc.query_selector(".r").unwrap().unwrap();
    assert_eq!(doc.resolved_style_value(cell, "padding-top"), "3px");
    let tall = support::by_id(&doc, "tall");
    for (style, expected) in [
        ("display:block;height:20px", (10.0, 20.0)),
        ("display:block;height:0", (3.0, 13.0)),
        ("display:block;height:30px", (20.0, 30.0)),
    ] {
        let name = acdom::QualName::new(None, acdom::ns!(), acdom::local_name!("style"));
        doc.mutate().set_attribute(tall, name, style);
        doc.resolve(0.0);
        assert_eq!(tops(&doc), expected, "{style}");
    }
}
