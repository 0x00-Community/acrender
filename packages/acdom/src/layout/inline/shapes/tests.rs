use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig};

const STYLE: &str = "body { margin: 0; width: 200px; font: 0/20px monospace } \
                     i { display: inline-block; width: 70px; height: 20px; vertical-align: top } \
                     #f { float: left; width: 100px; height: 100px }";

fn page(html: &str) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        net_provider: Some(std::sync::Arc::new(crate::moving::tests::Data)),
        ..DocumentConfig::default()
    };
    let html = format!("<!DOCTYPE html><style>{STYLE}</style>{html}");
    let mut doc = crate::test_html::load(&html, config);
    doc.resolve(0.0);
    // (with the images that came at once)
    doc.resolve(0.0);
    doc
}

/// Where the boxes of `doc` are, in whole pixels
fn boxes(doc: &BaseDocument) -> String {
    let found = doc.query_selector_all("i").unwrap();
    let place = |id: &crate::NodeId| {
        let at = doc.nodes[*id].absolute_position(0.0, 0.0);
        format!("{} {}", at.x.round(), at.y)
    };
    found.iter().map(place).collect::<Vec<_>>().join(", ")
}

/// Where Chrome has nine boxes, `70px` by `20px`, beside a float with the style `css`
#[track_caller]
fn check(cases: &[(&str, &str)]) {
    for (css, expected) in cases {
        let doc = page(&format!(
            "<div id=f style=\"{css}\"></div>{}",
            "<i></i> ".repeat(9)
        ));
        assert_eq!(boxes(&doc), *expected, "{css}");
    }
}

#[test]
fn lines_go_around_basic_shapes() {
    check(&[
        (
            "shape-outside: circle()",
            "90 0, 99 20, 100 40, 99 60, 90 80, 0 100, 70 100, 0 120, 70 120",
        ),
        (
            "shape-outside: circle(30px at 40px 40px)",
            "62 0, 70 20, 70 40, 62 60, 0 80, 70 80, 0 100, 70 100, 0 120",
        ),
        (
            "shape-outside: ellipse(20px 50px at 50% 50%)",
            "66 0, 70 20, 70 40, 70 60, 66 80, 0 100, 70 100, 0 120, 70 120",
        ),
        (
            "shape-outside: inset(20px 40px 20px 0)",
            "0 0, 70 0, 60 20, 130 20, 60 40, 130 40, 60 60, 130 60, 0 80",
        ),
        (
            "shape-outside: polygon(0 0, 100px 100px, 0 100px)",
            "20 0, 90 0, 40 20, 110 20, 60 40, 130 40, 80 60, 100 80, 0 100",
        ),
        (
            "float: right; shape-outside: polygon(0 0, 100px 0, 100px 100px)",
            "0 0, 0 20, 0 40, 70 40, 0 60, 70 60, 0 80, 70 80, 0 100",
        ),
    ]);
}

#[test]
fn lines_go_around_the_corners_of_a_box() {
    check(&[
        (
            "margin: 10px; border-radius: 50%; shape-outside: border-box",
            "90 0, 106 20, 110 40, 110 60, 106 80, 90 100, 0 120, 70 120, 0 140",
        ),
        (
            "margin: 10px; border-radius: 50%; shape-outside: margin-box",
            "105 0, 117 20, 120 40, 120 60, 117 80, 105 100, 0 120, 70 120, 0 140",
        ),
        // (Chrome does not make the radii smaller by the border, as CSS Backgrounds says)
        (
            "float: left; width: 60px; height: 60px; padding: 10px; border: 10px solid; border-radius: 50px 0; shape-outside: padding-box",
            "90 0, 90 20, 90 40, 89 60, 76 80, 0 100, 70 100, 0 120, 70 120",
        ),
        (
            "margin: 10px; border-radius: 50%; shape-outside: circle(50%) content-box",
            "90 0, 106 20, 110 40, 110 60, 106 80, 90 100, 0 120, 70 120, 0 140",
        ),
    ]);
}

