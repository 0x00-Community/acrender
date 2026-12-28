//! acrender: a border whose sides differ is painted side by side in the order and with the corner
//! cuts of Blink's `BoxBorderPainter` (render/box_border.rs). These pin the paint plan; the pixels
//! it gives were compared with real-DSF Chrome screenshots of the same boxes at 1x, 2x and 3x.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{PathEl, Point};
use peniko::Compose;

/// What painting `<div style="{style}">` (60 x 40 px, at the page's corner) at device `scale`
/// does, one line per command: fills as their colour (8-bit RGBA) and their points (device px),
/// layers as their opacity and compositing
fn plan(style: &str, scale: f32) -> Vec<String> {
    let html = format!(
        "<style>body {{ margin: 0 }} div {{ width: 60px; height: 40px; {style} }}</style><div></div>"
    );
    let mut doc = support::load(&html, support::config(800, 600, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, f64::from(scale), 800, 600, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill) => {
                let Paint::Solid(color) = &fill.brush else {
                    return None;
                };
                let rgba = color.to_rgba8();
                let points: Vec<String> = (fill.transform * fill.shape.clone())
                    .elements()
                    .iter()
                    .filter_map(|element| match element {
                        PathEl::MoveTo(p) | PathEl::LineTo(p) => Some(point(*p)),
                        _ => None,
                    })
                    .collect();
                Some(format!(
                    "fill {} {} {} {} {}",
                    rgba.r,
                    rgba.g,
                    rgba.b,
                    rgba.a,
                    points.join(" ")
                ))
            }
            RenderCommand::PushLayer(layer) => Some(format!(
                "layer {} {}",
                layer.alpha,
                if layer.blend.compose == Compose::Plus {
                    "plus"
                } else {
                    "over"
                }
            )),
            RenderCommand::PushClipLayer(_) => Some("clip".to_string()),
            RenderCommand::PopLayer => Some("pop".to_string()),
            _ => None,
        })
        .collect()
}

fn point(p: Point) -> String {
    format!("{},{}", p.x.round(), p.y.round())
}

#[test]
fn sides_are_painted_top_bottom_right_left_and_the_later_ones_cut_on_the_diagonals() {
    let plan = plan(
        "border: 10px solid; border-color: red green blue orange",
        2.0,
    );
    // acrender: the top and bottom run square into the corners; the right and left are quads cut
    // from the outer corners to the inner ones, over them (Chrome: one 50/50 pixel per row on
    // each diagonal, no background showing through)
    assert_eq!(
        plan,
        [
            "fill 255 0 0 255 0,0 160,0 160,20 0,20",
            "fill 0 0 255 255 0,100 160,100 160,120 0,120",
            "fill 0 128 0 255 140,20 140,100 160,120 160,0",
            "fill 255 165 0 255 0,0 0,120 20,100 20,20",
        ]
    );
}

#[test]
fn translucent_sides_are_painted_opaque_in_layers_of_their_opacity() {
    let plan = plan(
        "border: 10px solid; border-color: rgb(255 0 0) rgb(0 128 0 / .5) rgb(0 0 255 / .25) \
         rgb(255 128 0 / .5)",
        1.0,
    );
    // acrender: Blink's PaintOpacityGroup: the .5 sides opaque in a .5 layer, the .25 side inside
    // it at .5, the opaque top last; each side is cut where it meets one painted before it and
    // runs square into a corner the opaque top covers later
    assert_eq!(
        plan,
        [
            "layer 0.5 over",
            "fill 0 0 255 128 0,50 80,50 80,60 0,60",
            "fill 0 128 0 255 70,0 70,50 80,60 80,0",
            "fill 255 128 0 255 0,0 0,60 10,50 10,0",
            "pop",
            "fill 255 0 0 255 0,0 10,10 70,10 80,0",
        ]
    );
}

