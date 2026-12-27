//! acrender: what `<filter>`s make of a picture, in pixels, as Chrome 159 shows it

#![cfg(feature = "svg")]

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::{RenderCommand, Scene};
use acdom::DocumentConfig;

fn scene(body: &str) -> Scene {
    let config = DocumentConfig {
        ..support::config(100, 100, 1.0, Some("http://page.invalid/".into()))
    };
    let style = "<style>* { margin: 0 } svg { display: block }</style>";
    let mut doc = support::load(&format!("<!DOCTYPE html>{style}{body}"), config);
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    scene
}

/// The colours at `places` on white
fn pixels<const N: usize>(body: &str, places: [(usize, usize); N]) -> [[u8; 3]; N] {
    let shot = raster::rasterize(&scene(body), (100, 100)).on_white();
    places.map(|(x, y)| {
        let at = (y * 100 + x) * 4;
        [shot.rgba[at], shot.rgba[at + 1], shot.rgba[at + 2]]
    })
}

fn near<const N: usize>(shown: [[u8; 3]; N], expected: [[u8; 3]; N]) {
    let close = |(a, b): (&u8, &u8)| a.abs_diff(*b) <= 2;
    let all = shown.iter().flatten().zip(expected.iter().flatten());
    assert!(all.clone().all(close), "{shown:?}, not {expected:?}");
}

/// A 20 px square in the middle with the filter of these primitives, whose region is the canvas
fn square(primitives: &str) -> String {
    format!(
        "<svg width='100' height='100'>\
         <filter id='f' filterUnits='userSpaceOnUse' x='0' y='0' width='100' height='100' \
         color-interpolation-filters='sRGB'>{primitives}</filter>\
         <rect x='40' y='40' width='20' height='20' fill='lime' filter='url(#f)'/></svg>"
    )
}

