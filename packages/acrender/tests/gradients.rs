//! acrender: the geometry and the stops of CSS gradients, as Chrome 159 paints them

mod support;

use acde_scene::peniko::color::{ColorSpaceTag, HueDirection, Srgb};
use acde_scene::peniko::{Extend, Gradient, GradientKind};
use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::Affine;

/// The gradient in a box of 100 x 50 px, and where its space is, at `scale` device px per CSS px
fn gradient(css: &str, scale: f32) -> (Gradient, Affine) {
    let html = format!(
        "<!DOCTYPE html><style>body {{ margin: 0 }}</style><div style='width: 100px; height: 50px; background: {css}'></div>"
    );
    let mut doc = support::load(&html, support::config(400, 400, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, f64::from(scale), 400, 400, 0, 0);
    let mut found = scene
        .commands
        .into_iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill) => match fill.brush {
                Paint::Gradient(g) => Some((g, fill.brush_transform.unwrap_or_default())),
                _ => None,
            },
            _ => None,
        });
    found.next().unwrap_or_else(|| panic!("no gradient: {css}"))
}

/// The color at `offset` between a gradient's stops
fn color(gradient: &Gradient, offset: f32) -> [u8; 3] {
    let stops = &gradient.stops;
    let color = match stops.iter().position(|stop| stop.offset > offset) {
        Some(0) => stops[0].color,
        Some(after) => {
            let (a, b) = (stops[after - 1], stops[after]);
            let t = (offset - a.offset) / (b.offset - a.offset);
            let mix = a
                .color
                .interpolate(b.color, ColorSpaceTag::Srgb, HueDirection::Shorter);
            mix.eval(t)
        }
        None => stops.last().unwrap().color,
    };
    let [r, g, b, _] = color.to_alpha_color::<Srgb>().to_rgba8().to_u8_array();
    [r, g, b]
}

/// Where a linear gradient starts and ends
fn line(css: &str) -> [f64; 4] {
    let (gradient, _) = gradient(css, 1.0);
    let GradientKind::Linear(line) = gradient.kind else {
        panic!("{css} is not linear");
    };
    [line.start.x, line.start.y, line.end.x, line.end.y].map(|v| (v * 100.0).round() / 100.0)
}

#[test]
fn a_line_to_a_corner_has_the_other_corners_in_its_middle() {
    assert_eq!(line("linear-gradient(red, blue)"), [50.0, 0.0, 50.0, 50.0]);
    assert_eq!(
        line("linear-gradient(to left, red, blue)"),
        [100.0, 25.0, 0.0, 25.0]
    );
    assert_eq!(
        line("linear-gradient(to top right, red, blue)"),
        [30.0, 65.0, 70.0, -15.0]
    );
}

/// The line is the tile's, not the box's
#[test]
fn a_line_is_in_the_middle_of_its_tile() {
    assert_eq!(
        line("linear-gradient(90deg, red, blue) 0 0 / 20px 10px"),
        [0.0, 5.0, 20.0, 5.0]
    );
}

#[test]
fn stops_without_a_place_are_evenly_between_their_neighbours() {
    let (even, _) = gradient(
        "linear-gradient(90deg, red 20%, yellow, lime, blue 80%)",
        1.0,
    );
    let offsets: Vec<_> = even
        .stops
        .iter()
        .map(|s| (s.offset * 100.0).round())
        .collect();
    assert_eq!(offsets, [0.0, 20.0, 40.0, 60.0, 80.0, 100.0]);
    let (hint, _) = gradient("linear-gradient(90deg, red 0%, 20%, blue 60%, lime)", 1.0);
    assert_eq!(color(&hint, 0.8), [0, 128, 128]);
    assert_eq!(color(&hint, 0.2), [128, 0, 127]);
}

#[test]
fn colors_mix_in_the_space_that_is_asked_for() {
    let middle = |css: &str| color(&gradient(css, 1.0).0, 0.5);
    let near = |css: &str, want: [u8; 3]| {
        let got = middle(css);
        let far = got.iter().zip(want).any(|(a, b)| a.abs_diff(b) > 2);
        assert!(!far, "{css}: {got:?}, not {want:?}");
    };
    near("linear-gradient(90deg, red, lime)", [128, 128, 0]);
    near(
        "linear-gradient(90deg in srgb-linear, red, lime)",
        [188, 188, 0],
    );
    near("linear-gradient(90deg in xyz, red, lime)", [188, 188, 0]);
    near("linear-gradient(90deg in oklab, red, blue)", [140, 83, 162]);
    near(
        "linear-gradient(90deg in hsl longer hue, red, lime)",
        [0, 0, 255],
    );
    // colors that are not of old mix in Oklab
    near(
        "linear-gradient(90deg, color(srgb 1 0 0), color(srgb 0 0 1))",
        [140, 83, 162],
    );
    near("radial-gradient(in srgb-linear, red, lime)", [188, 188, 0]);
    near("conic-gradient(in srgb-linear, red, lime)", [188, 188, 0]);
}

#[test]
fn a_radius_is_in_device_px() {
    for scale in [1.0, 2.0] {
        let (gradient, own) = gradient(
            "radial-gradient(circle 30px at 10px 20px, red, blue)",
            scale,
        );
        let GradientKind::Radial(circle) = gradient.kind else {
            panic!("not radial");
        };
        let s = f64::from(scale);
        let radius = f64::from(circle.end_radius);
        assert_eq!(
            own * kurbo::Point::new(radius, 0.0),
            (40.0 * s, 20.0 * s).into()
        );
    }
}

