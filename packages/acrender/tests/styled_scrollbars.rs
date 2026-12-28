//! acrender: the scrollbars that a page styles, as pixels. Chrome 159 draws the same at each point.
#![cfg(feature = "scrollbars")]

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::Scene;
use acdom::{BaseDocument, ScrollBehavior};

const SIZE: (u32, u32) = (300, 200);

const STYLE: &str = "<style>
    body { margin: 0; background: #ffe }
    .s { width: 100px; height: 100px; overflow: auto; background: #eee }
    .s > div { width: 300px; height: 300px }
    .s::-webkit-scrollbar { width: 10px; height: 10px; background: #00c }
    .s::-webkit-scrollbar-track-piece:start { background: #0c0 }
    .s::-webkit-scrollbar-thumb { background: #c00; border-radius: 5px }
    </style>";

fn page(html: &str) -> BaseDocument {
    let config = support::config(SIZE.0, SIZE.1, 1.0, None);
    let mut doc = support::load(&format!("<!doctype html>{STYLE}{html}"), config);
    doc.resolve(0.0);
    doc
}

fn shot(doc: &mut BaseDocument) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, SIZE.0, SIZE.1, 0, 0);
    let shot = raster::rasterize(&scene, SIZE).on_white();
    move |x, y| {
        let at = ((y * shot.width + x) * 4) as usize;
        [shot.rgba[at], shot.rgba[at + 1], shot.rgba[at + 2]]
    }
}

const WHITE: [u8; 3] = [255; 3];
const GREY: [u8; 3] = [238; 3];
const BLUE: [u8; 3] = [0, 0, 204];
const GREEN: [u8; 3] = [0, 204, 0];
const RED: [u8; 3] = [204, 0, 0];

#[test]
fn the_parts_of_a_styled_scrollbar_are_drawn_over_the_edge_of_the_scroller() {
    let mut doc = page("<div class=s id=s><div style='background: #cc0'></div></div>");
    let at = shot(&mut doc);
    // the track is 90 long, the thumb 27
    assert_eq!(
        [at(95, 13), at(95, 60), at(13, 95), at(60, 95)],
        [RED, BLUE, RED, BLUE]
    );
    assert_eq!(at(90, 0), GREEN, "beside the round end of the thumb");
    assert_eq!(at(89, 50), [204, 204, 0], "what is scrolled ends at it");
    assert_eq!(at(95, 95), WHITE, "a corner that nothing styles is white");
    assert_eq!(at(101, 50), [255, 255, 238]);

    // drawn again where the scroller is scrolled to
    let id = support::by_id(&doc, "s");
    doc.scroll_to(id, 0.0, 105.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    let at = shot(&mut doc);
    // the thumb is at 31.5: pieces of the track end in the middle of it
    assert_eq!(
        [at(95, 5), at(95, 45), at(95, 80), at(13, 95)],
        [GREEN, RED, BLUE, RED]
    );
}

#[test]
fn a_corner_a_hidden_part_and_the_edges_of_parts_are_as_styled() {
    let mut doc = page(
        "<style>.s::-webkit-scrollbar-corner { background: #0c0 }
         .s::-webkit-scrollbar-track { border-left: 2px solid #c00; margin-bottom: 20px }
         .s::-webkit-scrollbar-thumb { background: #ffe; border: 3px solid #0cc; opacity: 0.1 }</style>
         <div class=s><div></div></div>",
    );
    let at = shot(&mut doc);
    assert_eq!(at(95, 95), GREEN);
    assert_eq!([at(91, 50), at(95, 50), at(91, 80)], [RED, BLUE, BLUE]);
    assert_eq!(at(95, 10), [255, 255, 238], "opacity is not for them");
    assert_eq!(at(91, 10), [0, 204, 204]);
}

/// The bars of a scroller with round corners are not cut by them, unlike what it scrolls
#[test]
fn round_corners_cut_the_content_and_not_the_scrollbars() {
    let mut doc =
        page("<div class=s style='border-radius: 30px'><div style='background: #cc0'></div></div>");
    let at = shot(&mut doc);
    assert_eq!(at(3, 3), [255, 255, 238]);
    assert_eq!(at(98, 60), BLUE);
    assert_eq!(at(92, 2), RED);
}

/// Those of the page are over all of it, and its canvas is under a transparent one
#[test]
fn the_scrollbars_of_the_page_are_drawn_at_its_edges() {
    let html = "<style>::-webkit-scrollbar { width: 20px } ::-webkit-scrollbar-thumb { background: #c00 }
        body { height: 800px } p { position: fixed; margin: 0; right: 0; top: 0; width: 10px; height: 200px; background: #eee }</style><p></p>";
    let mut doc = page(html);
    let at = shot(&mut doc);
    assert_eq!(
        [at(275, 20), at(285, 20), at(299, 49), at(285, 60)],
        [GREY, RED, RED, [255, 255, 238]]
    );
    let root = doc.root_element().id;
    doc.scroll_to(root, 0.0, 600.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    let at = shot(&mut doc);
    assert_eq!(
        [at(275, 20), at(285, 20), at(285, 160)],
        [GREY, [255, 255, 238], RED]
    );
}

#[test]
fn a_scroller_in_a_moved_box_has_its_scrollbars_with_it() {
    let mut doc = page(
        "<div style='transform: translate(100px, 50px)'><div class=s style='direction: rtl'><div></div></div></div>",
    );
    let at = shot(&mut doc);
    assert_eq!(
        [at(105, 60), at(105, 120), at(115, 60), at(195, 60)],
        [RED, BLUE, GREY, GREY]
    );
}

/// The corner by which a box is resized is over what is in the box, with the lines of Chrome or as the
/// page styles it
#[test]
fn the_corner_of_a_box_that_is_resized() {
    const LINE: [u8; 3] = [0, 82, 82];
    let row = "<div style='position: relative; z-index: 2; background: #0cc'></div>";
    let mut doc = page(&format!(
        "<style>div {{ box-sizing: border-box }} .r {{ width: 60px; height: 50px; overflow: hidden; \
         resize: both; position: absolute; top: 0 }} .r > div {{ height: 100px }}
         .c::-webkit-resizer {{ background: #c00; border: 2px solid #00c }}
         .n::-webkit-resizer {{ display: none }}</style>
         <div class=r>{row}</div><div class='r c' style='left: 70px'>{row}</div>
         <div class='r n' style='left: 140px'>{row}</div>
         <div class='r s' style='left: 210px; overflow: auto'><div style='width: 1px'></div></div>"
    ));
    let at = shot(&mut doc);
    let cyan = [0, 204, 204];
    assert_eq!([at(57, 41), at(51, 47), at(57, 45)], [LINE; 3]);
    assert_eq!([at(57, 42), at(57, 46)], [[153, 234, 234]; 2]);
    assert_eq!([at(58, 40), at(50, 48), at(57, 48)], [cyan; 3]);
    assert_eq!([at(114, 40), at(115, 40), at(120, 42)], [cyan, BLUE, RED]);
    assert_eq!(at(197, 41), cyan);
    // beside a scrollbar that ends at it
    assert_eq!(
        [at(265, 38), at(261, 41), at(267, 41)],
        [BLUE, WHITE, [102; 3]]
    );
}
