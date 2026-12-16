mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

/// The bounds (device px) of the solid fills and strokes of colour `rgb` acrender paints for `doc`
fn fills(doc: &mut acdom::BaseDocument, scale: f32, rgb: [u8; 3]) -> Vec<Rect> {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, scale as f64, 400, 400, 0, 0);
    let mut rects: Vec<Rect> = scene
        .commands
        .iter()
        .filter_map(|command| {
            let (brush, bounds) = match command {
                RenderCommand::Fill(f) => {
                    (&f.brush, (f.transform * f.shape.clone()).bounding_box())
                }
                RenderCommand::Stroke(s) => {
                    (&s.brush, (s.transform * s.shape.clone()).bounding_box())
                }
                _ => return None,
            };
            let Paint::Solid(color) = brush else {
                return None;
            };
            let c = color.to_rgba8();
            ([c.r, c.g, c.b] == rgb).then_some(bounds)
        })
        .collect();
    rects.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    rects
}

/// Chrome 159 takes the collapsible white space a line ends with out of the line: a wrapped
/// span's background and underline stop at its last glyph on each line (on its first in an RTL
/// block, where that white space hangs on the left), while preserved white space hanging there
/// (`pre-wrap`) keeps them. Whatever the font, each line's painted background and underline span
/// the span's fragments on that line (the fragments are checked against Chrome in acdom);
/// acrender painted both over the white space
#[test]
fn white_space_a_line_ends_with_has_no_background_or_underline() {
    let blocks = [
        ("", false),
        (" dir=rtl", false),
        (" style='white-space: pre-wrap'", true),
    ];
    for scale in [1.0f32, 2.0] {
        for (attrs, preserved) in blocks {
            let html = format!(
                "<style>body {{ margin: 0; font: 16px/20px sans-serif }} div {{ width: 120px; padding: 10px }} \
                 span {{ background: rgb(0, 200, 0); text-decoration: underline rgb(200, 0, 200) }}</style>\
                 <div{attrs}><span id=s>aa bb cc dd ee hh kk ll nn oo rr ss tt uu</span></div>"
            );
            let mut doc = support::load(&html, support::config(400, 400, scale, None));
            doc.resolve(0.0);
            let span = support::by_id(&doc, "s");
            // the span's fragments, one stretch a line (a preserved hanging space is a fragment of
            // its own on its line)
            let mut lines: Vec<(f64, f64, f64)> = Vec::new();
            for r in doc.node_client_rects(span) {
                let (x0, x1) = (r.x * scale as f64, (r.x + r.width) * scale as f64);
                match lines.last_mut().filter(|(y, ..)| *y == r.y) {
                    Some((_, l, h)) => (*l, *h) = (l.min(x0), h.max(x1)),
                    None => lines.push((r.y, x0, x1)),
                }
            }
            let fragments = doc.node_client_rects(span).len();
            assert!(lines.len() > 2, "{attrs}: it wraps at {scale}");
            assert_eq!(
                fragments > lines.len(),
                preserved,
                "{attrs}: hanging spaces of their own at {scale}"
            );
            for (what, rgb) in [("background", [0, 200, 0]), ("underline", [200, 0, 200])] {
                let painted = fills(&mut doc, scale, rgb);
                assert_eq!(
                    painted.len(),
                    lines.len(),
                    "{attrs} {what} at {scale}: {painted:?}"
                );
                for (p, (_, x0, x1)) in painted.iter().zip(&lines) {
                    assert!(
                        (p.x0 - x0).abs() < 0.51 && (p.x1 - x1).abs() < 0.51,
                        "{attrs} {what} at {scale}: {p:?} for {x0}..{x1}"
                    );
                }
            }
        }
    }
}
