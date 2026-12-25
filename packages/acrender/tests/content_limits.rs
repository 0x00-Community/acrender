//! acrender: sizes that Taffy leaves to its host: `min-*` and `max-*` of the contents
//! (`layout::limits`), and the items a flex line is too small for (`layout::flex`)
#[path = "support/mod.rs"]
mod support;

/// The border box of `#box` in the page
fn rect(html: &str) -> [f32; 4] {
    let style = "body { margin: 0; width: 200px; font: 16px/20px sans-serif }";
    let page = format!("<!DOCTYPE html><style>{style}</style>{html}");
    let mut doc = support::load(&page, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let node = doc.get_node(doc.get_element_by_id("box").unwrap()).unwrap();
    let at = node.absolute_position(0.0, 0.0);
    let size = node.final_layout().size;
    [at.x, at.y, size.width, size.height]
}

const BIG: &str = "<div style='width:300px;height:40px'></div>";
const SMALL: &str = "<div style='width:50px;height:30px'></div>";
/// Two words 60px wide
const WORDS: &str = "<i style='display:inline-block;width:60px;height:10px'></i> <i style='display:inline-block;width:60px;height:10px'></i>";

/// What Chrome 159 gives
#[test]
fn a_box_is_limited_by_its_contents() {
    let cases: &[(&str, &str, &str, [f32; 4])] = &[
        (
            "",
            "width:20px;min-width:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "",
            "width:20px;min-width:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "",
            "width:20px;min-width:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
        ("", "min-width:min-content", WORDS, [0.0, 0.0, 200.0, 20.0]),
        ("", "min-width:max-content", BIG, [0.0, 0.0, 300.0, 40.0]),
        ("", "min-width:fit-content", SMALL, [0.0, 0.0, 200.0, 30.0]),
        ("", "max-width:min-content", WORDS, [0.0, 0.0, 60.0, 40.0]),
        ("", "max-width:max-content", BIG, [0.0, 0.0, 200.0, 40.0]),
        ("", "max-width:fit-content", SMALL, [0.0, 0.0, 50.0, 30.0]),
        (
            "",
            "height:5px;min-height:min-content",
            WORDS,
            [0.0, 0.0, 200.0, 20.0],
        ),
        (
            "",
            "height:5px;min-height:max-content",
            BIG,
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "",
            "height:5px;min-height:fit-content",
            SMALL,
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "",
            "height:90px;max-height:min-content",
            WORDS,
            [0.0, 0.0, 200.0, 20.0],
        ),
        (
            "",
            "height:90px;max-height:max-content",
            BIG,
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "",
            "height:90px;max-height:fit-content",
            SMALL,
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "",
            "width:20px;min-width:min-content;padding:3px;border:1px solid;margin:4px",
            WORDS,
            [4.0, 4.0, 68.0, 48.0],
        ),
        (
            "",
            "width:20px;min-width:max-content;padding:3px;border:1px solid;margin:4px",
            BIG,
            [4.0, 4.0, 308.0, 48.0],
        ),
        (
            "",
            "width:20px;min-width:fit-content;padding:3px;border:1px solid;margin:4px",
            SMALL,
            [4.0, 4.0, 58.0, 38.0],
        ),
        (
            "",
            "box-sizing:border-box;width:20px;height:9px;min-height:min-content;min-width:min-content;padding:3px",
            WORDS,
            [0.0, 0.0, 66.0, 46.0],
        ),
        (
            "",
            "box-sizing:border-box;width:20px;height:9px;min-height:max-content;min-width:max-content;padding:3px",
            BIG,
            [0.0, 0.0, 306.0, 46.0],
        ),
        (
            "",
            "box-sizing:border-box;width:20px;height:9px;min-height:fit-content;min-width:fit-content;padding:3px",
            SMALL,
            [0.0, 0.0, 56.0, 36.0],
        ),
        (
            "display:flex",
            "flex:0 1 10px;min-width:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "display:flex",
            "flex:0 1 10px;min-width:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "display:flex",
            "flex:0 1 10px;min-width:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
        (
            "display:flex;width:80px",
            "width:400px;overflow:hidden;min-width:min-content",
            WORDS,
            [0.0, 0.0, 80.0, 40.0],
        ),
        (
            "display:flex;width:80px",
            "width:400px;overflow:hidden;min-width:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "display:flex;width:80px",
            "width:400px;overflow:hidden;min-width:fit-content",
            SMALL,
            [0.0, 0.0, 80.0, 30.0],
        ),
        (
            "display:flex",
            "flex:1;max-width:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "display:flex",
            "flex:1;max-width:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "display:flex",
            "flex:1;max-width:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
        (
            "display:flex;flex-direction:column;height:20px",
            "min-height:min-content;overflow:hidden;flex:1",
            WORDS,
            [0.0, 0.0, 200.0, 20.0],
        ),
        (
            "display:flex;flex-direction:column;height:20px",
            "min-height:max-content;overflow:hidden;flex:1",
            BIG,
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "display:flex;flex-direction:column;height:20px",
            "min-height:fit-content;overflow:hidden;flex:1",
            SMALL,
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "display:flex;flex-direction:column;height:200px",
            "max-height:min-content;flex:1",
            WORDS,
            [0.0, 0.0, 200.0, 20.0],
        ),
        (
            "display:flex;flex-direction:column;height:200px",
            "max-height:max-content;flex:1",
            BIG,
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "display:flex;flex-direction:column;height:200px",
            "max-height:fit-content;flex:1",
            SMALL,
            [0.0, 0.0, 200.0, 30.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "max-width:min-content;height:2px;min-height:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "max-width:max-content;height:2px;min-height:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "display:flex;flex-direction:column;align-items:flex-start",
            "max-width:fit-content;height:2px;min-height:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
        (
            "display:grid;grid-template-columns:60px 60px",
            "min-width:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "display:grid;grid-template-columns:60px 60px",
            "min-width:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "display:grid;grid-template-columns:60px 60px",
            "min-width:fit-content",
            SMALL,
            [0.0, 0.0, 60.0, 30.0],
        ),
        (
            "position:relative;height:100px",
            "position:absolute;inset:0;max-width:min-content;max-height:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "position:relative;height:100px",
            "position:absolute;inset:0;max-width:max-content;max-height:max-content",
            BIG,
            [0.0, 0.0, 200.0, 40.0],
        ),
        (
            "position:relative;height:100px",
            "position:absolute;inset:0;max-width:fit-content;max-height:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
        (
            "overflow:hidden",
            "float:left;width:10px;min-width:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "overflow:hidden",
            "float:left;width:10px;min-width:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "overflow:hidden",
            "float:left;width:10px;min-width:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
        (
            "",
            "display:inline-block;vertical-align:top;width:10px;height:3px;min-width:min-content;min-height:min-content",
            WORDS,
            [0.0, 0.0, 60.0, 40.0],
        ),
        (
            "",
            "display:inline-block;vertical-align:top;width:10px;height:3px;min-width:max-content;min-height:max-content",
            BIG,
            [0.0, 0.0, 300.0, 40.0],
        ),
        (
            "",
            "display:inline-block;vertical-align:top;width:10px;height:3px;min-width:fit-content;min-height:fit-content",
            SMALL,
            [0.0, 0.0, 50.0, 30.0],
        ),
    ];
    for (outer, style, contents, want) in cases {
        let html = format!(
            "<div id=outer style='{outer}'><div id=box style='{style}'>{contents}</div></div>"
        );
        assert_eq!(rect(&html), *want, "{outer} | {style} | {contents}");
    }
}

/// The limit follows the contents
#[test]
fn a_limit_is_measured_again_when_the_contents_change() {
    let html = format!(
        "<div id=box style='width:10px;min-width:max-content'><div id=in style='width:50px;height:9px'></div></div>{SMALL}"
    );
    let mut doc = support::load(&html, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let width = |doc: &acdom::BaseDocument| {
        doc.get_node(doc.get_element_by_id("box").unwrap())
            .unwrap()
            .final_layout()
            .size
            .width
    };
    assert_eq!(width(&doc), 50.0);
    let (inner, outer) = (
        doc.get_element_by_id("in").unwrap(),
        doc.get_element_by_id("box").unwrap(),
    );
    let attribute = |name| acdom::QualName::new(None, acdom::ns!(), name);
    let set = |doc: &mut acdom::BaseDocument, node, style: &str| {
        doc.mutate()
            .set_attribute(node, attribute(acdom::local_name!("style")), style);
        doc.resolve(0.0);
    };
    set(&mut doc, inner, "width:70px;height:9px");
    assert_eq!(width(&doc), 70.0);
    set(&mut doc, outer, "width:10px");
    assert_eq!(width(&doc), 10.0);
}

/// Chrome 159: an item larger than the line starts where the line does, its `auto` margins zero
#[test]
fn an_item_too_large_for_its_line_starts_with_it() {
    let cases: &[(&str, &str, [f32; 4])] = &[
        (
            "flex-direction:column;",
            "width:300px;height:80px;flex:none;margin:auto",
            [3.0, 3.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;",
            "width:300px;height:80px;flex:none;margin:0 0 0 auto",
            [3.0, 3.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;",
            "width:300px;height:80px;flex:none;margin:0 7px 0 auto",
            [3.0, 3.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;",
            "width:300px;height:80px;flex:none;margin:5px auto auto 9px",
            [12.0, 8.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:300px;height:80px;flex:none;margin:auto",
            [-103.0, 3.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:300px;height:80px;flex:none;margin:0 0 0 auto",
            [-103.0, 3.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:300px;height:80px;flex:none;margin:0 7px 0 auto",
            [-110.0, 3.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:300px;height:80px;flex:none;margin:5px auto auto 9px",
            [-103.0, 8.0, 300.0, 80.0],
        ),
        (
            "",
            "width:300px;height:80px;flex:none;margin:auto",
            [3.0, 3.0, 300.0, 80.0],
        ),
        (
            "",
            "width:300px;height:80px;flex:none;margin:0 0 0 auto",
            [3.0, 3.0, 300.0, 80.0],
        ),
        (
            "",
            "width:300px;height:80px;flex:none;margin:0 7px 0 auto",
            [3.0, 3.0, 300.0, 80.0],
        ),
        (
            "",
            "width:300px;height:80px;flex:none;margin:5px auto auto 9px",
            [12.0, 8.0, 300.0, 80.0],
        ),
        (
            "direction:rtl;",
            "width:300px;height:80px;flex:none;margin:auto",
            [-103.0, 3.0, 300.0, 80.0],
        ),
        (
            "direction:rtl;",
            "width:300px;height:80px;flex:none;margin:0 0 0 auto",
            [-103.0, 3.0, 300.0, 80.0],
        ),
        (
            "direction:rtl;",
            "width:300px;height:80px;flex:none;margin:0 7px 0 auto",
            [-110.0, 3.0, 300.0, 80.0],
        ),
        (
            "direction:rtl;",
            "width:300px;height:80px;flex:none;margin:5px auto auto 9px",
            [-103.0, 8.0, 300.0, 80.0],
        ),
        (
            "flex-direction:column;",
            "width:50px;height:20px;flex:none;margin:auto",
            [75.0, 18.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;",
            "width:50px;height:20px;flex:none;margin:0 0 0 auto",
            [147.0, 3.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;",
            "width:50px;height:20px;flex:none;margin:0 7px 0 auto",
            [140.0, 3.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;",
            "width:50px;height:20px;flex:none;margin:5px auto auto 9px",
            [12.0, 8.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:50px;height:20px;flex:none;margin:auto",
            [75.0, 18.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:50px;height:20px;flex:none;margin:0 0 0 auto",
            [147.0, 3.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:50px;height:20px;flex:none;margin:0 7px 0 auto",
            [140.0, 3.0, 50.0, 20.0],
        ),
        (
            "flex-direction:column;direction:rtl;",
            "width:50px;height:20px;flex:none;margin:5px auto auto 9px",
            [12.0, 8.0, 50.0, 20.0],
        ),
        (
            "",
            "width:50px;height:20px;flex:none;margin:auto",
            [75.0, 18.0, 50.0, 20.0],
        ),
        (
            "",
            "width:50px;height:20px;flex:none;margin:0 0 0 auto",
            [147.0, 3.0, 50.0, 20.0],
        ),
        (
            "",
            "width:50px;height:20px;flex:none;margin:0 7px 0 auto",
            [140.0, 3.0, 50.0, 20.0],
        ),
        (
            "",
            "width:50px;height:20px;flex:none;margin:5px auto auto 9px",
            [12.0, 8.0, 50.0, 20.0],
        ),
        (
            "direction:rtl;",
            "width:50px;height:20px;flex:none;margin:auto",
            [75.0, 18.0, 50.0, 20.0],
        ),
        (
            "direction:rtl;",
            "width:50px;height:20px;flex:none;margin:0 0 0 auto",
            [147.0, 3.0, 50.0, 20.0],
        ),
        (
            "direction:rtl;",
            "width:50px;height:20px;flex:none;margin:0 7px 0 auto",
            [140.0, 3.0, 50.0, 20.0],
        ),
        (
            "direction:rtl;",
            "width:50px;height:20px;flex:none;margin:5px auto auto 9px",
            [12.0, 8.0, 50.0, 20.0],
        ),
    ];
    for (outer, style, want) in cases {
        let html = format!(
            "<div id=outer style='box-sizing:border-box;display:flex;height:56px;padding:3px;overflow:hidden;{outer}'><div id=box style='{style}'></div></div>"
        );
        assert_eq!(rect(&html), *want, "{outer} | {style}");
    }
}

/// Each box is measured a few times, not twice as often as the one around it
#[test]
fn nested_limits_and_items_too_large_take_no_longer_with_each_level() {
    let limits =
        "min-width:min-content;max-width:max-content;min-height:fit-content;max-height:max-content";
    for (display, margin) in [
        ("block", "0"),
        ("flex", "0"),
        ("grid", "0"),
        ("flex", "auto"),
        ("flex;flex-direction:column", "auto"),
    ] {
        for style in [limits, "flex:none;height:1000px;width:1000px"] {
            let boxes =
                format!("<div style='display:{display};margin:{margin};{style}'>").repeat(60);
            let html = format!(
                "<div style='width:10px;height:10px;display:flex'>{boxes}<p id=box style='width:50px;height:30px;margin:0;flex:none'>"
            );
            let start = std::time::Instant::now();
            rect(&html);
            assert!(
                start.elapsed().as_secs() < 20,
                "{display} | {margin} | {style}: {:?}",
                start.elapsed()
            );
        }
    }
}
