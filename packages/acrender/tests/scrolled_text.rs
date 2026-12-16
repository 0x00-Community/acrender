mod support;

use acde_scene::{Paint, RenderCommand, Scene};

/// The y (device px) of the first glyph of each glyph run of `rgb` text, with the element `id`
/// scrolled down by `scroll`
fn runs(html: &str, id: &str, scroll: f64, rgb: [u8; 3]) -> Vec<f64> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let node = doc.get_element_by_id(id).unwrap();
    doc.scroll_to(node, 0.0, scroll, acdom::ScrollBehavior::Instant);
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(g) => {
                let Paint::Solid(color) = &g.brush else {
                    return None;
                };
                let c = color.to_rgba8();
                let glyph = g.glyphs.first()?;
                ([c.r, c.g, c.b] == rgb)
                    .then(|| (g.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64)).y)
            }
            _ => None,
        })
        .collect()
}

/// Chrome 159 moves the text of a scroll container (its own lines, and a relatively positioned
/// span in them) up by what it is scrolled: scrolled down 20px, the second of its 20px lines is
/// where the first was. acrender moved its own lines by twice that, and the positioned span not
/// at all
#[test]
fn a_scrolled_box_moves_its_lines_by_its_scroll() {
    const TEXT: [u8; 3] = [0, 0, 0];
    const SPAN: [u8; 3] = [200, 0, 0];
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
         <div id=s style='overflow: hidden; height: 40px; width: 200px'>aa<br>bb<br>\
         <span style='position: relative; left: 2px; color: rgb(200, 0, 0)'>cc</span><br>dd<br>ee</div>";
    let still = runs(html, "s", 0.0, TEXT);
    let moved = runs(html, "s", 20.0, TEXT);
    assert_eq!(still.len(), moved.len(), "{still:?} {moved:?}");
    for (a, b) in still.iter().zip(&moved) {
        assert!(
            (a - b - 20.0).abs() < 0.01,
            "moved up 20px: {still:?} {moved:?}"
        );
    }
    let (still, moved) = (runs(html, "s", 0.0, SPAN), runs(html, "s", 20.0, SPAN));
    assert!(
        !still.is_empty() && (still[0] - moved[0] - 20.0).abs() < 0.01,
        "the positioned span too: {still:?} {moved:?}"
    );
}
