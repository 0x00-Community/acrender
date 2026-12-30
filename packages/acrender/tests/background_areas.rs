//! What a background covers (`background-attachment: local`, `background-clip: border-area`, `background-repeat`)
//! and the shapes of borders and shadows, as in Chrome 159

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::sync::Arc;

use acde_scene::Scene;
use acdom::DocumentConfig;

/// The colors at `places` in a document of `html` on white, 100px wide and high, whose `#s` is scrolled by
/// `scroll`
fn colors(html: &str, scroll: (f64, f64), places: &[(u32, u32)]) -> Vec<[u8; 3]> {
    let html = format!("<!doctype html><style>body {{ margin: 0 }}</style>{html}");
    let config = DocumentConfig {
        net_provider: Some(Arc::new(support::TextData)),
        ..support::config(100, 100, 1.0, Some("http://page.invalid/".into()))
    };
    let mut doc = support::load(&html, config);
    (0..3).for_each(|_| doc.resolve(0.0));
    if let Some(scroller) = doc.query_selector("#s").unwrap() {
        doc.scroll_to(scroller, scroll.0, scroll.1, acdom::ScrollBehavior::Instant);
    }
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let picture = raster::rasterize(&scene, (100, 100)).on_white();
    let color = |(x, y): &(u32, u32)| {
        let at = ((y * 100 + x) * 4) as usize;
        [picture.rgba[at], picture.rgba[at + 1], picture.rgba[at + 2]]
    };
    places.iter().map(color).collect()
}

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];

#[test]
fn a_local_background_goes_with_what_is_scrolled() {
    // 80px of a box of 40px in a border of 10px, the upper half red and the lower one blue
    let html = |css: &str| {
        format!(
            "<div id=s style='width: 40px; height: 40px; overflow: hidden; border: 10px solid transparent; \
             background: local linear-gradient(red 50%, blue 50%) no-repeat; {css}'>\
             <div style='width: 40px; height: 80px'></div></div>"
        )
    };
    // in the border above, at the top, and at the bottom
    let places = [(30, 5), (30, 15), (30, 45)];
    let at = |css: &str, scroll: f64| colors(&html(css), (0.0, scroll), &places);
    assert_eq!(at("", 0.0), [WHITE, RED, RED]);
    assert_eq!(at("", 20.0), [WHITE, RED, BLUE]);
    assert_eq!(at("", 40.0), [WHITE, BLUE, BLUE]);
    assert_eq!(at("overflow: clip", 0.0), [WHITE, RED, BLUE]);
    assert_eq!(
        at("background-attachment: scroll", 20.0),
        [WHITE, RED, BLUE]
    );
    // the padding goes along
    let padded = "padding: 10px 0; height: 20px; background-clip: content-box";
    assert_eq!(at(padded, 0.0), [WHITE, WHITE, RED]);
    assert_eq!(at(padded, 20.0), [WHITE, RED, BLUE]);
    // and so it is with the color
    let color = "background: local red";
    assert_eq!(at(color, 0.0), [WHITE, RED, RED]);
    assert_eq!(at("background: red", 0.0), [RED, RED, RED]);
}

#[test]
fn a_background_covers_the_lines_of_the_border() {
    let html = |css: &str| {
        format!(
            "<div style='width: 40px; height: 40px; border: 10px solid transparent; \
             background: linear-gradient(blue, blue) border-area; {css}'></div>"
        )
    };
    // in the border above, right of the box, and in the box
    let places = [(30, 5), (55, 30), (30, 30)];
    let at = |css: &str| colors(&html(css), (0.0, 0.0), &places);
    assert_eq!(at(""), [BLUE, BLUE, WHITE]);
    assert_eq!(at("border-right-style: hidden"), [BLUE, WHITE, WHITE]);
    assert_eq!(
        at("border-style: inset; border-radius: 10px"),
        [BLUE, BLUE, WHITE]
    );
    assert_eq!(at("background: border-area blue"), [BLUE, BLUE, WHITE]);
    assert_eq!(at("border-top-color: red"), [RED, BLUE, WHITE]);
}

#[test]
fn a_border_goes_along_a_corner_that_takes_a_whole_side() {
    let html = "<div style='width: 50px; height: 50px; border: 25px solid blue; \
                border-radius: 100% 0 0 0'></div>";
    // outside of an arc of 100px, in the border, and inside of an arc of 75px
    let places = [(20, 20), (35, 35), (60, 60)];
    assert_eq!(colors(html, (0.0, 0.0), &places), [WHITE, BLUE, WHITE]);
}