#[test]
fn dots_run_unclipped_into_a_corner_a_solid_side_covers_later() {
    let plan = plan(
        "border: 10px dotted green; border-left: 10px solid red",
        1.0,
    );
    // acrender: the dotted sides first, unclipped (Chrome shows the corner dots' outer halves
    // beside the red side's cut), the solid side last, cut on its diagonals
    let red = plan
        .iter()
        .position(|line| line.starts_with("fill 255 0 0"))
        .unwrap();
    assert_eq!(red, plan.len() - 1, "{plan:?}");
    assert_eq!(plan[red], "fill 255 0 0 255 0,0 0,60 10,50 10,10");
    assert!(
        plan[..red]
            .iter()
            .all(|line| line.starts_with("fill 0 128 0")),
        "{plan:?}"
    );
}

#[test]
fn a_corner_two_double_sides_are_cut_at_is_painted_by_adding_their_shares() {
    let plan = plan(
        "border: 10px double rgb(204 0 0); border-right: 10px solid rgb(0 102 204)",
        1.0,
    );
    // acrender: top, bottom and left are cut against each other at the top left and bottom left
    // corners; each corner is one layer holding both sides' shares, the later one added (Chrome:
    // the stripes meet square there, no seam)
    let plus = plan.iter().filter(|line| *line == "layer 1 plus").count();
    assert_eq!(plus, 2, "{plan:?}");
    let blue = plan
        .iter()
        .position(|line| line.starts_with("fill 0 102 204"))
        .unwrap();
    assert_eq!(blue, plan.len() - 1, "{plan:?}");
    assert_eq!(plan[blue], "fill 0 102 204 255 70,10 70,50 80,60 80,0");
}

#[test]
fn a_huge_border_or_box_paints_without_overflowing() {
    // acrender: page CSS sets these lengths. Blink saturates them at LayoutUnit's limit, and so
    // must the painter: no overflow (a panic in debug builds), and no side longer than the limit
    const LIMIT: f64 = 33_554_431.0;
    let colors = "border-color: red green blue orange";
    // the style and whether its border reaches the painter (an infinite border width resolves
    // to 0 before paint, and an infinite box at 3x is culled before it)
    let cases = [
        (format!("border: 1e9px solid; {colors}"), true),
        (format!("border: 1e9px double; {colors}"), true),
        (format!("border: 1e9px groove; {colors}"), true),
        (
            "border: 1e9px double red; border-right: 3e9px solid blue".to_string(),
            true,
        ),
        (
            format!("width: 1e9px; height: 1e9px; border: 10px double; {colors}"),
            true,
        ),
        (
            format!("margin-left: -1e9px; width: 3e9px; border: 10px ridge; {colors}"),
            true,
        ),
        (
            format!("margin-top: -1e9px; height: 2e9px; border: 10px ridge; {colors}"),
            true,
        ),
        (
            format!("position: relative; left: -3e9px; border: 2e9px double; {colors}"),
            true,
        ),
        (
            format!("border: 1e9px double; border-radius: 9px; {colors}"),
            true,
        ),
        (
            format!("border: 1e9px groove; border-radius: 1e9px; {colors}"),
            true,
        ),
        (
            format!("width: 1e9px; border: 9px dotted; border-radius: 3e9px; {colors}"),
            true,
        ),
        (
            format!(
                "margin-left: -1e9px; width: 3e9px; border: 9px ridge; border-radius: 9px; {colors}"
            ),
            true,
        ),
        (
            format!("border: calc(infinity * 1px) double; {colors}"),
            false,
        ),
        (
            format!("width: calc(infinity * 1px); border: 9px groove; {colors}"),
            false,
        ),
    ];
    for (style, painted) in &cases {
        for scale in [1.0, 3.0] {
            let plan = plan(style, scale);
            let fills: Vec<_> = plan
                .iter()
                .filter(|line| line.starts_with("fill"))
                .collect();
            assert!(!painted || !fills.is_empty(), "{style}: {plan:?}");
            for fill in fills {
                let coords: Vec<f64> = fill
                    .split([' ', ','])
                    .skip(5)
                    .map(|v| v.parse().expect("a coordinate"))
                    .collect();
                assert!(coords.iter().all(|v| v.is_finite()), "{style}: {fill}");
                for axis in [0, 1] {
                    let along = coords.iter().skip(axis).step_by(2);
                    let (min, max) =
                        along.fold((f64::MAX, f64::MIN), |(lo, hi), v| (lo.min(*v), hi.max(*v)));
                    assert!(max - min <= LIMIT, "{style} @{scale}: {fill}");
                }
            }
        }
    }
}

