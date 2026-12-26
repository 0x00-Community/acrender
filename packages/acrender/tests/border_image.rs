//! acrender: what `border-image` paints, as Chrome 159 does
#[path = "support/raster.rs"]
mod raster;
mod support;

const W: usize = 100;
const H: usize = 100;

const RED: [u8; 3] = [255, 0, 0];
const LIME: [u8; 3] = [0, 255, 0];
const BLUE: [u8; 3] = [0, 0, 255];
const BLACK: [u8; 3] = [0; 3];
const WHITE: [u8; 3] = [255; 3];

/// Ten px of red, lime for the most part and ten px of blue across, sliced ten px from each side
const BANDS: &str = "linear-gradient(90deg, #f00 10px, #0f0 10px calc(100% - 10px), \
                     #00f calc(100% - 10px)) 10";

/// The colours at `points` of the page with a box of 60px by 60px, 20px from its corner, with a
/// black border of 10px and this style
fn colours(style: &str, points: &[(usize, usize)]) -> Vec<[u8; 3]> {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }} div {{ position: absolute; left: 20px; \
         top: 20px; width: 40px; height: 40px; border: 10px solid black; {style} }}</style><div></div>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = acde_scene::Scene::new();
    let size = (W as u32, H as u32);
    acrender::paint_scene(&mut scene, &mut doc, 1.0, size.0, size.1, 0, 0);
    let shot = raster::rasterize(&scene, size).on_white();
    let at = |&(x, y): &(usize, usize)| shot.rgba[(y * W + x) * 4..][..3].try_into().unwrap();
    points.iter().map(at).collect()
}

#[test]
fn the_image_takes_the_place_of_the_border() {
    let points = [(25, 25), (50, 25), (75, 50), (50, 50), (25, 75)];
    let image = colours(&format!("border-image: {BANDS}"), &points);
    assert_eq!(image, [RED, LIME, BLUE, WHITE, RED]);
    let filled = colours(&format!("border-image: {BANDS} fill"), &points);
    assert_eq!(filled, [RED, LIME, BLUE, LIME, RED]);
    let none = colours("border-image: none", &points);
    assert_eq!(none, [BLACK, BLACK, BLACK, WHITE, BLACK]);
    // corners are not rounded
    let round = colours(
        &format!("border-image: {BANDS}; border-radius: 30px"),
        &[(21, 21)],
    );
    assert_eq!(round, [RED]);
}

#[test]
fn widths_and_outsets_say_where_the_image_goes() {
    let points = [(22, 50), (28, 50), (35, 50), (41, 50), (12, 50)];
    let of = |rest: &str| colours(&format!("border-image: {BANDS} {rest}"), &points);
    assert_eq!(of("/ 5px"), [RED, WHITE, WHITE, WHITE, WHITE]);
    assert_eq!(of("/ 2"), [RED, RED, RED, WHITE, WHITE]);
    assert_eq!(of("/ 25%"), [RED, RED, WHITE, WHITE, WHITE]);
    assert_eq!(of("/ auto"), [RED, RED, WHITE, WHITE, WHITE]);
    assert_eq!(of("/ 1 / 10px"), [WHITE, WHITE, WHITE, WHITE, RED]);
    // widths that do not fit shrink together
    assert_eq!(of("/ 90px"), [RED, RED, RED, RED, WHITE]);
    // a border of no style has no width, which a length does not need
    let unstyled = |rest: &str| {
        let style = format!("border-style: none; border-image: {BANDS} {rest}");
        colours(&style, &[(22, 40)])
    };
    assert_eq!(unstyled("/ 1"), [WHITE]);
    assert_eq!(unstyled("/ 5px"), [RED]);
}

/// The box is out of the window, what its image reaches is not
#[test]
fn an_image_past_a_box_out_of_the_window_is_painted() {
    let style = format!("left: -80px; border-image: {BANDS} / 1 / 0 40px 0 0");
    assert_eq!(colours(&style, &[(15, 50), (25, 50)]), [BLUE, WHITE]);
}

/// The top edge has 40px of the image, ten of them black and the rest lime, which are 16px in its
/// room of 52px
#[test]
fn edges_repeat_as_told() {
    let bands = "linear-gradient(90deg, #f00 10px, #000 10px 20px, #0f0 20px 50px, #00f 50px)";
    let of = |rule: &str| {
        let style = format!("border-image: {bands} 10 / 4px {rule}");
        colours(&style, &[(24, 22), (35, 22), (41, 22), (42, 22)])
    };
    assert_eq!(of("stretch"), [BLACK, BLACK, LIME, LIME]);
    // one in the middle, from 42px to 58px
    assert_eq!(of("repeat"), [LIME, LIME, LIME, BLACK]);
    // three of 17px
    assert_eq!(of("round"), [BLACK, LIME, BLACK, BLACK]);
    // three with 1px between them and at the ends
    assert_eq!(of("space"), [WHITE, LIME, WHITE, BLACK]);
}
