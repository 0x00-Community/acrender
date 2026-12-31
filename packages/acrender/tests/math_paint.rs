//! acrender: what a formula draws beside its text: the bars of fractions and roots and the glyphs of operators
//! (MathML Core §3.2.4.3, §3.3.2, §3.3.3), in the font of acdom's tests, all of whose glyphs are rectangles

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::Scene;
use parley::fontique::{Blob, Collection, CollectionOptions, SourceCache};
use raster::rasterize;
use std::ops::Range;
use std::sync::Arc;

const FONT: &[u8] = include_bytes!("../../acdom/assets/test-fonts/math.ttf");
const SIZE: (u32, u32) = (300, 300);

/// Rows that look the same, and where the runs of green pixels in them are
type Rows = (Range<u32>, Vec<(u32, u32)>);

fn green(formula: &str) -> Vec<Rows> {
    let mut fonts = parley::FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    fonts
        .collection
        .register_fonts(Blob::new(Arc::new(FONT)), None);
    let config = acdom::DocumentConfig {
        font_ctx: Some(fonts),
        ..support::config(SIZE.0, SIZE.1, 1.0, None)
    };
    let page = format!(
        "<!doctype html><style>body {{ margin: 0 }} math {{ font: 100px 'Test Math'; color: green }}</style><math>{formula}</math>"
    );
    let mut doc = support::load(&page, config);
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, SIZE.0, SIZE.1, 0, 0);
    let picture = rasterize(&scene, SIZE).on_white();
    let mut rows: Vec<Rows> = Vec::new();
    for y in 0..SIZE.1 {
        let is_green = |x: u32| {
            let at = ((y * SIZE.0 + x) * 4) as usize;
            picture.rgba[at..at + 3] == [0, 128, 0]
        };
        let mut runs = Vec::new();
        let mut start = None;
        for x in 0..=SIZE.0 {
            match (start, x < SIZE.0 && is_green(x)) {
                (None, true) => start = Some(x),
                (Some(from), false) => {
                    runs.push((from, x));
                    start = None;
                }
                _ => {}
            }
        }
        match rows.last_mut() {
            Some((of, last)) if *last == runs => of.end = y + 1,
            _ => rows.push((y..y + 1, runs)),
        }
    }
    rows.retain(|(_, runs)| !runs.is_empty());
    rows
}

const PARTS: &str = "<mspace width='30px' height='20px'/>";

#[test]
fn the_bar_of_a_fraction_is_as_long_as_its_box() {
    let bar = |to: u32| vec![(30..40, vec![(1, to)])];
    assert_eq!(green(&format!("<mfrac>{PARTS}{PARTS}</mfrac>")), bar(31));
    let wide = format!("<mfrac style='width: 200px'>{PARTS}{PARTS}</mfrac>");
    assert_eq!(green(&wide), bar(201));
    let none = format!("<mfrac linethickness='0'>{PARTS}{PARTS}</mfrac>");
    assert_eq!(green(&none), []);
}

#[test]
fn a_root_has_a_sign_as_high_as_it_is_and_a_bar_beside_it() {
    let root = green(&format!("<msqrt>{PARTS}</msqrt>"));
    assert!(root.contains(&(10..20, vec![(0, 90)])), "{root:?}");
    assert_eq!(root.last(), Some(&(20..110, vec![(0, 60)])));
}

#[test]
fn an_operator_is_drawn_as_high_as_what_it_is_beside() {
    let fence = |attributes: &str| {
        green(&format!(
            "<mo {attributes}>(</mo><mspace width='10px' height='150px' depth='20px'/>"
        ))
    };
    assert_eq!(fence(""), [(0..240, vec![(0, 50)])]);
    assert_eq!(fence("style='visibility: hidden'"), []);
}
