use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId};

/// A formula with `html` in it, in the font of `test-fonts/math.ttf` at 100 px: all of its glyphs are rectangles,
/// `x` is half an em wide and high, `d` reaches 0.8 em over the baseline, `g` 0.2 em under it. Its places are
/// right to a tenth of a px
fn load(html: &str) -> BaseDocument {
    let config = DocumentConfig {
        font_ctx: Some(crate::test_html::math_font_ctx()),
        viewport: Some(Viewport::new(10_000, 10_000, 10.0, ColorScheme::Light)),
        ..DocumentConfig::default()
    };
    let page = format!(
        "<!doctype html><style>body {{ margin: 0 }} math {{ font: 100px 'Test Math' }}</style>{html}"
    );
    let mut doc = crate::test_html::load(&page, config);
    doc.resolve(0.0);
    doc
}

fn elements(doc: &BaseDocument, within: NodeId, out: &mut Vec<NodeId>) {
    if doc.nodes[within].is_element() {
        out.push(within);
    }
    for &child in &doc.nodes[within].children {
        elements(doc, child, out);
    }
}

/// The places and sizes of the first formula, from its corner, and of all the elements in it
fn rects(doc: &BaseDocument) -> Vec<[f64; 4]> {
    let math = doc.query_selector("math").unwrap().unwrap();
    let mut all = Vec::new();
    elements(doc, math, &mut all);
    let rect = |id| doc.get_client_bounding_rect(id).unwrap();
    let corner = rect(math);
    let from_corner = |id| {
        let rect = rect(id);
        [
            rect.x - corner.x,
            rect.y - corner.y,
            rect.width,
            rect.height,
        ]
    };
    all.into_iter().map(from_corner).collect()
}

