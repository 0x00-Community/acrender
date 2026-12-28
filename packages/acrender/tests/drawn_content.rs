//! acrender: gradients in `content` and `list-style-image`. They have no size of their own; where they are and how
//! large was measured in Chrome 159
mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::Shape as _;

const G: &str = "linear-gradient(red, blue)";

/// Where the gradients of a page are, as x, y, width and height
fn gradients(css: &str, body: &str) -> Vec<[f64; 4]> {
    let mut doc = support::resolved(&format!(
        "<!DOCTYPE html><style>body {{ margin: 0; font: 20px/30px sans-serif }} {css}</style>{body}"
    ));
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let drawn = scene.commands.iter().filter_map(|command| match command {
        RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Gradient(_)) => {
            let bounds = fill
                .transform
                .transform_rect_bbox(fill.shape.bounding_box());
            Some([bounds.x0, bounds.y0, bounds.width(), bounds.height()])
        }
        _ => None,
    });
    drawn.collect()
}

#[test]
fn a_gradient_takes_the_place_of_what_is_in_an_element() {
    let of = |css: &str| {
        gradients(
            &format!("b {{ display: block; content: {G}; {css} }}"),
            "<b>x</b>",
        )
    };
    assert_eq!(of("width: 50px; height: 20px"), [[0.0, 0.0, 50.0, 20.0]]);
    assert_eq!(
        of("width: 60px; aspect-ratio: 2; padding: 5px"),
        [[5.0, 5.0, 60.0, 30.0]]
    );
    for css in ["", "width: 60px", "height: 60px"] {
        assert_eq!(of(css).len(), 0, "{css}: it has no size of its own");
    }
}

#[test]
fn a_gradient_is_as_large_as_the_pseudo_element_it_is_in() {
    let of = |css: &str, content: &str| {
        gradients(
            &format!("b::before {{ display: block; {css}; content: {content} }}"),
            "<b></b>",
        )
    };
    assert_eq!(
        of("width: 100px; height: 100px", G),
        [[0.0, 0.0, 100.0, 100.0]]
    );
    let padded = of(
        "width: 50px; height: 20px; padding: 5px; box-sizing: border-box",
        G,
    );
    assert_eq!(padded.len(), 1);
    assert_eq!((padded[0][0], &padded[0][2..]), (5.0, &[40.0, 10.0][..]));
    let between = of("width: 50px; height: 20px", &format!("'x' {G} 'y'"));
    assert_eq!(between.len(), 1);
    assert_eq!(between[0][2..], [50.0, 20.0]);
    assert_eq!(of("width: 50%", G).len(), 0, "it has no height");
}

#[test]
fn a_gradient_that_marks_an_item_is_half_as_high_as_its_font() {
    let of = |css: &str| {
        let item = format!("li {{ margin-left: 100px; list-style-image: {G} }}");
        gradients(&format!("{item} {css}"), "<li>x")
    };
    let [[x, _, width, height]] = of("")[..] else {
        panic!("one gradient");
    };
    assert_eq!(width, height);
    assert!((8.0..11.0).contains(&width), "of 20px text: {width}");
    assert!((x + width + 7.0 - 100.0).abs() < 1.0, "{x}");
    let [[_, _, large, _]] = of("li::marker { font-size: 40px }")[..] else {
        panic!("one gradient");
    };
    assert!((large - 2.0 * width).abs() <= 1.0, "{large}");
    let [[x, ..]] = of("li { list-style-position: inside }")[..] else {
        panic!("one gradient");
    };
    assert_eq!(x, 100.0);
}
