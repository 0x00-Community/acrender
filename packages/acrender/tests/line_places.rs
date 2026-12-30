//! acrender: the whole pixels the lines of a paragraph are painted on: with the parts of a pixel that its
//! place and the heights of the lines before them have (measured in Chrome 159)
#[path = "support/mod.rs"]
mod support;

use acde_scene::{RenderCommand, Scene};

/// How far under the first line's baseline each one is painted, and the first line's under its box
fn baselines(margin: &str, height: &str) -> (Vec<f64>, f64) {
    let found = painted(margin, height, "a<br>b<br>c<br>d<br>e");
    let first = found[0];
    (found.iter().map(|y| y - first).collect(), first)
}

/// The baselines that the runs of `text` are painted on
fn painted(margin: &str, height: &str, text: &str) -> Vec<f64> {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0; font: 16px/{height} sans-serif }} \
         p {{ margin: {margin} 0 0 }}</style><p>{text}</p>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 600, 600, 0, 0);
    let mut found = Vec::new();
    for command in &scene.commands {
        if let RenderCommand::GlyphRun(run) = command {
            let [.., y] = run.transform.as_coeffs();
            found.push((y + f64::from(run.glyphs[0].y) + 0.5).floor());
        }
    }
    found
}

/// The box around the text comes to a whole pixel, and the text is as far under its top as it is
#[test]
fn text_is_with_the_box_it_is_in() {
    let code = |margin: &str, padding: &str| {
        let text = format!("a<b style='font-weight: 400; padding: {padding} 0 0'>b</b>");
        let lines = painted(margin, "20px", &text);
        lines[1] - lines[0]
    };
    assert_eq!(code("0", "2.75px"), 0.0);
    assert_eq!(code("0.4px", "2.75px"), 1.0);
    assert_eq!(code("0.4px", "2px"), 0.0);
    assert_eq!(code("0.6px", "2.25px"), -1.0);
}

#[test]
fn lines_are_on_the_pixel_nearest_to_where_they_are() {
    let under = |margin, height| baselines(margin, height).0;
    assert_eq!(under("0.3px", "19.2px"), [0.0, 20.0, 39.0, 58.0, 77.0]);
    assert_eq!(under("0", "19.2px"), [0.0, 19.0, 38.0, 58.0, 77.0]);
    assert_eq!(under("0", "18.5px"), [0.0, 19.0, 37.0, 56.0, 74.0]);
    assert_eq!(under("0.3px", "20px"), [0.0, 20.0, 40.0, 60.0, 80.0]);
}

#[test]
fn a_first_line_is_with_its_box() {
    let first = |margin| baselines(margin, "20px").1;
    assert_eq!(first("0.4px"), first("0"));
    assert_eq!(first("0.6px"), first("0") + 1.0);
    assert_eq!(first("1.4px"), first("0") + 1.0);
}
