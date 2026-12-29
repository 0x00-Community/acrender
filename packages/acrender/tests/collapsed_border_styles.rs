//! acrender: collapsed table borders keep their style (libacde#65): dashed, dotted and double
//! borders are drawn cell edge by cell edge as Chrome draws them, not solid. The expected spans
//! (device px from the table's corner) are Chrome 158's, read off its screenshots of the same
//! tables.

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{BezPath, PathEl, Rect, Shape as _};

/// The pieces (each subpath's bounding box, device px) of the fills in `color` painting a table of
/// two rows of three 40 x 20 cells whose borders are `border`, at device `scale`
fn pieces(border: &str, color: [f32; 4], scale: f32) -> Vec<Rect> {
    let html = format!(
        "<style>body {{ margin: 0 }} table {{ border-collapse: collapse }} \
         td {{ width: 40px; height: 20px; padding: 0; border: {border} }}</style>\
         <table><tr><td></td><td></td><td></td></tr><tr><td></td><td></td><td></td></tr></table>"
    );
    let mut doc = support::load(&html, support::config(800, 600, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, f64::from(scale), 800, 600, 0, 0);
    let mut out = Vec::new();
    for command in &scene.commands {
        let RenderCommand::Fill(fill) = command else {
            continue;
        };
        if !matches!(&fill.brush, Paint::Solid(c) if c.components == color) {
            continue;
        }
        let mut subpath = BezPath::new();
        for element in fill.shape.elements().iter().chain([&PathEl::ClosePath]) {
            if matches!(element, PathEl::MoveTo(_)) && !subpath.elements().is_empty() {
                out.push((fill.transform * std::mem::take(&mut subpath)).bounding_box());
            }
            subpath.push(*element);
        }
        if subpath.elements().len() > 1 {
            out.push((fill.transform * subpath).bounding_box());
        }
    }
    out
}

/// The spans along x of the pieces across device row `y` that are at least as wide as they are
/// tall (those of the horizontal borders)
fn along_x(pieces: &[Rect], y: f64) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = pieces
        .iter()
        .filter(|r| r.y0 <= y && y < r.y1 && r.width() >= r.height() - 0.01)
        .map(|r| (round(r.x0), round(r.x1)))
        .collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    spans.dedup();
    spans
}

