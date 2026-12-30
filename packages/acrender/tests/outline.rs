//! acrender: outlines in every style borders have, as Chrome 159 paints them: round a box as a border
//! that far out, and round the pieces of an inline element that touch as one line. They were
//! drawn as a plain ring whatever the style, and every line's piece had its own.

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::Scene;
use raster::Picture;

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];

fn picture(html: &str) -> Picture {
    let html = format!("<!doctype html><style>body {{ margin: 0 }}</style>{html}");
    let mut doc = support::load(&html, support::config(200, 150, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 200, 150, 0, 0);
    raster::rasterize(&scene, (200, 150)).on_white()
}

fn at(picture: &Picture, x: u32, y: u32) -> [u8; 3] {
    let k = ((y * picture.width + x) * 4) as usize;
    [picture.rgba[k], picture.rgba[k + 1], picture.rgba[k + 2]]
}

/// A box from 40 to 100 across and down with that outline
fn boxed(outline: &str) -> Picture {
    picture(&format!(
        "<div style='position: absolute; left: 40px; top: 40px; width: 60px; height: 60px; \
         {outline}'></div>"
    ))
}

/// The colours down from (70, 30) to the box's top edge
fn down(picture: &Picture) -> Vec<[u8; 3]> {
    (30..40).map(|y| at(picture, 70, y)).collect()
}

#[test]
fn a_box_has_its_outline_in_the_style_it_names() {
    let solid = down(&boxed("outline: 6px solid red"));
    assert_eq!(solid[..4], [WHITE; 4]);
    assert_eq!(solid[4..], [RED; 6]);
    let double = down(&boxed("outline: 6px double red"));
    assert_eq!(double[4..], [RED, RED, WHITE, WHITE, RED, RED]);
    let groove = boxed("outline: 6px groove red");
    let halves = down(&groove);
    assert_eq!(halves[4..7], [halves[4]; 3]);
    assert_eq!(halves[7..], [RED; 3]);
    assert_ne!(halves[4], RED);
    let ridge = down(&boxed("outline: 6px ridge red"));
    assert_eq!((ridge[4], ridge[9]), (RED, halves[4]));
    let inset = boxed("outline: 6px inset red");
    assert_eq!(at(&inset, 70, 37), halves[4]);
    assert_eq!(at(&inset, 70, 103), RED);
    for style in ["dotted", "dashed"] {
        let picture = boxed(&format!("outline: 6px {style} red"));
        let along: Vec<_> = (40..100).map(|x| at(&picture, x, 37)).collect();
        assert!(along.contains(&RED) && along.contains(&WHITE), "{style}");
    }
}

/// Too thin for halves or two lines, it is solid, like borders
#[test]
fn a_thin_outline_or_border_is_solid() {
    for style in ["groove", "ridge", "double"] {
        let outline = down(&boxed(&format!("outline: 1px {style} red")));
        assert_eq!(outline[9], RED, "{style}");
        let border = boxed(&format!("border: 1px {style} red"));
        assert_eq!(at(&border, 70, 40), RED, "{style}");
        assert_eq!(at(&border, 70, 101), RED, "{style}");
    }
}

/// `outline-offset` below zero draws it over the box, no further in than to its middle
#[test]
fn an_offset_moves_the_outline() {
    let out = down(&boxed("outline: 2px solid red; outline-offset: 5px"));
    assert_eq!(out[2..6], [WHITE, RED, RED, WHITE]);
    let inside = boxed("outline: 2px solid red; outline-offset: -10px");
    assert_eq!(at(&inside, 70, 47), WHITE);
    assert_eq!([at(&inside, 70, 48), at(&inside, 70, 49)], [RED; 2]);
    assert_eq!(at(&inside, 70, 50), WHITE);
    let middle = boxed("outline: 4px solid red; outline-offset: -500px");
    assert_eq!([at(&middle, 67, 70), at(&middle, 70, 67)], [RED; 2]);
    assert_eq!([at(&middle, 60, 70), at(&middle, 70, 60)], [WHITE; 2]);
}

/// Two lines, the second half as long: `first` and `second` px wide pieces 20px high, `apart`px
/// from line to line, from (40, 40)
fn wrapped(outline: &str, apart: u32) -> Picture {
    picture(&format!(
        "<style>i {{ display: inline-block; height: 1px; vertical-align: top }}</style>\
         <div style='position: absolute; left: 40px; top: 40px; font: 20px/{apart}px sans-serif'>\
         <span style='{outline}'><i style='width: 100px'></i><br><i style='width: 50px'></i></span>\
         </div>"
    ))
}

#[test]
fn pieces_whose_outlines_touch_have_one() {
    for style in ["solid", "double", "groove", "inset"] {
        let picture = wrapped(&format!("outline: 6px {style} red"), 24);
        // inside, between the lines
        for y in 42..80 {
            assert_eq!(at(&picture, 60, y), WHITE, "{style} at {y}");
        }
        // the bottom of the first line's, beyond the second's end
        let step: Vec<_> = (50..80).map(|y| at(&picture, 120, y)).collect();
        assert!(step.iter().any(|px| *px != WHITE), "{style}: {step:?}");
        // and the left side goes on from one to the other
        for y in 45..80 {
            assert_ne!(at(&picture, 35, y), WHITE, "{style} at {y}");
        }
    }
    // the lines far apart, each has its own
    let picture = wrapped("outline: 2px solid red", 60);
    let across = (30..150).filter(|y| at(&picture, 60, *y) == RED).count();
    assert_eq!(across, 8);
}

/// The corners of the one line are round as the element's, also the one that turns inwards: the line
/// is as wide there as elsewhere
#[test]
fn the_one_line_is_as_wide_round_its_corners() {
    let picture = wrapped("outline: 6px solid red; border-radius: 8px", 24);
    let red = |x: u32, y: u32| at(&picture, x, y) == RED;
    let bottom = (60..90).find(|y| red(120, *y)).unwrap();
    // from where the inner edges of the two sides meet, diagonally out
    let (x, y) = (90, bottom);
    assert_eq!(at(&picture, x, y), WHITE, "the corner is round");
    let wide = (0..20).filter(|k| red(x + k, y + k)).count();
    assert!((3..=5).contains(&wide), "{wide} px on the diagonal");
}

/// An offset so far below zero that nothing is left inside the line fills it (css-ui outline-016)
#[test]
fn one_line_round_pieces_with_nothing_left_inside_is_filled() {
    let picture = picture(
        "<style>i { display: inline-block; width: 50px; height: 1px; vertical-align: top }</style>\
         <div style='position: absolute; left: 40px; top: 40px; font: 20px/24px sans-serif'>\
         <span style='outline: 25px solid red; outline-offset: -35px'><i></i><br><i></i></span></div>",
    );
    for (x, y) in [(41, 45), (64, 60), (65, 60), (89, 60), (60, 80)] {
        assert_eq!(at(&picture, x, y), RED, "{x}, {y}");
    }
}

/// `outline-style: auto` is a ring of its own width, also where `outline-width` is 0
#[test]
fn a_focus_ring_does_not_look_at_the_width() {
    let none = boxed("outline: auto red; outline-width: 0");
    let wide = boxed("outline: auto red; outline-width: 20px");
    assert!(none.rgba == wide.rgba);
    assert_ne!(down(&none), [WHITE; 10]);
}

/// What is drawn on the pixels of a line, as `#`, `.` for nothing, and `+` for a partly covered one
fn cut(picture: &Picture, places: impl Iterator<Item = (u32, u32)>) -> String {
    let mark = |(x, y)| match at(picture, x, y) {
        RED => '#',
        WHITE => '.',
        _ => '+',
    };
    places.map(mark).collect()
}

/// The dots of a line up to 3px thick are squares, and the first one is at its top left corner
#[test]
fn a_thin_dotted_outline_is_made_of_squares() {
    let picture = boxed("outline: 2px dotted red");
    for y in [38, 39] {
        let top = cut(&picture, (38..50).map(|x| (x, y)));
        assert_eq!(top, "##.##..##..#");
    }
    // up to the other corner
    assert_eq!(cut(&picture, (98..104).map(|x| (x, 38))), "..##..");
    let round = boxed("outline: 6px dotted red");
    let corner = cut(&round, (37..43).map(|x| (x, 34)));
    assert!(!corner.contains('#'), "{corner}");
}

/// All round a box with rounded corners the dashes keep their length and only the gaps are fitted; the first
/// starts where the top left corner ends
#[test]
fn the_dashes_round_a_rounded_box_start_after_its_first_corner() {
    let picture = boxed("box-sizing: border-box; border: 3px dashed red; border-radius: 10px");
    let top = cut(&picture, (50..66).map(|x| (x, 41)));
    assert_eq!(&top[..6], "######");
    assert_eq!(&top[7..8], ".");
    assert_eq!(&top[10..15], "#####");
}