/// The fills of `color` (8-bit RGB) painting `html` on an 800 x 600 page at device `scale`,
/// as their points (device px, unrounded)
fn fills_of(html: &str, scale: f32, color: [u8; 3]) -> Vec<Vec<Point>> {
    let mut doc = support::load(html, support::config(800, 600, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, f64::from(scale), 800, 600, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill) => {
                let Paint::Solid(c) = &fill.brush else {
                    return None;
                };
                let rgba = c.to_rgba8();
                ([rgba.r, rgba.g, rgba.b] == color).then(|| {
                    (fill.transform * fill.shape.clone())
                        .elements()
                        .iter()
                        .filter_map(|element| match element {
                            PathEl::MoveTo(p) | PathEl::LineTo(p) => Some(*p),
                            _ => None,
                        })
                        .collect()
                })
            }
            _ => None,
        })
        .collect()
}

#[test]
fn an_inline_box_at_a_fractional_place_paints_its_sides_on_whole_pixels() {
    // acrender: Blink paints an inline box's border on its pixel-snapped rect; a 4px double
    // side 10.4px in is two 1px stripes at x 10 and 13 (Chrome), not smeared from 10.4 to 14.4
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
        <span style='margin-left: 10.4px; border-left: 4px double red; \
        border-right: 4px solid blue'>x</span>";
    let stripes = fills_of(html, 1.0, [255, 0, 0]);
    let columns: Vec<(f64, f64)> = stripes
        .iter()
        .map(|points| {
            let xs = points.iter().map(|p| p.x);
            (
                xs.clone().fold(f64::MAX, f64::min),
                xs.fold(f64::MIN, f64::max),
            )
        })
        .collect();
    assert_eq!(columns, [(10.0, 11.0), (13.0, 14.0)], "{stripes:?}");
}

#[test]
fn a_background_ends_under_the_opaque_border_of_a_rounded_box() {
    // where a box at 10,10 of 100 x 60 px has its red background: under an opaque border the edge is
    // in the middle of it, so that no red mixes into the antialiased edge
    let of = |style: &str| {
        let html = format!(
            "<style>div {{ position: absolute; box-sizing: border-box; left: 10px; top: 10px; \
             width: 100px; height: 60px; background: red; {style} }}</style><div></div>"
        );
        let fills = fills_of(&html, 1.0, [255, 0, 0]);
        let points = fills.concat();
        let (xs, ys) = (points.iter().map(|p| p.x), points.iter().map(|p| p.y));
        [
            xs.clone().fold(f64::MAX, f64::min),
            ys.clone().fold(f64::MAX, f64::min),
            xs.fold(f64::MIN, f64::max),
            ys.fold(f64::MIN, f64::max),
        ]
    };
    let whole = [10.0, 10.0, 110.0, 70.0];
    let round = "border-radius: 12px; border: 4px solid #333";
    assert_eq!(of(round), [12.0, 12.0, 108.0, 68.0]);
    assert_eq!(
        of(&format!("{round}; border-width: 2px 4px 6px 8px")),
        [14.0, 11.0, 108.0, 67.0]
    );
    assert_eq!(
        of(&format!("{round}; border: 6px double #333")),
        [11.0, 11.0, 109.0, 69.0]
    );
    for other in [
        "border: 4px solid #333",
        &format!("{round}; border-color: rgb(0 0 0 / .5)"),
        &format!("{round}; border-style: dashed"),
        &format!("{round}; border-left: none"),
    ] {
        assert_eq!(of(other), whole, "{other}");
    }
}
