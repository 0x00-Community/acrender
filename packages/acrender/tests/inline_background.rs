mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

/// The bounds (device px) of the fills of `rgb` in the scene of `html`, in scene order
fn fills(html: &str, rgb: [u8; 3]) -> Vec<Rect> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(f) => match &f.brush {
                Paint::Solid(color) => {
                    let c = color.to_rgba8();
                    ([c.r, c.g, c.b] == rgb).then(|| (f.transform * f.shape.clone()).bounding_box())
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The stretches of x the rects cover, merged where they touch (within half a pixel)
fn covered(rects: &[Rect]) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = rects.iter().map(|r| (r.x0, r.x1)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (x0, x1) in spans {
        match merged.last_mut() {
            Some(last) if x0 <= last.1 + 0.5 => last.1 = last.1.max(x1),
            _ => merged.push((x0, x1)),
        }
    }
    merged
}

const RED: [u8; 3] = [255, 0, 0];

/// Chrome 159 paints an inline element's background across the whole of its piece of a line,
/// under the elements in it too, and grown by its vertical padding: `aa<b>bb</b>cc` in a span
/// with a background is red from its first glyph to its last (pixel row 12 of the page in Go
/// Mono: red from x 0 to 57, none missing), and with `padding: 4px 0` 4px taller above and below
/// (bounding rect 26px tall, not 18). acrender filled the background under the span's own runs
/// only, leaving it out under the `b`, and without the padding, when the span had no inline
/// edges (no horizontal padding, margin, border or rounded corners)
#[test]
fn an_inline_background_covers_the_elements_in_it_and_its_vertical_padding() {
    let page = |style: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }} p {{ margin: 10px 0 }}</style>\
             <p><span style='background: rgb(255, 0, 0); {style}'>aa<b>bb</b>cc</span></p>"
        )
    };
    let plain = fills(&page(""), RED);
    let across = covered(&plain);
    assert_eq!(across.len(), 1, "no gap under the b: {plain:?}");
    let padded = fills(&page("padding: 4px 0"), RED);
    let top = |rects: &[Rect]| rects.iter().map(|r| r.y0).fold(f64::INFINITY, f64::min);
    let bottom = |rects: &[Rect]| rects.iter().map(|r| r.y1).fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (top(&plain) - top(&padded) - 4.0).abs() < 0.6
            && (bottom(&padded) - bottom(&plain) - 4.0).abs() < 0.6,
        "4px more above and below: {plain:?} {padded:?}"
    );
    assert_eq!(covered(&padded), across, "{padded:?}");
}

/// Chrome 159 paints a positioned span's background under the positioned spans in it too, where
/// their text would be without their offsets (pixel at x 150, y 25 of the same page as the
/// stacking test of `inline_relative`: red over the moved span's yellow); acrender left it out
/// there
#[test]
fn a_positioned_span_background_covers_the_positioned_spans_in_it() {
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif } \
         #o { position: relative; background: rgb(255, 0, 0) } \
         #n { position: relative; top: 10px; background: rgb(255, 255, 0) }</style>\
         <div>lead <span id=o>outer <span id=n>neg</span> end</span> tail</div>";
    let red = fills(html, RED);
    assert_eq!(
        covered(&red).len(),
        1,
        "no gap under the moved span: {red:?}"
    );
}

/// Chrome 159 paints a positioned span's background under a positioned span in it on a line the
/// outer span has nothing else on; acrender's layer of the outer span skipped that line
#[test]
fn a_positioned_span_background_follows_a_positioned_span_in_it_to_its_line() {
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif } div { width: 60px } \
         #o { position: relative; background: rgb(255, 0, 0) } \
         #n { position: relative; top: 10px }</style>\
         <div><span id=o>aaaa <span id=n>bbbb</span></span></div>";
    let red = fills(html, RED);
    let first = red.iter().map(|r| r.y0).fold(f64::INFINITY, f64::min);
    assert!(
        red.iter().any(|r| r.y0 >= first + 19.0),
        "red on the second line too: {red:?}"
    );
}

/// The first glyph run's baseline (device px) in the scene of `html`
fn baseline(html: &str) -> f64 {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .find_map(|command| match command {
            RenderCommand::GlyphRun(g) => {
                let glyph = g.glyphs.first()?;
                Some((g.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64)).y)
            }
            _ => None,
        })
        .unwrap()
}

/// Chrome 159 paints an inline element's background as tall as its own content area (its first
/// available font's ascent and descent about its baseline, as its client rect is), not as tall as
/// what it holds: a span at 16px with a 32px `b` in it, with or without padding at its sides, and
/// one holding only that `b`, are all 18px tall in Go Mono, 15px above the baseline and 3 below, as a
/// span of 16px text alone does (their lines' baselines differ). acrender grew the background to
/// the 32px text
#[test]
fn an_inline_background_is_as_tall_as_its_own_font() {
    let page = |span: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }} p {{ line-height: 60px }} \
             b {{ font-size: 32px; font-weight: normal }}</style><p>{span}</p>"
        )
    };
    // (above the baseline, below it)
    let extent = |span: &str| {
        let html = page(span);
        let red = fills(&html, RED);
        let top = red.iter().map(|r| r.y0).fold(f64::INFINITY, f64::min);
        let bottom = red.iter().map(|r| r.y1).fold(f64::NEG_INFINITY, f64::max);
        let at = baseline(&html);
        (at - top, bottom - at)
    };
    let (above, below) = extent("<span style='background: rgb(255, 0, 0)'>aaaa</span>");
    for span in [
        "<span style='background: rgb(255, 0, 0)'>aa<b>aa</b>aa</span>",
        "<span style='background: rgb(255, 0, 0); padding: 0 4px'>aa<b>aa</b>aa</span>",
        "<span style='background: rgb(255, 0, 0)'><b>aa</b></span>",
    ] {
        let (a, b) = extent(span);
        assert!(
            (a - above).abs() < 0.6 && (b - below).abs() < 0.6,
            "{span}: {a} above the baseline and {b} below, not {above} and {below}"
        );
    }
}
