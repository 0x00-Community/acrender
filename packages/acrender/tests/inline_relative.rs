mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

/// Where each command of one solid colour paints (device px): a fill's or stroke's bounds, a
/// glyph run's first glyph origin; glyph runs and the rest kept apart
fn painted(html: &str, scale: f32) -> Vec<(bool, [u8; 3], Rect)> {
    let mut doc = support::load(html, support::config(400, 300, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, scale as f64, 400, 300, 0, 0);
    let rgb = |paint: &Paint| match paint {
        Paint::Solid(color) => {
            let c = color.to_rgba8();
            Some([c.r, c.g, c.b])
        }
        _ => None,
    };
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(f) => Some((
                false,
                rgb(&f.brush)?,
                (f.transform * f.shape.clone()).bounding_box(),
            )),
            RenderCommand::Stroke(s) => Some((
                false,
                rgb(&s.brush)?,
                (s.transform * s.shape.clone()).bounding_box(),
            )),
            RenderCommand::GlyphRun(g) => {
                let glyph = g.glyphs.first()?;
                let at = g.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64);
                Some((true, rgb(&g.brush)?, Rect::from_points(at, at)))
            }
            _ => None,
        })
        .collect()
}

fn page(offsets: &str) -> String {
    format!(
        "<style>body {{ margin: 0; font: 16px/20px sans-serif }} .m {{ position: relative; {offsets} }}</style>\
         <p>aa <span class=m style='color: rgb(255, 0, 0); background: rgb(0, 255, 0); text-decoration: underline'>bbbb</span> cc</p>\
         <p>aa <span class=m style='color: rgb(0, 0, 128); border: 2px solid rgb(0, 0, 255); padding: 0 3px; background: rgb(0, 128, 128)'>bbbb</span> cc</p>\
         <p>aa <span style='color: rgb(64, 64, 64); text-decoration: underline rgb(255, 0, 255)'>xx <span class=m style='color: rgb(128, 0, 0)'>yy</span> zz</span></p>"
    )
}

/// Chrome 159 draws a relatively positioned span moved by its offsets: its text, its background
/// (with or without padding and borders, which move with it), its underline, and the piece of
/// an ancestor's underline under it, while the rest of that underline stays; acrender drew it
/// where it would be without them
#[test]
fn a_relatively_positioned_span_is_drawn_moved() {
    for scale in [1.0, 2.0] {
        let still = painted(&page(""), scale);
        let moved = painted(&page("left: 7px; top: 5px"), scale);
        let (dx, dy) = (7.0 * scale as f64, 5.0 * scale as f64);
        let find = |list: &[(bool, [u8; 3], Rect)], text: bool, rgb: [u8; 3]| -> Vec<Rect> {
            list.iter()
                .filter(|(t, c, _)| *t == text && *c == rgb)
                .map(|(.., r)| *r)
                .collect()
        };
        let moves = |text: bool, rgb: [u8; 3], what: &str| {
            let (a, b) = (find(&still, text, rgb), find(&moved, text, rgb));
            assert!(
                !a.is_empty() && a.len() == b.len(),
                "{what} at {scale}: {a:?} {b:?}"
            );
            for (a, b) in a.iter().zip(&b) {
                let (ax, ay) = (b.x0 - a.x0, b.y0 - a.y0);
                assert!(
                    (ax - dx).abs() < 0.51 && (ay - dy).abs() < 0.51,
                    "{what} at {scale}: {a:?} -> {b:?}"
                );
                assert!(
                    (b.width() - a.width()).abs() < 0.51 && (b.height() - a.height()).abs() < 0.51,
                    "{what}"
                );
            }
        };
        moves(true, [255, 0, 0], "text");
        moves(false, [0, 255, 0], "background");
        moves(false, [255, 0, 0], "underline");
        moves(true, [0, 0, 128], "text with edges");
        moves(false, [0, 128, 128], "background with edges");
        moves(false, [0, 0, 255], "border");
        moves(true, [128, 0, 0], "inner text");
        let (a, b) = (
            find(&still, false, [255, 0, 255]),
            find(&moved, false, [255, 0, 255]),
        );
        let same = |r: &Rect| {
            a.iter()
                .any(|s| (s.x0 - r.x0).abs() < 0.01 && (s.y0 - r.y0).abs() < 0.01)
        };
        assert_eq!(
            b.iter().filter(|r| !same(r)).count(),
            1,
            "one piece moved at {scale}: {a:?} {b:?}"
        );
        let piece = b.iter().find(|r| !same(r)).unwrap();
        assert!(
            (piece.y0 - a[0].y0 - dy).abs() < 0.51,
            "under the moved text at {scale}"
        );
    }
}