#[test]
fn a_repeated_radial_gradient_starts_at_its_first_stop() {
    let of = |css: &str| {
        let (gradient, own) = gradient(css, 1.0);
        let GradientKind::Radial(circle) = gradient.kind else {
            panic!("not radial");
        };
        let unit = own.as_coeffs()[0] as f32;
        assert_eq!(gradient.extend, Extend::Repeat);
        [circle.start_radius * unit, circle.end_radius * unit].map(f32::round)
    };
    assert_eq!(
        of("repeating-radial-gradient(circle 40px, red 5px, blue 20px)"),
        [5.0, 20.0]
    );
    assert_eq!(
        of("repeating-radial-gradient(circle 40px, red 12px, blue 20px)"),
        [4.0, 12.0]
    );
    assert_eq!(
        of("repeating-radial-gradient(circle 40px, red -5px, blue 10px)"),
        [10.0, 25.0]
    );
}

#[test]
fn stops_out_of_reach_keep_their_colors_where_they_are() {
    let (outside, own) = gradient("radial-gradient(circle 30px, red -50%, blue 150%)", 1.0);
    let GradientKind::Radial(circle) = outside.kind else {
        panic!("not radial");
    };
    assert_eq!((own.as_coeffs()[0].round(), circle.end_radius), (30.0, 1.5));
    assert_eq!(color(&outside, 0.0), [191, 0, 64]);
    let (turns, _) = gradient("conic-gradient(red -90deg, blue 630deg)", 1.0);
    assert_eq!(
        (color(&turns, 0.0), color(&turns, 1.0)),
        ([223, 0, 32], [96, 0, 159])
    );
}

#[test]
fn a_gradient_with_no_way_to_go_is_its_last_color() {
    for css in [
        "radial-gradient(circle 0px, red, blue)",
        "radial-gradient(0px 30px, red, blue)",
        "repeating-linear-gradient(90deg, red 10px, blue 10px)",
        "repeating-conic-gradient(red 10deg, blue 10deg)",
    ] {
        let (solid, _) = gradient(css, 1.0);
        assert_eq!(
            [0.0, 0.5, 1.0].map(|at| color(&solid, at)),
            [[0, 0, 255]; 3],
            "{css}"
        );
    }
}

#[test]
fn a_gradient_of_old_starts_at_the_side_it_names() {
    let old = |rest: &str| line(&format!("-webkit-linear-gradient({rest}, red, blue)"));
    assert_eq!(old("top"), [50.0, 0.0, 50.0, 50.0]);
    assert_eq!(old("right"), [100.0, 25.0, 0.0, 25.0]);
    // from corner to corner
    assert_eq!(old("left top"), [0.0, 0.0, 100.0, 50.0]);
    // counted from three o'clock to the left
    assert_eq!(old("0"), [0.0, 25.0, 100.0, 25.0]);
    assert_eq!(old("90deg"), [50.0, 50.0, 50.0, 0.0]);
    assert_eq!(
        line("-webkit-gradient(linear, 10 20%, right bottom, from(red), to(blue))"),
        [10.0, 10.0, 100.0, 50.0]
    );
}

#[test]
fn a_gradient_between_points_sorts_its_stops() {
    let stops = "color-stop(.8, blue), color-stop(.2, red)";
    let (sorted, _) = gradient(
        &format!("-webkit-gradient(linear, 0 0, 10 0, {stops})"),
        1.0,
    );
    let colors = [0.1, 0.5, 0.9].map(|at| color(&sorted, at));
    assert_eq!(colors, [[255, 0, 0], [128, 0, 128], [0, 0, 255]]);
    let (flat, _) = gradient(&format!("-webkit-gradient(linear, 5 5, 5 5, {stops})"), 1.0);
    assert_eq!(color(&flat, 0.0), [0, 0, 255]);
}

#[test]
fn a_gradient_between_circles_has_both() {
    let css = "-webkit-gradient(radial, 10 20, 5, center center, 30, from(red), to(blue))";
    let (circles, own) = gradient(css, 2.0);
    let GradientKind::Radial(circle) = circles.kind else {
        panic!("not radial");
    };
    assert_eq!(own, kurbo::Affine::IDENTITY);
    assert_eq!(circle.start_center, (20.0, 40.0).into());
    assert_eq!(circle.end_center, (100.0, 50.0).into());
    assert_eq!((circle.start_radius, circle.end_radius), (10.0, 60.0));
}

#[test]
fn a_step_at_the_end_of_a_radial_gradient_is_seen() {
    let (gradient, _) = gradient("radial-gradient(10px at 0 0, red 100%, blue 0)", 1.0);
    let (red, blue) = ([255, 0, 0], [0, 0, 255]);
    let known = [0.0, 0.5, 0.98, 0.99, 1.0].map(|offset| color(&gradient, offset));
    assert_eq!(known, [red, red, red, blue, blue]);
}

#[test]
fn a_color_without_a_component_has_that_of_its_neighbours() {
    let (gradient, _) = gradient(
        "linear-gradient(90deg in srgb, black, color(srgb none 0 0), white)",
        1.0,
    );
    let reds: Vec<_> = (gradient.stops.iter())
        .map(|stop| (stop.offset, stop.color.components[0]))
        .collect();
    assert_eq!(reds, [(0.0, 0.0), (0.5, 0.0), (0.5, 1.0), (1.0, 1.0)]);
}