fn check(cases: &[(&str, &str)]) {
    let mut wrong = String::new();
    for (html, expected) in cases {
        let doc = load(&format!("<math>{html}</math>"));
        let got = rects(&doc);
        let expected: Vec<Vec<f64>> = (expected.split(' '))
            .map(|rect| rect.split(',').map(|side| side.parse().unwrap()).collect())
            .collect();
        let is_near = |(got, expected): (&[f64; 4], &Vec<f64>)| {
            got.iter()
                .zip(expected)
                .all(|(got, expected)| (got - expected).abs() < 0.16)
        };
        if got.len() != expected.len() || !got.iter().zip(&expected).all(is_near) {
            wrong += &format!("{html}\n  is {got:?}\n  not {expected:?}\n");
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// The places Chrome 159 gives the elements of formulas in the same font (the degree of a root 0.6 px lower)
#[test]
fn formulas_are_laid_out_as_in_chrome() {
    check(&[
        (
            "<mn>x</mn><mo>=</mo><mn>d</mn>",
            "0,0,215.5,80 0,30,50,50 77.8,40,60,20 165.5,0,50,80",
        ),
        ("<mo>(</mo><mn>x</mn>", "0,0,100,100 0,0,50,100 50,30,50,50"),
        (
            r#"<mo>(</mo><mspace width="10px" height="150px" depth="20px"/>"#,
            "0,0,60,240 0,0,50,240 50,0,10,170",
        ),
        (
            r#"<mo symmetric="false">(</mo><mspace width="10px" height="150px" depth="20px"/>"#,
            "0,0,60,200 0,0,50,200 50,15,10,170",
        ),
        (
            r#"<mo>(</mo><mspace width="10px" height="250px" depth="20px"/>"#,
            "0,0,60,440 0,0,50,440 50,0,10,270",
        ),
        (
            r#"<mo stretchy="false">(</mo><mspace width="10px" height="150px" depth="20px"/>"#,
            "0,0,40,170 0,70,30,100 30,0,10,170",
        ),
        (
            r#"<mo minsize="150px">(</mo><mn>x</mn>"#,
            "0,0,100,200 0,0,50,200 50,80,50,50",
        ),
        (
            r#"<mo maxsize="120px">(</mo><mspace width="10px" height="150px" depth="20px"/>"#,
            "0,0,60,220 0,20,50,200 50,0,10,170",
        ),
        (
            "<mo>∑</mo><mn>x</mn>",
            "0,0,163.3,100 16.7,0,80,100 113.3,30,50,50",
        ),
        (
            r#"<mstyle displaystyle="true"><mo>∑</mo><mn>x</mn></mstyle>"#,
            "0,0,203.3,200 0,0,203.3,200 16.7,0,120,200 153.3,80,50,50",
        ),
        (
            "<mfrac><mn>x</mn><mn>gx</mn></mfrac>",
            "0,0,52,110 0,0,52,110 13.5,0,25,25 1,75,50,35",
        ),
        (
            r#"<mstyle displaystyle="true"><mfrac><mn>x</mn><mn>gx</mn></mfrac></mstyle>"#,
            "0,0,102,210 0,0,102,210 0,0,102,210 26,0,50,50 1,140,100,70",
        ),
        (
            r#"<mfrac linethickness="0"><mn>x</mn><mn>gx</mn></mfrac>"#,
            "0,0,52,105 0,0,52,105 13.5,0,25,25 1,70,50,35",
        ),
        (
            r#"<mfrac linethickness="20px"><mn>x</mn><mn>d</mn></mfrac>"#,
            "0,0,27,105 0,0,27,105 1,0,25,25 1,65,25,40",
        ),
        (
            "<msqrt><mn>x</mn></msqrt>",
            "0,0,120,110 0,0,120,110 60,30,50,50",
        ),
        (
            r#"<msqrt><mspace width="10px" height="100px" depth="20px"/></msqrt>"#,
            "0,0,80,210 0,0,80,210 70,30,10,120",
        ),
        (
            "<mroot><mn>x</mn><mn>x</mn></mroot>",
            "0,0,140,110 0,0,140,110 80,30,50,50 20,37.5,12.5,12.5",
        ),
        (
            "<msub><mn>x</mn><mn>d</mn></msub>",
            "0,0,80,70 0,0,80,70 0,0,50,50 50,30,25,40",
        ),
        (
            "<msup><mn>x</mn><mn>g</mn></msup>",
            "0,0,80,65 0,0,80,65 0,15,50,50 50,0,25,35",
        ),
        (
            "<msubsup><mn>x</mn><mn>d</mn><mn>gx</mn></msubsup>",
            "0,0,105,95 0,0,105,95 0,25,50,50 50,55,25,40 50,0,50,35",
        ),
        (
            r#"<mstyle displaystyle="true"><msubsup><mo>∫</mo><mn>x</mn><mn>x</mn></msubsup></mstyle>"#,
            "0,0,123.3,210 16.7,0,90,210 16.7,0,90,210 16.7,0,60,200 56.7,185,25,25 76.7,5,25,25",
        ),
        (
            "<mmultiscripts><mn>x</mn><mn>d</mn><none/><mprescripts/><none/><mn>g</mn></mmultiscripts>",
            "0,0,110,85 0,0,110,85 30,15,50,50 80,45,25,40 80,25,0,0 30,65,0,0 30,85,0,0 5,0,25,35",
        ),
        (
            "<munder><mn>x</mn><mn>d</mn></munder>",
            "0,0,50,120 0,0,50,120 0,0,50,50 12.5,70,25,40",
        ),
        (
            "<mover><mn>x</mn><mn>d</mn></mover>",
            "0,0,50,120 0,0,50,120 0,70,50,50 12.5,10,25,40",
        ),
        (
            r#"<mover accent="true"><mn>x</mn><mo>^</mo></mover>"#,
            "0,0,50,80 0,0,50,80 0,30,50,50 0,10,50,20",
        ),
        (
            r#"<mstyle displaystyle="true"><munderover><mo>∑</mo><mn>x</mn><mn>d</mn></munderover></mstyle>"#,
            "0,0,153.3,320 16.7,0,120,320 16.7,0,120,320 16.7,60,120,200 64.2,295,25,25 64.2,0,25,40",
        ),
        (
            "<munderover><mo>∑</mo><mn>x</mn><mn>d</mn></munderover>",
            "0,0,143.3,120 16.7,0,110,120 16.7,10,80,100 96.7,95,25,25 96.7,0,25,40",
        ),
        (
            r#"<mpadded width="100px" height="30px" depth="10px" lspace="5px" voffset="4px"><mn>x</mn></mpadded>"#,
            "0,0,100,40 0,0,100,40 5,-24,50,50",
        ),
        (
            r#"<mn>x</mn><mspace width="20px" height="100px" depth="10px"/>"#,
            "0,0,70,110 0,50,50,50 50,0,20,110",
        ),
        (
            "<mrow><mo>=</mo></mrow><mn>x</mn>",
            "0,0,165.5,50 27.8,10,60,40 27.8,10,60,20 115.5,0,50,50",
        ),
        (
            r#"<mtable><mtr><mtd columnspan="2"><mn>x</mn></mtd></mtr><mtr><mtd><mn>d</mn></mtd><mtd><mn>x</mn></mtd></mtr></mtable>"#,
            "0,0,260,230 0,0,260,230 0,0,260,100 0,0,260,100 105,25,50,50 0,100,260,130 0,100,130,130 40,125,50,80 130,100,130,130 170,155,50,50",
        ),
        (
            r#"<mrow><mo>(</mo><mspace height="150px" depth="20px"/></mrow>"#,
            "0,0,50,240 0,0,50,240 0,0,50,240 50,0,0,170",
        ),
        (
            "<mrow><mrow></mrow><mo>=</mo></mrow><mn>x</mn>",
            "0,0,165.5,50 27.8,10,60,40 27.8,50,0,0 27.8,10,60,20 115.5,0,50,50",
        ),
        (
            r#"<mfrac style="width:20px"><mn>x</mn><mn>gx</mn></mfrac>"#,
            "0,0,22,110 0,0,22,110 -1.5,0,25,25 -14,75,50,35",
        ),
        (
            r#"<mfrac style="width:200px"><mn>x</mn><mn>gx</mn></mfrac>"#,
            "0,0,202,110 0,0,202,110 88.5,0,25,25 76,75,50,35",
        ),
        (
            r#"<munder style="width:20px"><mn>x</mn><mn>d</mn></munder>"#,
            "0,0,20,120 0,0,20,120 -15,0,50,50 -2.5,70,25,40",
        ),
        (
            r#"<mn style="width:80px;height:70px">x</mn><mn style="padding:5px">x</mn>"#,
            "0,0,140,75 0,5,80,70 80,0,60,60",
        ),
    ]);
}

/// An arrow over or under something is as wide as that, also with something about it
#[test]
fn an_operator_stretches_across_within_others() {
    let width = |html: &str| {
        let doc = load(&format!("<math>{html}</math>"));
        let mo = doc.query_selector("mo").unwrap().unwrap();
        doc.get_client_bounding_rect(mo).unwrap().width
    };
    let base = r#"<mspace width="300px" height="10px"/>"#;
    let arrow = r#"<mo lspace="0" rspace="0" stretchy="true">→</mo>"#;
    let widths = [
        arrow.to_owned(),
        format!("<mover>{base}{arrow}</mover>"),
        format!("<mover>{base}<munder>{arrow}<mspace/></munder></mover>"),
        // (two are no operator with something about it)
        format!("<mover>{base}<mrow>{arrow}{arrow}</mrow></mover>"),
    ];
    assert_eq!(
        widths.map(|html| width(&html).round()),
        [100.0, 300.0, 300.0, 50.0]
    );
}

/// A token that gets an element in it is a block container, as one written with it
#[test]
fn a_token_that_changes_is_as_high_as_a_new_one() {
    let heights = |doc: &BaseDocument| rects(doc).iter().map(|rect| rect[3]).collect::<Vec<_>>();
    let mut doc = load("<math><mtext>x</mtext><mn>x</mn></math>");
    let token = doc.query_selector("mtext").unwrap().unwrap();
    let before = heights(&doc);
    {
        let mut change = doc.mutate();
        let span = change.create_element(crate::qual_name!("span", html), vec![]);
        change.append_children(token, &[span]);
    }
    doc.resolve(0.0);
    let new = load("<math><mtext>x<span></span></mtext><mn>x</mn></math>");
    assert_eq!(rects(&doc), rects(&new));
    assert_ne!(heights(&doc)[1], before[1]);
}

/// What is in an `<mspace>` has no box
#[test]
fn a_space_holds_nothing() {
    let doc = load(r#"<math><mspace width="10px" height="20px"><mn>x</mn></mspace></math>"#);
    let space = doc.query_selector("mspace").unwrap().unwrap();
    assert!(doc.nodes[space].is_math_space());
    assert!(
        doc.nodes[space]
            .layout_children
            .borrow()
            .iter()
            .flatten()
            .next()
            .is_none()
    );
    assert_eq!(rects(&doc)[1], [0.0, 0.0, 10.0, 20.0]);
}