fn round(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

#[test]
fn a_dashed_collapsed_border_keeps_its_dash_length_and_fits_its_gaps_per_cell_edge() {
    let pieces = pieces("3px dashed rgb(255, 0, 0)", RED, 2.0);
    let top = along_x(&pieces, 1.0);
    // acrender: Chrome has 12px dashes; the first edge covers both corners (92px: 6 dashes,
    // 4px gaps), the next ones only the corner at their end (86px: 5 dashes, 6.5px gaps)
    let expected = [
        (0.0, 12.0),
        (16.0, 28.0),
        (32.0, 44.0),
        (48.0, 60.0),
        (64.0, 76.0),
        (80.0, 92.0),
        (92.0, 104.0),
        (110.5, 122.5),
        (129.0, 141.0),
        (147.5, 159.5),
        (166.0, 178.0),
        (178.0, 190.0),
        (196.5, 208.5),
        (215.0, 227.0),
        (233.5, 245.5),
        (252.0, 264.0),
    ];
    assert_eq!(top, expected);
}

#[test]
fn a_dotted_collapsed_border_puts_a_dot_in_each_corner_it_covers() {
    let pieces = pieces("5px dotted rgb(255, 0, 0)", RED, 2.0);
    let centres: Vec<f64> = along_x(&pieces, 5.0)
        .into_iter()
        .map(|(x0, x1)| round((x0 + x1) / 2.0))
        .collect();
    // acrender: Chrome has 10px dots, 18px apart over the first edge, 20px over the next ones
    let mut expected = vec![5.0, 23.0, 41.0, 59.0, 77.0, 95.0];
    expected.extend([105.0, 125.0, 145.0, 165.0, 185.0]);
    expected.extend([195.0, 215.0, 235.0, 255.0, 275.0]);
    assert_eq!(centres, expected);
}

#[test]
fn a_double_collapsed_border_is_two_lines_with_a_third_between_them() {
    let bands = |scale: f32| {
        let pieces = pieces("7px double rgb(255, 0, 0)", RED, scale);
        let mut bands: Vec<(f64, f64)> = pieces
            .iter()
            .filter(|r| r.width() > r.height())
            .map(|r| (round(r.y0), round(r.y1)))
            .filter(|band| band.1 <= f64::from(scale) * 7.0)
            .collect();
        bands.sort_by(|a, b| a.0.total_cmp(&b.0));
        bands.dedup();
        bands
    };
    // acrender: Chrome has a 2px gap (a third, rounded) and 2.5px lines, in CSS px at either scale
    assert_eq!(bands(1.0), [(0.0, 2.5), (4.5, 7.0)]);
    assert_eq!(bands(2.0), [(0.0, 5.0), (9.0, 14.0)]);
}

#[test]
fn a_thin_double_collapsed_border_is_solid() {
    let pieces = pieces("1px double rgb(255, 0, 0)", RED, 1.0);
    let top: Vec<_> = pieces
        .iter()
        .filter(|r| r.width() > r.height() && r.y0 < 1.0)
        .map(|r| (round(r.y0), round(r.y1)))
        .collect();
    assert_eq!(top, [(0.0, 1.0); 3], "one solid line along each cell's top");
}

/// `v` of 255, as a colour channel
fn channel(v: u8) -> f32 {
    f32::from(v) / 255.0
}

fn grey(v: u8) -> [f32; 4] {
    [channel(v), channel(v), channel(v), 1.0]
}

#[test]
fn an_inset_collapsed_border_is_a_ridge_shaded_as_top_and_left_sides() {
    // Chrome 159 draws a collapsed `inset` border as a `ridge` (CSS 2.1 17.6.2.1) and shades every
    // piece as the top or left side of a box: across each line its outer (top or left) half is
    // the light shade of #888 (221) and its inner half the dark one (52), the table's bottom and
    // right edges included; nothing is drawn in #888 itself
    let light = pieces("6px inset rgb(136, 136, 136)", grey(221), 1.0);
    let dark = pieces("6px inset rgb(136, 136, 136)", grey(52), 1.0);
    assert!(pieces("6px inset rgb(136, 136, 136)", grey(136), 1.0).is_empty());
    let next_to = |piece: &Rect| {
        let vertical = piece.height() > piece.width();
        dark.iter().any(|d| match vertical {
            true => (d.x0 - piece.x1).abs() < 0.01 && d.width() == piece.width(),
            false => (d.y0 - piece.y1).abs() < 0.01 && d.height() == piece.height(),
        })
    };
    assert!(!light.is_empty());
    for piece in &light {
        assert_eq!(piece.width().min(piece.height()), 3.0, "{piece:?}");
        assert!(
            next_to(piece),
            "{piece:?} has its dark half after it: {dark:?}"
        );
    }
}

#[test]
fn an_outset_collapsed_border_is_a_groove_its_odd_pixel_outside() {
    // Chrome 159: a 5px collapsed `outset` black border is a `groove`, its outer half 3px of the
    // dark shade (black is too dark to darken: #545454) and its inner half 2px of the light one
    // (#a8a8a8)
    let dark = pieces("5px outset black", grey(84), 1.0);
    let light = pieces("5px outset black", grey(168), 1.0);
    assert!(!dark.is_empty() && !light.is_empty());
    assert!(
        dark.iter().all(|p| p.width().min(p.height()) == 3.0),
        "{dark:?}"
    );
    assert!(
        light.iter().all(|p| p.width().min(p.height()) == 2.0),
        "{light:?}"
    );
}

/// What is seen of a table of two rows of two 15 x 15 cells, in some rows of pixels: how many of which
/// border there are. `borders` are the one after its first cell (`u`), that after the one below (`d`) and
/// those under the first (`l`) and the second (`r`). Expected is what Chrome 159 has there
fn corner(writing_mode: &str, borders: [&str; 4]) -> String {
    let [u, d, l, r] = borders;
    let html = format!(
        "<style>body {{ margin: 0 }} td {{ width: 15px; height: 15px; padding: 0 }}</style>\
         <table style='border-collapse: collapse; writing-mode: {writing_mode}'>\
         <tr><td style='border-right: {u} #f00; border-bottom: {l} #00f'>\
         <td style='border-bottom: {r} #f0f'>\
         <tr><td style='border-right: {d} #0a0'><td></table>"
    );
    let mut doc = support::load(&html, support::config(100, 100, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 100, 100, 0, 0);
    let picture = raster::rasterize(&scene, (100, 100)).on_white();
    let pixels = picture.rgba.as_chunks::<4>().0;
    let of = |x: usize, y: usize| match pixels[y * 100 + x] {
        [r, g, b, _] if r.min(g).min(b) > 200 => '.',
        [r, _, b, _] if r > 60 && b > 60 => 'r',
        [r, _, _, _] if r > 60 => 'u',
        [_, _, b, _] if b > 60 => 'l',
        _ => 'd',
    };
    let row = |y: usize| {
        let shown = (0..48).map(|x| of(x, y)).collect::<String>();
        let shown = shown.trim_end_matches('.').chars().collect::<Vec<_>>();
        let runs = shown.chunk_by(|a, b| a == b);
        let runs = runs.map(|run| format!("{}{}", run.len(), run[0]));
        runs.collect::<Vec<_>>().join(" ")
    };
    [3, 15, 17, 19, 21, 23, 30].map(row).join(" / ")
}

#[test]
fn a_corner_is_of_the_strongest_border_there() {
    let cases = [
        (
            ["9px double", "9px double", "9px double", "9px double"],
            "15. 3u 3. 3u / 24l 15r / 24l 15r / 15. 3u 3. 3u / 24l 15r / 24l 15r / 15. 3d 3. 3d",
        ),
        (
            ["9px double", "9px double", "6px dashed", "6px dashed"],
            "15. 3u 3. 3u / 15l 3u 3. 3u 15r / 15l 3u 3. 3u 15r / 15l 3u 3. 3u 15r / 15. 3d 3. 3d / 15. 3d 3. 3d / 15. 3d 3. 3d",
        ),
        (
            ["6px double", "9px solid", "9px double", "9px dashed"],
            "17. 2u 2. 2u / 24l 15r / 24l 15r / 24. 15r / 24l 15r / 24l 15r / 15. 9d",
        ),
        (
            ["6px dashed", "0px none", "6px double", "9px solid"],
            "15. 6u / 15. 21r / 15l 21r / 15. 21r / 15l 21r / 15. 21r / ",
        ),
        (
            ["9px dashed", "9px ridge", "9px dashed", "6px dashed"],
            "15. 9u / 24l / 24l 15r / 24l 15r / 24l 15r / 24l / 15. 9d",
        ),
        (
            ["9px double", "6px solid", "9px double", "0px none"],
            "15. 3u 3. 3u / 24l / 24l / 15. 3u 3. 3u / 24l / 24l / 17. 6d",
        ),
        (
            ["9px double", "9px solid", "0px none", "6px solid"],
            "15. 3u 3. 3u / 15. 3u 3. 3u 15r / 15. 3u 3. 3u 15r / 15. 3u 3. 3u 15r / 15. 9d / 15. 9d / 15. 9d",
        ),
    ];
    for (borders, expected) in cases {
        assert_eq!(corner("horizontal-tb", borders), expected, "{borders:?}");
    }
}

#[cfg(feature = "writing-mode")]
#[test]
fn the_borders_of_a_vertical_table_are_where_its_cells_are() {
    let cases = [
        (
            ["9px double", "9px double", "9px solid", "9px solid"],
            "15. 3d 3. 3d 15. 3u 3. 3u / 15. 3d 3. 3d 15l 3u 3. 3u / 15. 3d 3. 3d 15l 3u 3. 3u / 15. 3d 3. 3d 15l 3u 3. 3u / 15. 3d 3. 3d 15l 3u 3. 3u / 15. 3d 3. 3d 15l 3u 3. 3u / ",
        ),
        (
            ["6px dashed", "0px none", "6px double", "9px solid"],
            "30. 6u / 15. 21l /  / 15. 21l /  /  / ",
        ),
        (
            ["9px double", "9px solid", "0px none", "6px solid"],
            "15. 9d 15. 3u 3. 3u /  /  /  /  /  / 20. 24r",
        ),
    ];
    for (borders, expected) in cases {
        assert_eq!(corner("vertical-rl", borders), expected, "{borders:?}");
    }
}

#[cfg(feature = "writing-mode")]
#[test]
fn the_borders_of_a_table_whose_lines_go_up_are_where_its_cells_are() {
    let cases = [
        (
            ["9px double", "9px double", "6px dashed", "6px dashed"],
            " / 15r 3u 3. 3u / 15r 3u 3. 3u / 15r 3u 3. 3u 15. 3d 3. 3d / 15. 3u 3. 3u 15. 3d 3. 3d / 15. 3u 3. 3u 15. 3d 3. 3d / 15. 3u 3. 3u 15. 3d 3. 3d",
        ),
        (
            ["6px dashed", "0px none", "6px double", "9px solid"],
            " / 21r / 21r / 21r / 21r / 21r / 15. 6u",
        ),
        (
            ["9px double", "6px solid", "9px double", "0px none"],
            " / 15. 3u 3. 3u 15. 6d / 15. 3u 3. 3u 15. 6d / 15. 3u 3. 3u 15. 6d / 15. 3u 3. 3u 15. 6d / 15. 3u 3. 3u 15. 6d / 15l 3u 3l 3u 15. 6d",
        ),
    ];
    for (borders, expected) in cases {
        assert_eq!(corner("sideways-lr", borders), expected, "{borders:?}");
    }
}
