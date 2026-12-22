//! acrender: `clip-path` with a basic shape is the same on a box and on what is in an `<svg>`

#![cfg(feature = "svg")]

#[path = "support/raster.rs"]
mod raster;
mod support;

use acdom::DocumentConfig;

const W: usize = 120;
const H: usize = 80;

/// Which pixels are painted of a black box of `W` by `H` with this `clip-path`, as an HTML element or
/// as a `<rect>`
fn shown(clip: &str, html: bool) -> Vec<bool> {
    let config = DocumentConfig {
        svg_native: true,
        ..support::config(W as u32, H as u32, 1.0, None)
    };
    let body = match html {
        true => {
            format!(r#"<div style="background: black; height: {H}px; clip-path: {clip}"></div>"#)
        }
        false => format!(
            r#"<svg width="{W}" height="{H}" style="display: block">
            <rect width="{W}" height="{H}" style="clip-path: {clip}"/></svg>"#
        ),
    };
    let page = format!("<!DOCTYPE html><style>* {{ margin: 0 }}</style>{body}");
    let mut doc = support::load(&page, config);
    doc.resolve(0.0);
    let mut scene = acde_scene::Scene::new();
    let size = (W as u32, H as u32);
    acrender::paint_scene(&mut scene, &mut doc, 1.0, size.0, size.1, 0, 0);
    let shot = raster::rasterize(&scene, size).on_white();
    shot.rgba
        .as_chunks::<4>()
        .0
        .iter()
        .map(|px| px[0] < 128)
        .collect()
}

/// `clip` leaves the points `inside` and not the points `outside`
#[track_caller]
fn check(clip: &str, inside: &[(usize, usize)], outside: &[(usize, usize)]) {
    for html in [true, false] {
        let shown = shown(clip, html);
        for (points, want) in [(inside, true), (outside, false)] {
            for &(x, y) in points {
                assert_eq!(shown[y * W + x], want, "{clip}, html: {html}, at {x} {y}");
            }
        }
    }
}

#[test]
fn a_rectangle_may_have_round_corners() {
    let clip = "inset(10px round 20px 0)";
    check(
        clip,
        &[(60, 40), (17, 17), (108, 11), (11, 68)],
        &[(12, 12), (107, 67), (5, 40)],
    );
    // the percentages of radii are of the box, not of what is left of it
    check(
        "inset(20px round 50%)",
        &[(60, 40), (60, 21)],
        &[(24, 24), (95, 55)],
    );
    check(
        "xywh(0 0 40px 40px round 20px)",
        &[(20, 1)],
        &[(2, 2), (37, 37), (41, 20)],
    );
    check(
        "rect(0 40px auto 0 round 0 0 20px)",
        &[(1, 1), (38, 1), (1, 78)],
        &[(38, 78)],
    );
}

#[test]
fn an_ellipse_goes_to_the_sides_on_each_axis() {
    check(
        "ellipse()",
        &[(3, 40), (116, 40), (60, 2)],
        &[(10, 10), (110, 70)],
    );
    check("circle()", &[(22, 40), (60, 2)], &[(18, 40)]);
    // a percentage is of the diagonal over the root of two: 102 px here
    check(
        "circle(25% at 0 0)",
        &[(24, 1), (1, 24)],
        &[(27, 1), (1, 27)],
    );
}

#[test]
fn a_shape_says_what_is_inside_it() {
    let square = "M10 10h60v60h-60zM30 30h20v20h-20z";
    check(
        &format!("path(evenodd, '{square}')"),
        &[(20, 20)],
        &[(40, 40)],
    );
    check(
        &format!("path('{square}')"),
        &[(20, 20), (40, 40)],
        &[(5, 5)],
    );
}

#[test]
fn nothing_is_in_a_shape_without_an_area() {
    for clip in ["inset(50%)", "inset(80% 0)", "circle(0)", "ellipse(0 20px)"] {
        check(clip, &[], &[(60, 40), (1, 1), (0, 0)]);
    }
}
