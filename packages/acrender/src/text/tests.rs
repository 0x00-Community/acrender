//! acrender: what drawing the lines of nested inline elements costs
#[path = "../../tests/support/mod.rs"]
mod support;

use acde_scene::Scene;

/// The steps (see `steps`) drawing one line of `depth` nested spans in `style`, each holding a
/// word and the next, takes
fn steps(style: &str, depth: usize) -> usize {
    let open = format!("<span style='{style}'>ab ").repeat(depth);
    let close = "</span>".repeat(depth);
    let html = format!(
        "<style>body {{ font: 16px/20px monospace; white-space: nowrap }}</style>\
         <div><span style='opacity: .5'>{open}x{close}</span></div>"
    );
    let mut doc = support::load(&html, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    super::steps::take();
    let mut scene = Scene::new();
    crate::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    super::steps::take()
}

/// Each run of a line stretches the pieces of all the inline elements it is in, and its
/// decorations are those of all of them: done run by run, the spans' depth per run. Drawing a
/// line of nested spans takes a step or a few per span, however deep they nest (twice the spans,
/// twice the steps); it took a walk up to the inline root per run, and (with edges or a
/// background) a step per open span per run
#[test]
fn nested_spans_cost_steps_in_proportion_to_them() {
    for style in [
        "padding: 1px",
        "background: yellow; padding: 1px",
        "background: yellow",
        "outline: 1px solid red",
        "outline: 1px solid red; padding: 1px",
        "text-decoration: underline",
        "vertical-align: 1px; background: yellow",
    ] {
        let (half, whole) = (steps(style, 200), steps(style, 400));
        assert!(
            whole <= half * 2 + 50,
            "{style}: {half} steps for 200 spans, {whole} for 400"
        );
    }
}
