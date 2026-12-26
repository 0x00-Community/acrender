//! acrender: the size of boxes without anything to see in them: with empty inline elements, and
//! empty editable elements (`layout::editable`). The sizes are the ones of Chrome 159
mod support;

use acdom::{BaseDocument, LocalName, QualName, ns};

fn page(body: &str) -> BaseDocument {
    let style = "body { margin: 0; width: 200px; font: 20px/30px sans-serif }";
    support::resolved(&format!("<!DOCTYPE html><style>{style}</style>{body}"))
}

fn size(doc: &BaseDocument, id: &str) -> (f32, f32) {
    let size = doc
        .get_node(support::by_id(doc, id))
        .unwrap()
        .final_layout()
        .size;
    (size.width, size.height)
}

fn check(cases: &[(&str, (f32, f32))]) {
    for &(body, wanted) in cases {
        assert_eq!(size(&page(body), "i"), wanted, "{body}");
    }
}

#[test]
fn a_block_of_empty_inline_elements_has_its_own_size() {
    check(&[
        (
            "<div id=i style='width:16px;height:16px'><span></span></div>",
            (16.0, 16.0),
        ),
        (
            "<div id=i style='min-height:7px;margin:5px'><b></b><i></i></div>",
            (190.0, 7.0),
        ),
        (
            "<div id=i style='width:50%;aspect-ratio:2'><span></span></div>",
            (100.0, 50.0),
        ),
        (
            "<div id=i style='position:absolute;padding:3px'><span></span></div>",
            (6.0, 6.0),
        ),
        (
            "x<div id=i style='display:inline-block;width:10px;height:10px'><span></span></div>",
            (10.0, 10.0),
        ),
        (
            "<div style='display:grid;grid-template-columns:50px 1fr'><div id=i><b></b></div>x</div>",
            (50.0, 30.0),
        ),
        ("<div id=i><span></span></div>", (200.0, 0.0)),
    ]);
}

#[test]
fn an_empty_editable_element_holds_a_line() {
    let line = (200.0, 30.0);
    let none = (200.0, 0.0);
    check(&[
        ("<div id=i contenteditable></div>", line),
        ("<div id=i contenteditable=plaintext-only></div>", line),
        (
            "<div id=i contenteditable> <!-- --><span></span></div>",
            line,
        ),
        (
            "<div id=i contenteditable style='display:flex'></div>",
            line,
        ),
        (
            "<div id=i contenteditable style='display:grid'></div>",
            line,
        ),
        (
            "<div id=i contenteditable style='padding:5px'></div>",
            (200.0, 40.0),
        ),
        (
            "<div id=i contenteditable style='height:5px'></div>",
            (200.0, 5.0),
        ),
        (
            "<div id=i contenteditable><b style='position:absolute'>hint</b></div>",
            line,
        ),
        (
            "<div id=i contenteditable><b style='float:left;height:50px'>a</b></div>",
            line,
        ),
        ("<div id=i contenteditable=false></div>", none),
        ("<div id=i contenteditable=other></div>", none),
        ("<div contenteditable><p id=i></p></div>", none),
        (
            "<div contenteditable>a<div id=i contenteditable></div></div>",
            none,
        ),
        (
            "<div contenteditable>a<div contenteditable=false><div id=i contenteditable></div></div></div>",
            line,
        ),
    ]);
}

#[test]
fn the_line_comes_and_goes_with_the_attribute() {
    let mut doc = page("<div id=o><div id=i contenteditable></div>x</div>");
    let name = || QualName::new(None, ns!(), LocalName::from("contenteditable"));
    let (outer, inner) = (support::by_id(&doc, "o"), support::by_id(&doc, "i"));
    assert_eq!(size(&doc, "i").1, 30.0);
    doc.mutate().set_attribute(outer, name(), "");
    doc.resolve(0.0);
    assert_eq!(size(&doc, "i").1, 0.0);
    doc.mutate().set_attribute(outer, name(), "false");
    doc.resolve(0.0);
    assert_eq!(size(&doc, "i").1, 30.0);
    doc.mutate().clear_attribute(inner, name());
    doc.resolve(0.0);
    assert_eq!(size(&doc, "i").1, 0.0);
}
