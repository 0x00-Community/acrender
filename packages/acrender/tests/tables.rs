//! acrender: the widths of the columns and the heights of the rows of tables, against Chrome 159.
//! `data/tables.tsv` holds a name, a page and its border boxes (x, y, width and height of each
//! element of class `r`) by line
#[path = "support/raster.rs"]
mod raster;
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

/// The `height` of a cell is that of its border box in quirks mode, whatever its `box-sizing`
#[test]
fn a_cell_is_as_high_as_its_height_says_in_quirks_mode() {
    let table = "<style>body { margin: 0; font: 0/0 monospace } \
                 td { padding: 20px; height: 100px; border: 1px solid }</style>\
                 <table class=r cellspacing=8><tr><td class=r></table>\
                 <table class=r style='border-collapse:collapse'><tr><td class=r></table>";
    let heights = |doc: &BaseDocument| [1, 3].map(|box_| boxes(doc)[box_ * 4 + 3]);
    let mut quirks = BaseDocument::new(support::config(800, 600, 1.0, None));
    assert!(quirks.set_quirks_mode(true));
    let mut quirks = support::load_into(quirks, table);
    quirks.resolve(0.0);
    let standards = support::resolved(table);
    assert_eq!(
        (heights(&quirks), heights(&standards)),
        ([100.0; 2], [142.0, 141.0])
    );
}

/// `empty-cells: hide` as in Chrome 159: a cell without in-flow or floating contents paints
/// neither its background nor its border, and its row's background still shows there
#[test]
fn empty_cells_are_hidden() {
    let colour = |cell: &str, style: &str| {
        let html = format!(
            "<!DOCTYPE html><style>body {{ margin: 0 }} table {{ border-spacing: 0; {style} }} \
             tr {{ background: #0f0 }} i {{ display: none }} b {{ float: left }} \
             u {{ position: absolute }} p {{ display: contents }} .q::before {{ content: '' }} \
             td {{ width: 40px; height: 40px; padding: 0; border: 4px solid #00f; \
             background: #f00 }}</style><table><tr>{cell}</tr></table>"
        );
        let mut doc = support::resolved(&html);
        let mut scene = acde_scene::Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 60, 60, 0, 0);
        let shot = raster::rasterize(&scene, (60, 60)).on_white();
        let at = |x: usize, y: usize| shot.rgba[(y * 60 + x) * 4..][..3].to_vec();
        (at(2, 2), at(24, 24))
    };
    let (red, green, blue) = (vec![255, 0, 0], vec![0, 255, 0], vec![0, 0, 255]);
    let empty = [
        "<td></td>",
        "<td> <!-- c --> </td>",
        "<td><i>x</i></td>",
        "<td><u>x</u></td>",
        "<td><p> </p></td>",
    ];
    for cell in empty {
        let hidden = colour(cell, "empty-cells: hide");
        assert_eq!(hidden, (green.clone(), green.clone()), "{cell}");
        let shown = colour(cell, "");
        assert_eq!(shown, (blue.clone(), red.clone()), "{cell}");
        let collapsed = colour(cell, "empty-cells: hide; border-collapse: collapse");
        assert_eq!(collapsed.1, red, "{cell}");
    }
    let full = [
        "<td>&nbsp;</td>",
        "<td><b></b></td>",
        "<td><s></s></td>",
        "<td class=q></td>",
        "<td><p>&nbsp;</p></td>",
        "<td style='white-space: pre'> </td>",
    ];
    for cell in full {
        let shown = colour(cell, "empty-cells: hide");
        assert_eq!(shown, (blue.clone(), red.clone()), "{cell}");
    }
    // a hidden cell has nothing of its row
    let hidden = colour("<td style='visibility: hidden'>x</td>", "");
    assert_eq!(hidden, (vec![255; 3], vec![255; 3]));
}
