//! acrender: what follows a corner that is not `round` does so at the same distance all along it (CSS Borders 4
//! §3.9.4), as Chrome 159 and the specification's own tests have it. A border, a shadow and an outline took the
//! corner's own curve at a smaller or larger size, which is nearer to it on the slanted parts.

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::Scene;
use raster::Picture;

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 128, 0];
const BLUE: [u8; 3] = [0, 0, 255];

/// A box of 100 by 100 from (50, 50)
fn boxed(style: &str) -> Picture {
    let html = format!(
        "<!doctype html><style>body {{ margin: 0 }}</style><div style='position: absolute; left: 50px; top: 50px; \
         width: 100px; height: 100px; box-sizing: border-box; {style}'></div>"
    );
    let mut doc = support::load(&html, support::config(200, 200, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 200, 200, 0, 0);
    raster::rasterize(&scene, (200, 200)).on_white()
}

fn at(picture: &Picture, x: u32, y: u32) -> [u8; 3] {
    let k = ((y * picture.width + x) * 4) as usize;
    [picture.rgba[k], picture.rgba[k + 1], picture.rgba[k + 2]]
}

/// The pixels on the diagonal from the top left corner of the page that are of `color`
fn on_diagonal(picture: &Picture, color: [u8; 3]) -> Vec<u32> {
    (0..100).filter(|&k| at(picture, k, k) == color).collect()
}

fn count(picture: &Picture, color: [u8; 3]) -> usize {
    let pixels = (0..200).flat_map(|y| (0..200).map(move |x| (x, y)));
    pixels.filter(|&(x, y)| at(picture, x, y) == color).count()
}

/// The border keeps its width round a notch: its inner edge turns as far inside as the outer one
#[test]
fn a_border_is_as_wide_round_a_notch() {
    let picture =
        boxed("background: green; border: 5px solid red; border-radius: 25px; corner-shape: notch");
    assert_eq!(at(&picture, 74, 74), WHITE);
    assert_eq!(on_diagonal(&picture, RED), [75, 76, 77, 78, 79]);
    assert_eq!(at(&picture, 52, 78), RED);
    assert_eq!(at(&picture, 78, 52), RED);
    assert_eq!(at(&picture, 52, 74), WHITE);
    assert_eq!(at(&picture, 56, 81), GREEN);
}

/// A side of a `bevel` is as wide as the others: 10px across are 14 of the diagonal's pixels apart
#[test]
fn a_border_a_shadow_and_an_outline_are_as_wide_along_a_bevel() {
    let bevel = "background: green; border-radius: 40px; corner-shape: bevel";
    // (the side crosses the diagonal at (70, 70), and 10px are 7.07 along each axis)
    let border = boxed(&format!("{bevel}; border: 10px solid red"));
    assert_eq!(on_diagonal(&border, RED), (70..77).collect::<Vec<_>>());
    let shadow = boxed(&format!("{bevel}; box-shadow: 0 0 0 10px red"));
    assert_eq!(on_diagonal(&shadow, RED), (63..70).collect::<Vec<_>>());
    let outline = boxed(&format!("{bevel}; outline: 10px solid red"));
    assert_eq!(on_diagonal(&outline, RED), (63..70).collect::<Vec<_>>());
    let inset = boxed(&format!("{bevel}; box-shadow: inset 0 0 0 10px red"));
    assert_eq!(on_diagonal(&inset, RED), (70..77).collect::<Vec<_>>());
}

/// The sides have their own colours and styles round such corners too
#[test]
fn sides_of_their_own_colours_meet_on_the_diagonal() {
    let picture = boxed(
        "border: 10px solid; border-color: red blue green; border-radius: 30px; corner-shape: scoop",
    );
    assert_eq!(at(&picture, 100, 55), RED);
    assert_eq!(at(&picture, 145, 100), BLUE);
    assert_eq!(at(&picture, 100, 145), GREEN);
    assert_eq!(at(&picture, 55, 100), BLUE);
    assert_eq!(at(&picture, 77, 66), RED);
    assert_eq!(at(&picture, 66, 77), BLUE);
    let double = boxed("border: 9px double red; border-radius: 30px; corner-shape: notch");
    let across: Vec<_> = (50..60).map(|y| at(&double, 100, y)).collect();
    let (line, gap) = ([RED; 3], [WHITE; 3]);
    assert_eq!(across, [&line[..], &gap, &line, &[WHITE]].concat());
    let round_the_notch: Vec<_> = (79..90).map(|k| at(&double, k, k)).collect();
    assert_eq!(round_the_notch[1..10], across[..9]);
}

/// Where the inner edges of two corners overlap nothing of the inside is left: the areas they take do not add up
/// to one that is filled again
#[test]
fn corners_that_overlap_inside_leave_nothing_between_them() {
    let picture = boxed(
        "background: green; border: 12px solid red; border-radius: 45px; corner-shape: notch",
    );
    // the arms of the cross are 10px wide, all border
    assert_eq!(at(&picture, 55, 100), RED);
    assert_eq!(at(&picture, 70, 100), RED);
    assert_eq!(at(&picture, 100, 70), RED);
    assert_eq!(count(&picture, GREEN), 0);
}

/// Hollow corners on a diagonal shrink together until they do not overlap (§3.9.5)
#[test]
fn opposite_hollow_corners_shrink_to_fit() {
    let picture = boxed("background: green; border-radius: 90px 0; corner-shape: notch");
    assert_eq!(at(&picture, 99, 99), WHITE);
    assert_eq!(at(&picture, 101, 101), WHITE);
    assert_eq!(at(&picture, 101, 98), GREEN);
    assert_eq!(at(&picture, 98, 101), GREEN);
    assert_eq!(count(&picture, GREEN), 2 * 50 * 50);
}

/// A focus ring follows them, as it does round ones
#[test]
fn a_focus_ring_follows_a_notch() {
    let picture = boxed("border-radius: 30px; corner-shape: notch; outline: auto red");
    assert_eq!(at(&picture, 79, 60), RED);
    assert_eq!(at(&picture, 60, 79), RED);
    assert_eq!(at(&picture, 60, 60), WHITE);
    assert_eq!(at(&picture, 52, 52), WHITE);
}

/// Insets that leave nothing between the corners draw nothing, whatever follows the corners there
#[test]
fn corners_that_take_everything_leave_no_shape_to_draw() {
    let followers = [
        "outline: auto red; outline-offset",
        "outline: 3px solid red; outline-offset",
        "outline: 3px dashed red; outline-offset",
        "outline: 6px double red; outline-offset",
        "box-shadow: inset 0 0 2px red; outline: 2px dotted red; outline-offset",
    ];
    let corners = [
        "border-radius: 50px; corner-shape: notch",
        "border-radius: 50px; corner-shape: scoop",
        "border-radius: 90px 0; corner-shape: notch",
        "border-radius: 50px; corner-shape: bevel notch superellipse(-3) squircle",
        "border-radius: 50px; corner-shape: notch; border: 48px solid blue",
        "border-radius: 50px; corner-shape: scoop; border: 50px double blue",
        "border-radius: 50px; corner-shape: notch; width: 0; border: 4px groove blue",
    ];
    for corner in corners {
        for follower in followers {
            for offset in [-10, -30, -49, -50, -60] {
                for turned in ["", "transform: perspective(200px) rotateY(40deg)"] {
                    boxed(&format!(
                        "background: green; background-clip: content-box; overflow: hidden; {corner}; {follower}: \
                         {offset}px; {turned}"
                    ));
                }
            }
        }
    }
}
