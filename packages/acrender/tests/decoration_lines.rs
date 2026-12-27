//! acrender: where the lines of `text-decoration` are, and what is left out of them
//! (`text-decoration-skip-ink`). What is expected was measured in Chrome 159
mod support;

use acde_scene::{RenderCommand, Scene};
use kurbo::Shape as _;

/// The strokes of the page's decorations: `(x0, x1, top, bottom)`, and the text's baseline
fn lines(css: &str, text: &str) -> (Vec<(f64, f64, f64, f64)>, f64) {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0; font: 40px/60px sans-serif }} \
         p {{ margin: 0; width: max-content; {css} }}</style><p>{text}</p>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 1600, 600, 0, 0);
    let mut baseline = 0.0;
    let mut found = Vec::new();
    for command in &scene.commands {
        match command {
            RenderCommand::GlyphRun(run) => baseline = f64::from(run.glyphs[0].y),
            RenderCommand::Stroke(stroke) => {
                let line = stroke.shape.bounding_box();
                let half = stroke.style.width / 2.0;
                found.push((line.x0, line.x1, line.y0 - half, line.y1 + half));
            }
            _ => {}
        }
    }
    (found, baseline)
}

/// The top and bottom of the only line, from the (rounded) baseline
fn place(css: &str) -> (f64, f64) {
    let (lines, baseline) = lines(css, "HH");
    let [(_, _, top, bottom)] = lines[..] else {
        panic!("{css}: {lines:?}");
    };
    assert_eq!((top.fract(), bottom.fract()), (0.0, 0.0), "{css}");
    (top - baseline.round(), bottom - baseline.round())
}

#[test]
fn an_underline_is_half_its_thickness_under_the_baseline() {
    for (css, wanted) in [
        ("text-decoration: underline", (2.0, 6.0)),
        ("text-decoration: underline; font-size: 16px", (1.0, 2.0)),
        ("text-decoration: underline; font-size: 9px", (1.0, 2.0)),
        ("text-decoration: underline; font-size: 24px", (2.0, 4.0)),
        ("text-decoration: underline; font-size: 45px", (3.0, 7.0)),
        ("text-decoration: underline 5px", (3.0, 8.0)),
        (
            "text-decoration: underline; text-underline-offset: 3px",
            (3.0, 7.0),
        ),
        (
            "text-decoration: underline; text-underline-offset: 0",
            (0.0, 4.0),
        ),
    ] {
        assert_eq!(place(css), wanted, "{css}");
    }
}

#[test]
fn underlines_are_left_out_around_the_glyphs_that_cross_them() {
    let count = |css: &str, text: &str| {
        lines(&format!("text-decoration: underline; {css}"), text)
            .0
            .len()
    };
    assert_eq!(count("", "HHH"), 1);
    assert_eq!(count("", "HgH"), 2);
    assert_eq!(count("", "HgHpH"), 3);
    assert_eq!(count("text-decoration-skip-ink: none", "HgHpH"), 1);
    // a line lower than the glyphs reach crosses none
    assert_eq!(count("text-underline-offset: 30px", "HgHpH"), 1);
    // lines through the text go through it
    let through = lines("text-decoration: line-through", "HgHpH").0;
    assert_eq!(through.len(), 1);
}

#[test]
fn the_gap_is_as_wide_as_the_line_is_thick_on_each_side() {
    let gap = |thickness: f64| {
        let css = format!("text-decoration: underline {thickness}px; text-underline-offset: 5px");
        let lines = lines(&css, "HpH").0;
        assert_eq!(lines.len(), 2, "{lines:?}");
        lines[1].0 - lines[0].1
    };
    // the stem of the p is as wide in both
    assert!((gap(3.0) - gap(1.0) - 4.0).abs() < 0.01);
}

/// `auto` goes through ideographs, whose strokes reach under the baseline everywhere
#[test]
fn auto_does_not_skip_east_asian_glyphs() {
    let count = |skip: &str| {
        let css = format!("text-decoration: underline; text-decoration-skip-ink: {skip}");
        lines(&css, "漢字の線").0.len()
    };
    assert_eq!(count("auto"), 1);
    assert_eq!(count("none"), 1);
}

#[test]
fn a_wave_and_dots_are_clipped_to_the_line() {
    let commands = |style: &str| {
        let html = format!(
            "<!DOCTYPE html><style>body {{ margin: 0; font: 40px/60px sans-serif }} \
             p {{ margin: 0; text-decoration: underline {style} }}</style><p>HgH</p>"
        );
        let mut doc = support::resolved(&html);
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
        scene.commands
    };
    let layers = |commands: &[RenderCommand]| {
        let is = |c: &&RenderCommand| matches!(c, RenderCommand::PushClipLayer(_));
        commands.iter().filter(is).count()
    };
    assert_eq!(layers(&commands("solid")), 0);
    assert_eq!(layers(&commands("wavy")), layers(&commands("dotted")));
    assert!(layers(&commands("wavy")) > 0);
}

#[test]
fn the_line_under_a_ruby_base_is_as_wide_as_its_annotation() {
    let across = |text: &str| {
        let lines = lines("text-decoration: none", text).0;
        let [(x0, x1, _, _)] = lines[..] else {
            panic!("{text}: {lines:?}");
        };
        (x0, x1)
    };
    let near = |(x0, x1): (f64, f64), (y0, y1): (f64, f64)| {
        assert!((x0 - y0).abs() < 1.0 && (x1 - y1).abs() < 1.0, "{x0} {x1}");
    };
    let (_, four) = across("<u>HHHH</u>");
    let ruby = "<ruby>H<rt>HHHHHHHH</rt></ruby>";
    near(across(&format!("<u>{ruby}</u>")), (0.0, four));
    // over the text next to it too, by half the size of the annotation
    let before = across("<u>HH</u>").1;
    near(
        across(&format!("HH<u>{ruby}</u>HH")),
        (before - 10.0, before - 10.0 + four),
    );
    // (what is only in the base is not wider than that is)
    let (x0, x1) = across("<ruby><u>H</u><rt>HHHHHHHH</rt></ruby>");
    near((x0, x1), (four * 0.375, four * 0.625));
}
