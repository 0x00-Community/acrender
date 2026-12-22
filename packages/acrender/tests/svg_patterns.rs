//! acrender: the tiles of an SVG `<pattern>` join: where two meet inside a pixel, the ground does not show

#![cfg(feature = "svg")]

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::{RenderCommand, Scene};
use raster::{Picture, rasterize};

const SIDE: u32 = 120;

fn drawn(content: &str) -> (Scene, Picture) {
    let html = format!(
        "<!DOCTYPE html><style>* {{ margin: 0 }} svg {{ display: block }}</style>\
         <svg width={SIDE} height={SIDE}>{content}</svg>"
    );
    let mut doc = support::load(&html, support::config(SIDE, SIDE, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, SIDE, SIDE, 0, 0);
    let picture = rasterize(&scene, (SIDE, SIDE)).on_white();
    (scene, picture)
}

/// How far the darkest and the lightest pixel are from each other on the line that goes from the
/// middle in the direction `degrees`, `beside` it
fn spread(picture: &Picture, degrees: f64, beside: f64) -> u8 {
    let (sin, cos) = degrees.to_radians().sin_cos();
    let at = |along: f64| {
        let middle = f64::from(SIDE) / 2.0;
        let x = middle + along * cos - beside * sin;
        let y = middle + along * sin + beside * cos;
        picture.rgba[(y as usize * SIDE as usize + x as usize) * 4]
    };
    let line: Vec<u8> = (-40..=40).map(|along| at(f64::from(along))).collect();
    line.iter().max().unwrap() - line.iter().min().unwrap()
}

#[test]
fn stripes_have_no_seams_whichever_way_they_go() {
    for degrees in [0.0, 30.0, 45.0, 77.0] {
        // stripes along x, 12 wide with 12 between them, one with its middle in the middle of the picture
        for stripe in [
            "<rect width=7.3 height=12 fill=#000 />",
            // out of the tile on both sides
            "<path d='M-3 6H12' stroke=#000 stroke-width=12 />",
        ] {
            let (_, picture) = drawn(&format!(
                "<pattern id=p width=7.3 height=24 patternUnits=userSpaceOnUse \
                 patternTransform='translate(60 60) rotate({degrees}) translate(0 -6)'>{stripe}</pattern>\
                 <rect width={SIDE} height={SIDE} fill=url(#p) />"
            ));
            let dark = spread(&picture, degrees, 0.0);
            assert!(dark <= 2, "{stripe} at {degrees}: {dark}");
            let light = spread(&picture, degrees, 12.0);
            assert!(light <= 2, "beside {stripe} at {degrees}: {light}");
        }
    }
}

#[test]
fn what_is_out_of_a_tile_is_not_in_the_next_one() {
    let (_, picture) = drawn(
        "<pattern id=p width=40 height=40 patternUnits=userSpaceOnUse>\
         <circle cx=40 cy=20 r=10 fill=#000 /></pattern><rect width=120 height=120 fill=url(#p) />",
    );
    let red = |x: usize, y: usize| picture.rgba[(y * SIDE as usize + x) * 4];
    assert_eq!((red(36, 20), red(44, 20)), (0, 255));
}

#[test]
fn a_pattern_of_colours_is_one_shape_of_each() {
    let fills = |content: &str| {
        let (scene, _) = drawn(&format!(
            "<pattern id=p width=10 height=10 patternUnits=userSpaceOnUse>{content}</pattern>\
             <rect width=100 height=100 fill=url(#p) />"
        ));
        let fill = |command: &&RenderCommand| matches!(command, RenderCommand::Fill(_));
        scene.commands.iter().filter(fill).count()
    };
    let one = "<rect width=5 height=10 fill=red />";
    let two = "<circle cx=5 cy=5 r=3 fill=blue />";
    assert_eq!(fills(&format!("{one}{two}")) - fills(one), 1);
    // painted as a whole in every tile
    let faded = format!("<g opacity=.5>{one}{two}</g>");
    assert!(fills(&faded) >= 200);
}
