//! acrender: backgrounds of many small tiles, as pixels: a dot grid, graph paper and a chequerboard show wherever they
//! are and however many tiles they have

mod support;

#[path = "support/raster.rs"]
mod raster;

use acde_scene::{Paint, RenderCommand, Scene};

const SIDE: u32 = 200;

fn scene(style: &str) -> Scene {
    let html =
        format!("<!DOCTYPE html><style>body {{ margin: 0 }} div {{ {style} }}</style><div></div>");
    let mut doc = support::load(&html, support::config(SIDE, SIDE, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, SIDE, SIDE, 0, 0);
    scene
}

/// The red of the pixels of a part of a row or a column, `#` for none of it, `.` for all and `+` for between
fn marks(scene: &Scene, places: impl Iterator<Item = (u32, u32)>) -> String {
    let picture = raster::rasterize(scene, (SIDE, SIDE)).on_white();
    let mark = |(x, y): (u32, u32)| match picture.rgba[((y * SIDE + x) * 4) as usize] {
        0..8 => '#',
        248.. => '.',
        _ => '+',
    };
    places.map(mark).collect()
}

fn row(scene: &Scene, y: u32, xs: std::ops::Range<u32>) -> String {
    marks(scene, xs.map(|x| (x, y)))
}

fn column(scene: &Scene, x: u32, ys: std::ops::Range<u32>) -> String {
    marks(scene, ys.map(|y| (x, y)))
}

#[test]
fn a_pattern_of_more_than_a_few_hundred_tiles_shows() {
    let board = "width: 200px; height: 200px; background-image: linear-gradient(90deg, #000 50%, transparent 50%)";
    for size in ["4px 4px", "4px 2px", "4px 0.1px"] {
        let board = scene(&format!("{board}; background-size: {size}"));
        assert_eq!(row(&board, 0, 0..12), "##..##..##..", "{size}");
        assert_eq!(row(&board, 199, 188..200), "##..##..##..", "{size}");
    }
    let dots = scene(
        "width: 200px; height: 200px; background: radial-gradient(#000 1px, transparent 1px) 1px 1px / 5px 5px",
    );
    // the middle of a dot is in the middle of a pixel
    assert_eq!(row(&dots, 3, 0..10), "...#....#.");
    assert_eq!(column(&dots, 3, 0..10), "...#....#.");
    assert_eq!(row(&dots, 1, 0..10), "..........");
}

#[test]
fn tiles_that_end_within_pixels_have_no_seams() {
    let filled = "width: 200px; height: 200px; background-image: linear-gradient(#000, #000)";
    for size in ["10.5px 7.3px", "33.33% 33.33%", "3.7px 100%"] {
        let filled = scene(&format!("{filled}; background-size: {size}"));
        assert_eq!(row(&filled, 7, 0..200), "#".repeat(200), "{size}");
        assert_eq!(column(&filled, 10, 0..200), "#".repeat(200), "{size}");
    }
    let halves = scene(
        "width: 200px; height: 200px; background: linear-gradient(90deg, #000 50%, transparent 50%) 0 0 / 10.5px 5px",
    );
    assert_eq!(
        row(&halves, 0, 0..42),
        "#####.....######.....#####.....######....."
    );
}

#[test]
fn many_tiles_with_space_between_them_show() {
    let spaced = scene(
        "width: 199px; height: 199px; background: linear-gradient(#000, #000) 0 0 / 3px 3px space",
    );
    // a pixel is shared out among the 65 spaces of a row
    let row = row(&spaced, 1, 0..199);
    assert!(row.starts_with("###") && row.ends_with("###"), "{row}");
    assert!(row.matches('.').count() < 4, "{row}");
}

#[test]
fn a_few_tiles_are_gradients() {
    let few = scene(
        "width: 200px; height: 200px; background: linear-gradient(#000, #fff) 0 0 / 20px 20px",
    );
    let gradients = few.commands.iter().filter(|command| {
        matches!(command, RenderCommand::Fill(fill) if matches!(fill.brush, Paint::Gradient(_)))
    });
    assert_eq!(gradients.count(), 100);
}