const WHITE: [u8; 3] = [255; 3];
const LIME: [u8; 3] = [0, 255, 0];
const RED: [u8; 3] = [255, 0, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const IN: (usize, usize) = (50, 50);
const BESIDE: (usize, usize) = (70, 50);
const FAR: (usize, usize) = (5, 5);

#[test]
fn a_shadow_made_by_hand_is_under_the_picture() {
    let shadow = "<feFlood flood-color='red' result='c'/>\
        <feOffset in='SourceAlpha' dx='15' result='o'/><feComposite in='c' in2='o' operator='in'/>\
        <feMerge><feMergeNode/><feMergeNode in='SourceGraphic'/></feMerge>";
    assert_eq!(
        pixels(&square(shadow), [IN, BESIDE, FAR]),
        [LIME, RED, WHITE]
    );
}

#[test]
fn a_shadow_inside_is_where_the_moved_picture_is_not() {
    // as Figma writes it
    let shadow = "<feFlood flood-opacity='0' result='bg'/>\
        <feBlend in='SourceGraphic' in2='bg' result='shape'/>\
        <feColorMatrix in='SourceAlpha' type='matrix' \
         values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 0 127 0' result='hard'/>\
        <feOffset dx='10'/>\
        <feComposite in2='hard' operator='arithmetic' k2='-1' k3='1'/>\
        <feColorMatrix type='matrix' values='0 0 0 0 1 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0'/>\
        <feBlend in2='shape'/>";
    let at = [(45, 50), (55, 50), BESIDE];
    assert_eq!(pixels(&square(shadow), at), [RED, LIME, WHITE]);
}

#[test]
fn unknown_names_are_the_previous_result() {
    let flood = "<feFlood flood-color='red'/>";
    for name in ["nothing", "FillPaint", "BackgroundImage"] {
        let more = format!("{flood}<feOffset in='{name}'/>");
        assert_eq!(pixels(&square(&more), [IN, FAR]), [RED, RED], "{name}");
        let first = format!("<feOffset in='{name}'/>");
        assert_eq!(pixels(&square(&first), [IN, FAR]), [LIME, WHITE], "{name}");
    }
}

#[test]
fn a_primitive_paints_where_its_inputs_may() {
    let small = "<feFlood flood-color='red' x='40' y='40' width='20' height='20'/>";
    // the blurred square keeps its edges; the moved one is cut
    let moved = format!("{small}<feOffset dx='10'/>");
    let at = [(45, 50), (55, 50), (65, 50)];
    assert_eq!(pixels(&square(&moved), at), [WHITE, RED, WHITE]);
    // that of the picture is the filter's
    assert_eq!(
        pixels(&square("<feOffset dx='10'/>"), at),
        [WHITE, LIME, LIME]
    );
    // none at all
    let none = "<feFlood flood-color='red' width='0'/>";
    assert_eq!(pixels(&square(none), at), [WHITE; 3]);
}

#[test]
fn the_picture_is_not_cut_to_the_region_but_what_is_made_of_it_is() {
    let half = |primitives: &str| {
        format!(
            "<svg width='100' height='100'><filter id='f' x='0' y='0' width='.5' height='1'>\
             {primitives}</filter>\
             <rect x='40' y='40' width='20' height='20' fill='lime' filter='url(#f)'/></svg>"
        )
    };
    let at = [(35, 50), (42, 50), (48, 50), (52, 50)];
    // what is past the region moves in
    let moved = pixels(&half("<feOffset dx='-10'/>"), at);
    assert_eq!(moved, [WHITE, LIME, LIME, WHITE]);
    let twice = pixels(&half("<feOffset/><feOffset dx='-5'/>"), at);
    assert_eq!(twice, [WHITE, LIME, WHITE, WHITE]);
}

#[test]
fn a_tile_is_the_input_s_subregion() {
    let tile = "<feFlood flood-color='red' x='0' y='0' width='10' height='10'/>\
        <feComposite in2='SourceGraphic' operator='over' x='0' y='0' width='20' height='20'/>\
        <feTile/>";
    let at = [(5, 5), (15, 5), (25, 45), (35, 45), (85, 85)];
    assert_eq!(pixels(&square(tile), at), [RED, WHITE, RED, WHITE, RED]);
}

#[test]
fn an_image_is_an_element_moved_to_the_subregion() {
    let body = |target: &str, image: &str| {
        format!(
            "<svg width='100' height='100'><defs>{target}</defs>\
             <filter id='f' filterUnits='userSpaceOnUse' x='0' y='0' width='100' height='100'>\
             {image}</filter>\
             <rect id='r' x='40' y='40' width='20' height='20' fill='lime' filter='url(#f)'/></svg>"
        )
    };
    let blue = "<rect id='b' width='10' height='10' fill='blue'/>";
    let image = "<feImage href='#b' x='70' y='50'/>";
    let at = [IN, (75, 55), (85, 55), FAR];
    assert_eq!(pixels(&body(blue, image), at), [WHITE, BLUE, WHITE, WHITE]);
    // what it is the filter of is shown without it
    let own = "<feImage href='#r' x='0' y='0'/>";
    assert_eq!(pixels(&body("", own), at), [LIME, WHITE, WHITE, WHITE]);
    // no element, no picture
    let nothing = "<feImage href='#nothing'/>";
    assert_eq!(pixels(&body("", nothing), at), [WHITE; 4]);
}

#[test]
fn a_filter_of_a_box_has_what_is_past_the_box() {
    let body = "<svg width='0' height='0'><filter id='f' x='-1' y='-1' width='3' height='3'>\
         <feOffset dx='20'/></filter></svg>\
         <div style='width: 30px; height: 30px; filter: url(#f)'>\
         <div style='width: 45px; height: 10px; background: lime'></div></div>";
    let at = [(10, 5), (25, 5), (55, 5), (62, 5)];
    assert_eq!(pixels(body, at), [WHITE, LIME, LIME, WHITE]);
}

/// Chrome's and WPT's reference box is not the border box: the filter region of the first is 100 px
/// wide, that of the second is cut with what it holds
#[test]
fn the_region_of_a_filter_of_a_box_is_of_the_layers_in_it_too() {
    let body = |parent: &str, child: &str| {
        format!(
            "<svg width='0' height='0'><filter id='f' x='0' y='0' width='1' height='1'>\
             <feOffset/></filter></svg>\
             <div style='width: 20px; height: 20px; filter: url(#f); {parent}'><p>\
             <i style='display: block; width: 50px; height: 10px; background: lime; {child}'>\
             </i></p></div>"
        )
    };
    let at = [(10, 5), (45, 5), (95, 5)];
    let scaled = "transform-origin: 0 0; transform: scale(2)";
    for (parent, child, want) in [
        ("", "", [LIME, WHITE, WHITE]),
        ("", "position: relative", [LIME, LIME, WHITE]),
        ("", scaled, [LIME, LIME, LIME]),
        ("overflow: hidden", scaled, [LIME, WHITE, WHITE]),
    ] {
        assert_eq!(pixels(&body(parent, child), at), want, "{parent} {child}");
    }
}

/// Every primitive uses the one before it twice: the picture would be painted 2^40 times
#[test]
fn a_filter_that_would_paint_forever_is_none() {
    let mut many = String::from("<feOffset result='a'/>");
    for _ in 0..40 {
        many += "<feMerge result='a'><feMergeNode in='a'/><feMergeNode in='a'/></feMerge>";
    }
    let scene = scene(&square(&many));
    assert!(scene.commands.len() < 1000, "{}", scene.commands.len());
}

/// The image of each filter is an element with a filter that shows the next 200 times
#[test]
fn images_shown_often_in_images_shown_often_end() {
    let mut body = String::from("<svg width='100' height='100'>");
    let nodes = "<feMergeNode in='a'/>".repeat(200);
    for i in 0..7 {
        body += &format!(
            "<filter id='f{i}'><feImage href='#r{}' result='a'/><feMerge>{nodes}</feMerge></filter>\
             <rect id='r{i}' width='9' height='9' filter='url(#f{i})'/>",
            i + 1
        );
    }
    body += "<rect id='r7' width='9' height='9'/></svg>";
    let count = scene(&body).commands.len();
    assert!(count < 1 << 22, "{count}");
}

/// So would elements that are each shown twice by the filter of the one before
#[test]
fn images_of_images_end() {
    let mut body = String::from("<svg width='100' height='100'>");
    for i in 0..40 {
        body += &format!(
            "<filter id='f{i}'><feImage href='#r{0}' result='a'/><feImage href='#r{0}'/>\
             <feMerge><feMergeNode in='a'/><feMergeNode/></feMerge></filter>\
             <rect id='r{i}' width='9' height='9' filter='url(#f{i})'/>",
            i + 1
        );
    }
    let commands = scene(&(body + "</svg>")).commands;
    let fills = commands
        .iter()
        .filter(|c| matches!(c, RenderCommand::Fill(_)));
    assert!(fills.count() < 1 << 20);
}

/// A filter that is not displayed, itself or its `<svg>`, has no style: its colours are not light, as they are by default,
/// but where an attribute of the primitive or of the `<filter>` says so
#[test]
fn a_filter_that_is_not_displayed_works_with_colours_as_they_are() {
    let inverted = |svg: &str, filter: &str, primitive: &str| {
        let body = format!(
            "<svg width='0' height='0' {svg}><filter id='f' {filter}><feColorMatrix {primitive} \
             values='-1 0 0 0 1 0 -1 0 0 1 0 0 -1 0 1 0 0 0 1 0'/></filter></svg>\
             <div style='width: 60px; height: 60px; background: rgb(48, 128, 80); filter: url(#f)'></div>"
        );
        let [[r, g, b]] = pixels(&body, [(30, 30)]);
        let is = |want: [u8; 3]| [r, g, b].iter().zip(want).all(|(a, b)| a.abs_diff(b) <= 1);
        match (is([207, 127, 175]), is([252, 229, 246])) {
            (true, false) => "colours",
            (false, true) => "light",
            _ => panic!("{r} {g} {b}"),
        }
    };
    let (hidden, linear) = (
        "style='display: none'",
        "color-interpolation-filters='linearRGB'",
    );
    for (svg, filter, primitive, want) in [
        ("", "", "", "light"),
        (hidden, "", "", "colours"),
        ("", hidden, "", "colours"),
        ("", "", hidden, "colours"),
        (hidden, linear, "", "light"),
        (hidden, "", linear, "light"),
        (
            "style='display: none' color-interpolation-filters='linearRGB'",
            "",
            "",
            "colours",
        ),
    ] {
        let got = inverted(svg, filter, primitive);
        assert_eq!(got, want, "{svg} / {filter} / {primitive}");
    }
}

const FLOOD: &str = "<svg width='0' height='0'>\
    <filter id='f' x='0' y='0' width='1' height='1' color-interpolation-filters='sRGB'>\
    <feFlood flood-color='red'/><feComposite in2='SourceGraphic' operator='in'/></filter>\
    <filter id='s' x='0' y='0' width='2' height='1' color-interpolation-filters='sRGB'>\
    <feOffset dx='40'/></filter></svg>";

#[test]
fn a_filter_of_an_inline_element_is_of_its_lines() {
    let body = |filter: &str| {
        format!(
            "{FLOOD}<div style='font: 20px/20px monospace; height: 40px'>\
             <span style='background: lime; filter: {filter}'>\
             <i style='display: inline-block; width: 40px; height: 14px'></i></span></div>\
             <div style='width: 100px; height: 40px; background: blue'></div>"
        )
    };
    let at = [(20, 8), (60, 8), (20, 60)];
    assert_eq!(pixels(&body("none"), at), [LIME, WHITE, BLUE]);
    assert_eq!(pixels(&body("url(#f)"), at), [RED, WHITE, BLUE]);
    assert_eq!(pixels(&body("url(#s)"), at), [WHITE, LIME, BLUE]);
}

/// The layer the element blends in holds what its filter moves out of it
#[test]
fn a_filter_and_a_blend_mode_are_both_of_the_element() {
    let body = format!(
        "{FLOOD}<div style='width: 30px; height: 30px; background: lime; filter: url(#s); \
         mix-blend-mode: multiply'></div>"
    );
    assert_eq!(pixels(&body, [(10, 10), (50, 10)]), [WHITE, LIME]);
}

/// Where Chrome 159 reads the pixel of a displaced square, and the noise that it has for a seed
#[test]
fn a_map_moves_pixels_and_noise_is_that_of_chrome() {
    let by = "<feDisplacementMap in='SourceGraphic' in2='m' scale='20' \
              xChannelSelector='R' yChannelSelector='G'/>";
    let map = format!("<feFlood flood-color='#ff0' result='m'/>{by}");
    let at = [(32, 32), (48, 48), (55, 55), (28, 28)];
    assert_eq!(pixels(&square(&map), at), [LIME, LIME, WHITE, WHITE]);
    // a map with the colour of the text says what a page may not know
    for color in [
        "currentcolor",
        "color-mix(in srgb, currentcolor 99%, black)",
    ] {
        let map = format!("<feFlood flood-color='{color}' color='#ff0' result='m'/>{by}");
        let at = [(42, 42), (58, 58), (35, 35)];
        assert_eq!(pixels(&square(&map), at), [LIME, LIME, WHITE], "{color}");
    }
    let noise = "<feTurbulence type='fractalNoise' baseFrequency='.05' numOctaves='3' seed='2' \
                 result='n'/><feFlood flood-color='#eee'/><feMerge><feMergeNode/>\
                 <feMergeNode in='n'/></feMerge>";
    let got = pixels(&square(noise), [(50, 50), (33, 81)]);
    let known = [[161_u8, 172, 156], [153, 138, 170]];
    let off = got.iter().zip(&known).flat_map(|(a, b)| a.iter().zip(b));
    let off = off.map(|(a, b)| a.abs_diff(*b)).max();
    assert!(off <= Some(2), "{got:?}");
}

#[test]
fn what_an_effect_fills_is_cut_to_its_subregion_however_it_is_turned() {
    let filled = "<feColorMatrix values='0 0 0 0 0 0 0 0 0 0 0 0 0 0 1 0 0 0 0 1' \
                  x='30' y='30' width='40' height='40'/>";
    let turned = "<rect transform='rotate(45 50 50)'";
    let body = square(filled).replace("<rect", turned);
    let at = [IN, (50, 25), (33, 33), (67, 67)];
    assert_eq!(pixels(&body, at), [BLUE, BLUE, WHITE, WHITE]);
}

#[test]
fn a_surface_is_lit_as_far_as_the_primitive_reaches() {
    let lit = "<feDiffuseLighting lighting-color='red' x='20' y='20' width='60' height='60'>\
               <feDistantLight elevation='90'/></feDiffuseLighting>";
    assert_eq!(
        pixels(&square(lit), [IN, (21, 21), (78, 78), (15, 50)]),
        [RED, RED, RED, WHITE]
    );
    let none = "<feSpecularLighting/>";
    assert_eq!(pixels(&square(none), [IN]), [WHITE]);
}

#[test]
fn a_filter_comes_before_the_opacity_the_clip_and_the_mask() {
    let of = |style: &str| {
        format!(
            "<svg width='0' height='0' style='position: absolute' color-interpolation-filters='sRGB'>\
             <filter id='twice'><feComposite in='SourceGraphic' in2='SourceGraphic' \
             operator='arithmetic' k2='1' k3='1'/></filter>\
             <filter id='wide' x='-1' y='-1' width='3' height='3'><feMorphology \
             operator='dilate' radius='20'/></filter></svg>\
             <div style='position: absolute; left: 30px; top: 30px; width: 40px; height: 40px; \
             background: #400; {style}'></div>"
        )
    };
    let faded = pixels(&of("filter: url(#twice); opacity: .5"), [(50, 50)]);
    near(faded, [[196, 128, 128]]);
    let places = [(50, 50), (50, 32), (50, 25)];
    let (red, white) = ([68, 0, 0], [255; 3]);
    for cut in [
        "clip-path: inset(5px)",
        "mask: linear-gradient(#000, #000) center / 30px 30px no-repeat",
    ] {
        let shown = pixels(&of(&format!("filter: url(#wide); {cut}")), places);
        near(shown, [red, white, white]);
    }
    near(pixels(&of("filter: url(#wide)"), places), [red; 3]);
}

#[test]
fn a_filter_can_make_something_of_a_box_with_nothing_in_it() {
    let of = |style: &str| {
        format!(
            "<svg width='0' height='0' style='position: absolute'><filter id='lime' x='0' y='0' \
             width='1' height='1'><feColorMatrix values='0 0 0 0 0 0 0 0 0 1 0 0 0 0 0 0 0 0 0 1'/>\
             </filter></svg><div style='position: absolute; left: 30px; top: 30px; width: 40px; \
             height: 40px; filter: url(#lime); {style}'></div>"
        )
    };
    for style in ["", "background: red", "opacity: .999"] {
        let shown = pixels(&of(style), [(50, 50), (25, 50)]);
        near(shown, [[0, 255, 0], [255; 3]]);
    }
}
