mod support;

use acde_scene::{RenderCommand, Scene};
use kurbo::Point;

/// The baselines (device px) of the glyph runs in the scene of `html`, from the left
fn baselines(html: &str) -> Vec<(f64, f64)> {
    let mut doc = support::resolved(html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let mut runs: Vec<(f64, f64)> = scene
        .commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::GlyphRun(run) => {
                let glyph = run.glyphs.first()?;
                let at = run.transform * Point::new(glyph.x as f64, glyph.y as f64);
                Some((at.x, at.y))
            }
            _ => None,
        })
        .collect();
    runs.sort_by(|a, b| a.0.total_cmp(&b.0));
    runs
}

/// Chrome 159 draws the outside marker of an empty list item on the baseline of a line of the
/// item's own font and line height at the top of its content box, where the first line of text
/// would put it: an empty `<li>` and one holding `x` have their squares at the same height
/// (y 38..42 at 16px/20px Go Mono in a list after 30px). acrender drew it on the baseline of the
/// marker's own line in the bundled bullet font, off by the difference of the two fonts' half
/// leading
#[test]
fn an_empty_items_marker_sits_where_a_first_line_would_put_it() {
    let page = |text: &str| {
        format!(
            "<style>body {{ margin: 0; font: 32px/40px monospace }} \
             ul {{ margin: 0; padding-left: 80px }}</style><ul><li>{text}</li></ul>"
        )
    };
    let (empty, text) = (baselines(&page("")), baselines(&page("x")));
    assert_eq!(empty.len(), 1, "the marker alone: {empty:?}");
    assert_eq!(text.len(), 2, "the marker and the text: {text:?}");
    assert_eq!(empty[0], text[0], "the marker of the empty item");
}