#[test]
fn a_shape_has_a_margin() {
    check(&[
        (
            "shape-outside: circle(30px); shape-margin: 10px",
            "76 0, 89 20, 90 40, 89 60, 76 80, 0 100, 70 100, 0 120, 70 120",
        ),
        (
            "shape-outside: inset(40px 60px 40px 0); shape-margin: 5%",
            "0 0, 70 0, 50 20, 120 20, 50 40, 120 40, 50 60, 120 60, 0 80",
        ),
        (
            "shape-outside: polygon(0 0, 60px 0, 0 60px); shape-margin: 8px",
            "68 0, 51 20, 121 20, 31 40, 101 40, 11 60, 81 60, 0 80, 70 80",
        ),
        (
            "shape-outside: circle(45px); shape-margin: 40px",
            "100 0, 100 20, 100 40, 100 60, 100 80, 0 100, 70 100, 0 120, 70 120",
        ),
    ]);
}

#[test]
fn lines_go_around_what_an_image_shows() {
    check(&[
        (
            "shape-outside: linear-gradient(to right, black 50px, transparent 50px)",
            "50 0, 120 0, 50 20, 120 20, 50 40, 120 40, 50 60, 120 60, 50 80",
        ),
        (
            "shape-outside: linear-gradient(to right, black, transparent); shape-image-threshold: .7",
            "30 0, 100 0, 30 20, 100 20, 30 40, 100 40, 30 60, 100 60, 30 80",
        ),
        (
            "shape-outside: linear-gradient(to bottom, transparent 50px, black 50px)",
            "0 0, 70 0, 0 20, 70 20, 100 40, 100 60, 100 80, 0 100, 70 100",
        ),
        (
            "shape-outside: radial-gradient(circle, black 30px, transparent 30px)",
            "0 0, 70 0, 78 20, 80 40, 78 60, 0 80, 70 80, 0 100, 70 100",
        ),
        (
            "shape-outside: conic-gradient(transparent 180deg, black 180deg)",
            "50 0, 120 0, 50 20, 120 20, 50 40, 120 40, 50 60, 120 60, 50 80",
        ),
    ]);
}

#[cfg(feature = "svg")]
#[test]
fn lines_go_around_what_an_svg_image_shows() {
    let image = |body: &str| {
        format!(
            "shape-outside: url(&quot;data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 10 10'>{}</svg>&quot;)",
            body.replace('#', "%23")
        )
    };
    for (body, rest, expected) in [
        (
            "<circle cx='5' cy='5' r='4'/>",
            "",
            "77 0, 89 20, 90 40, 89 60, 77 80, 0 100, 70 100, 0 120, 70 120",
        ),
        (
            "<path d='M0 0H6V6H0Z' fill-opacity='.4'/><rect y='4' width='3' height='6'/>",
            "; shape-image-threshold: .5",
            "0 0, 70 0, 0 20, 70 20, 30 40, 100 40, 30 60, 100 60, 30 80",
        ),
        (
            "<g opacity='.4'><rect width='8' height='10'/><rect width='4' height='10'/></g>",
            "; shape-image-threshold: .5",
            "0 0, 70 0, 0 20, 70 20, 0 40, 70 40, 0 60, 70 60, 0 80",
        ),
        (
            "<path d='M2 0V10' stroke='red' stroke-width='2'/>",
            "",
            "30 0, 100 0, 30 20, 100 20, 30 40, 100 40, 30 60, 100 60, 30 80",
        ),
        (
            "<clipPath id='c'><rect width='5' height='5'/></clipPath><rect width='10' height='10' clip-path='url(#c)'/>",
            "",
            "50 0, 120 0, 50 20, 120 20, 50 40, 120 40, 0 60, 70 60, 0 80",
        ),
        (
            "<linearGradient id='g'><stop offset='.5'/><stop offset='.5' stop-opacity='0'/></linearGradient><rect width='10' height='10' fill='url(#g)'/>",
            "",
            "50 0, 120 0, 50 20, 120 20, 50 40, 120 40, 50 60, 120 60, 50 80",
        ),
        (
            "<path d='M0 0H8V8H0ZM2 2H6V6H2Z' fill-rule='evenodd' transform='translate(1 1)'/>",
            "",
            "90 0, 90 20, 90 40, 90 60, 90 80, 0 100, 70 100, 0 120, 70 120",
        ),
    ] {
        check(&[(&(image(body) + rest), expected)]);
    }
}