#[test]
fn a_corner_that_goes_on_past_an_inner_box_is_cut_by_its_sides() {
    let at = |radius: &str, places: &[(u32, u32)]| {
        let html = format!(
            "<div style='width: 40px; height: 40px; padding: 15px; border: 15px solid transparent; \
             background: blue content-box; border-radius: {radius}'></div>"
        );
        colors(&html, (0.0, 0.0), places)
    };
    // (the content box is from 30px to 70px, the arc one of 70px around (100px, 100px))
    let places = [
        (28, 80),
        (80, 28),
        (32, 80),
        (34, 65),
        (65, 65),
        (42, 68),
        (46, 46),
    ];
    let seen = [WHITE, WHITE, WHITE, WHITE, BLUE, BLUE, WHITE];
    assert_eq!(at("100% 0 0 0", &places), seen);
    // two of them leave what is in both
    let places = [(32, 32), (68, 68), (68, 32), (46, 46)];
    assert_eq!(at("0 100% 0 100%", &places), [WHITE; 4]);
}

#[test]
fn a_shadow_that_spreads_far_keeps_a_circle() {
    let shadow = |css: &str| {
        let html = format!(
            "<div style='position: absolute; left: 49px; top: 49px; width: 2px; height: 2px; \
             box-shadow: 0 0 0 40px blue; {css}'></div>"
        );
        // near a corner of the shadow, and near the middle of its side
        colors(&html, (0.0, 0.0), &[(14, 14), (50, 12)])
    };
    assert_eq!(shadow("border-radius: 50%"), [WHITE, BLUE]);
    assert_eq!(shadow(""), [BLUE, BLUE]);
}

#[test]
fn a_shadow_is_not_under_its_box() {
    let shadow = |css: &str| {
        let html = format!(
            "<div style='position: absolute; left: 30px; top: 30px; width: 20px; height: 20px; padding: 10px; \
             background: red; box-shadow: 0 0 0 10px blue; {css}'></div>"
        );
        colors(&html, (0.0, 0.0), &[(25, 50), (35, 50), (50, 50)])
    };
    assert_eq!(shadow(""), [BLUE, RED, RED]);
    assert_eq!(shadow("background-clip: content-box"), [BLUE, WHITE, RED]);
    let body = "<style>body { width: 60px; height: 60px; margin: 20px !important; \
                box-shadow: 0 0 0 10px blue; background: red }</style>";
    assert_eq!(
        colors(body, (0.0, 0.0), &[(5, 50), (15, 50), (50, 50)]),
        [RED, BLUE, RED]
    );
    for display in ["none", "contents"] {
        let body = format!("<style>body {{ background: red; display: {display} }}</style>");
        assert_eq!(colors(&body, (0.0, 0.0), &[(50, 50)]), [WHITE]);
    }
}

#[cfg(feature = "svg")]
#[test]
fn tiles_are_rounded_with_their_ratio_and_spaced_over_the_border() {
    // blue on the upper half of each tile
    let html = |css: &str| {
        let svg = "%3Csvg xmlns=%22http://www.w3.org/2000/svg%22 width=%2220%22 height=%2220%22%3E\
                   %3Crect width=%2220%22 height=%2210%22 fill=%22blue%22/%3E%3C/svg%3E";
        format!(
            "<div style=\"width: 60px; height: 60px; \
             background: url('data:image/svg+xml,{svg}') 0 0; {css}\"></div>"
        )
    };
    let at = |css: &str, places: &[(u32, u32)]| colors(&html(css), (0.0, 0.0), places);
    // two tiles of 25px in a row become ones of 30px, which are as high
    let round = "background-repeat: round repeat; background-size: 25px auto";
    assert_eq!(at(round, &[(5, 13), (5, 28), (5, 43)]), [BLUE, WHITE, BLUE]);
    let own = "background-repeat: round repeat; background-size: 25px 20px";
    assert_eq!(at(own, &[(5, 13), (5, 23)]), [WHITE, BLUE]);
    // two of them with 20px between, and the next ones under the border of 25px
    let space = "background-repeat: space; background-size: 20px 20px; height: 60px; width: 50px; \
                 border: 25px solid transparent; box-sizing: content-box; height: 50px";
    assert_eq!(
        at(space, &[(30, 28), (50, 28), (60, 28), (10, 28), (50, 50)]),
        [BLUE, WHITE, BLUE, BLUE, WHITE]
    );
}
