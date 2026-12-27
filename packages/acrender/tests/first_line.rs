//! acrender: how the first line of a block with `::first-line` paints: as in Chrome 159, in its
//! color, over a background as wide as its text, with a line under it.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

#[derive(Debug, PartialEq)]
enum Drawn {
    Fill([u8; 3]),
    Line([u8; 3]),
    Text([u8; 3]),
}

fn painted(html: &str) -> Vec<(Drawn, Rect)> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    let rgb = |brush: &Paint| match brush {
        Paint::Solid(color) => {
            let color = color.to_rgba8();
            Some([color.r, color.g, color.b])
        }
        _ => None,
    };
    let drawn = |command: &RenderCommand| match command {
        RenderCommand::Fill(fill) => {
            let bounds = (fill.transform * fill.shape.clone()).bounding_box();
            Some((Drawn::Fill(rgb(&fill.brush)?), bounds))
        }
        RenderCommand::Stroke(stroke) => {
            let bounds = (stroke.transform * stroke.shape.clone()).bounding_box();
            Some((Drawn::Line(rgb(&stroke.brush)?), bounds))
        }
        RenderCommand::GlyphRun(run) => {
            let at = kurbo::Point::new(run.glyphs[0].x.into(), run.glyphs[0].y.into());
            let at = run.transform * at;
            Some((Drawn::Text(rgb(&run.brush)?), Rect::from_points(at, at)))
        }
        _ => None,
    };
    scene.commands.iter().filter_map(drawn).collect()
}

const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const BLACK: [u8; 3] = [0, 0, 0];

#[test]
fn a_first_line_paints_in_its_own_style() {
    let css = "body { margin: 0; font: 20px/30px monospace; color: black } \
        #a::first-line { color: rgb(0, 0, 255); background: rgb(255, 0, 0); text-decoration: underline }";
    let html = format!("<style>{css}</style><div id=a>aa <i>bb</i> cc<br>dd <i>ee</i></div>");
    let painted = painted(&html);
    let of = |what: Drawn| -> Vec<Rect> {
        let same = painted.iter().filter(|(drawn, _)| *drawn == what);
        same.map(|(_, bounds)| *bounds).collect()
    };
    let (backgrounds, first) = (of(Drawn::Fill(RED)), of(Drawn::Text(BLUE)));
    let [background] = backgrounds[..] else {
        panic!("one background: {painted:?}");
    };
    // 8 characters of a monospace font at 20px
    assert!(
        (90.0..104.0).contains(&background.width()),
        "{background:?}"
    );
    assert!(
        background.x0 == 0.0 && background.y1 < 31.0,
        "{background:?}"
    );
    assert!(
        first.len() >= 3 && first.iter().all(|at| at.y0 < 30.0),
        "{painted:?}"
    );
    let rest = of(Drawn::Text(BLACK));
    assert!(
        rest.len() >= 2 && rest.iter().all(|at| at.y0 > 30.0),
        "{painted:?}"
    );
    let underline = of(Drawn::Line(BLUE));
    assert!(!underline.is_empty(), "{painted:?}");
    assert!(underline.iter().all(|line| line.y1 < 30.0), "{painted:?}");
    assert!(of(Drawn::Line(BLACK)).is_empty(), "{painted:?}");
    let covered: f64 = underline.iter().map(Rect::width).sum();
    assert!((covered - background.width()).abs() < 2.0, "{painted:?}");
}
