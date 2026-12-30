//! What the overflow of a box is cut to when it is painted: `overflow` in one axis,
//! `overflow-clip-margin`, and replaced content (as in Chrome 159)

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::sync::Arc;

use acde_scene::{PaintScene, Scene};
use kurbo::{Affine, Rect};
use peniko::{Color, Fill};

/// Whether blue is seen at each of `places` in a document of `html`, 100px wide and high, in which a
/// `<canvas id=c>` shows a blue picture
fn is_blue(html: &str, places: &[(u32, u32)]) -> Vec<bool> {
    let html = format!("<!doctype html><style>body {{ margin: 0 }}</style>{html}");
    let base = Some("http://page.invalid/".to_owned());
    let mut doc = support::load(&html, support::config(100, 100, 1.0, base));
    if let Some(canvas) = doc.query_selector("#c").unwrap() {
        let mut picture = Scene::new();
        let blue = Color::from_rgb8(0, 0, 255);
        let area = Rect::new(0.0, 0.0, 40.0, 40.0);
        picture.fill(Fill::NonZero, Affine::IDENTITY, blue, None, &area);
        doc.set_canvas_picture(canvas, Some(Arc::new(picture)));
    }
    if let Some(frame) = doc.query_selector("iframe").unwrap() {
        let within = "<!doctype html><div style='position: absolute; left: -30px; top: -30px; \
                      width: 100px; height: 100px; background: #00f'></div>";
        let mut within = support::load(within, support::config(40, 40, 1.0, None));
        within.resolve(0.0);
        doc.mutate().set_sub_document(frame, Box::new(within));
    }
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let picture = raster::rasterize(&scene, (100, 100)).on_white();
    (places.iter())
        .map(|(x, y)| picture.rgba[((y * 100 + x) * 4) as usize] == 0)
        .collect()
}

#[test]
fn a_document_stays_in_its_frame() {
    for css in ["", "overflow: visible", "border-radius: 1px"] {
        let html = format!(
            "<iframe style='position: absolute; left: 30px; top: 30px; width: 40px; height: 40px; \
             border: 0; {css}'></iframe>"
        );
        assert_eq!(
            is_blue(&html, &AROUND),
            [false, false, true, false],
            "{css}"
        );
    }
}

/// The same of a box from 30px to 70px in `css` that holds a larger one in `inner`
fn holds(css: &str, inner: &str, places: &[(u32, u32)]) -> Vec<bool> {
    let html = format!(
        "<div style='position: absolute; left: 30px; top: 30px; width: 40px; height: 40px; {css}'>\
         <div style='margin: -25px; width: 90px; height: 90px; background: #00f; {inner}'></div></div>"
    );
    is_blue(&html, places)
}

/// Above, left of, in, and past a corner of the box
const AROUND: [(u32, u32); 4] = [(50, 10), (10, 50), (50, 50), (24, 24)];

#[test]
fn one_axis_is_cut_alone() {
    // (in the flow, and in a layer that the box contains)
    for inner in ["", "position: relative", "position: relative; z-index: 1"] {
        let around = |css: &str| holds(css, inner, &AROUND);
        assert_eq!(around("overflow-x: clip"), [true, false, true, false]);
        assert_eq!(around("overflow-y: clip"), [false, true, true, false]);
        assert_eq!(around("overflow: clip"), [false, false, true, false]);
        let margin = "overflow: clip; overflow-clip-margin: 10px";
        assert_eq!(around(margin), [false, false, true, true], "{inner}");
        let round = "overflow: clip; overflow-clip-margin: 10px; border-radius: 20px";
        assert_eq!(around(round), [false, false, true, false], "{inner}");
        let one = "overflow-x: clip; overflow-clip-margin: 10px";
        assert_eq!(around(one), [true, false, true, false]);
    }
}

#[test]
fn a_picture_leaves_its_box_where_its_overflow_is_visible() {
    let canvas = |css: &str| {
        let html = format!(
            "<canvas id=c width=40 height=40 style='display: block; margin: 30px 0 0 40px; \
             width: 20px; height: 40px; object-fit: cover; object-position: right; {css}'></canvas>"
        );
        is_blue(&html, &[(25, 50), (50, 50)])
    };
    assert_eq!(canvas(""), [false, true]);
    assert_eq!(canvas("overflow: hidden"), [false, true]);
    assert_eq!(canvas("overflow: visible"), [true, true]);
    assert_eq!(canvas("overflow-y: visible"), [false, true]);
}

#[test]
fn a_picture_is_cut_along_the_corners_of_its_content_box() {
    let html = "<canvas id=c width=40 height=40 style='display: block; padding: 10px; \
                border-radius: 30px; overflow-clip-margin: content-box'></canvas>";
    // (the corners of the content box have a radius of 20px)
    assert_eq!(
        is_blue(html, &[(12, 12), (18, 18), (30, 12)]),
        [false, true, true]
    );
    let visible = html.replace("overflow-clip-margin: content-box", "overflow: visible");
    assert_eq!(is_blue(&visible, &[(12, 12)]), [true]);
}

#[test]
fn a_clip_cuts_off_the_layers_in_the_box() {
    let layers = [
        "",
        "position: relative",
        "transform: translate(0)",
        "position: fixed; left: 5px; top: 5px; margin: 0",
    ];
    for inner in layers {
        let seen = |css: &str| holds(css, inner, &[(50, 10), (50, 50), (35, 50), (50, 65)]);
        assert_eq!(seen(""), [true; 4], "{inner}");
        let clip = "clip: rect(0, 40px, 30px, 10px)";
        assert_eq!(seen(clip), [false, true, false, false], "{inner}");
        let both = format!("{clip}; overflow: hidden");
        assert_eq!(seen(&both)[1..], [true, false, false], "{inner}");
    }
}
