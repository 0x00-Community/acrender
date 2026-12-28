//! acrender: the buttons beside the text of number and search fields, as pixels. Chrome 159 draws the
//! same at each point.

#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::Scene;
use acdom::{BaseDocument, ElementState, FieldButton};

const SIZE: (u32, u32) = (120, 60);

const STYLE: &str = "<style>
    body { margin: 0 }
    input { margin: 0; border: 0; padding: 0; width: 100px; height: 40px; font: 13px sans-serif }
    input::-webkit-inner-spin-button { height: 20px }
    </style>";

fn page(html: &str) -> BaseDocument {
    let config = support::config(SIZE.0, SIZE.1, 1.0, None);
    let mut doc = support::load(&format!("<!doctype html>{STYLE}{html}"), config);
    let field = support::by_id(&doc, "f");
    doc.change_state(field, |node| {
        let element = node.element_data_mut().unwrap();
        (element.element_state).insert(ElementState::ENABLED | ElementState::READWRITE);
    });
    doc.resolve(0.0);
    doc
}

fn shot(doc: &mut BaseDocument) -> impl Fn(u32, u32) -> [u8; 3] + use<> {
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, SIZE.0, SIZE.1, 0, 0);
    let shot = raster::rasterize(&scene, SIZE).on_white();
    move |x, y| {
        let at = ((y * shot.width + x) * 4) as usize;
        [shot.rgba[at], shot.rgba[at + 1], shot.rgba[at + 2]]
    }
}

const WHITE: [u8; 3] = [255; 3];
const FACE: [u8; 3] = [0xf1; 3];
const INK: [u8; 3] = [0x50; 3];

#[test]
fn a_spin_button_is_seen_under_the_pointer_and_shows_what_it_does() {
    let mut doc = page("<input id=f type=number value=1>");
    let at = shot(&mut doc);
    assert_eq!(
        [at(90, 12), at(94, 16)],
        [WHITE; 2],
        "not without the pointer"
    );

    doc.set_hover_to(5.0, 5.0);
    let at = shot(&mut doc);
    assert_eq!(at(88, 20), WHITE);
    assert_eq!([at(89, 10), at(99, 29)], [FACE; 2]);
    assert_eq!([at(94, 15), at(92, 17), at(92, 23), at(94, 25)], [INK; 4]);
    assert_eq!([at(93, 15), at(94, 18), at(94, 22)], [FACE; 3]);

    doc.set_hover_to(95.0, 14.0);
    let at = shot(&mut doc);
    assert_eq!([at(89, 10), at(94, 15)], [[0xd2; 3], [0; 3]]);
    assert_eq!([at(89, 21), at(94, 25)], [FACE, INK]);

    let field = support::by_id(&doc, "f");
    doc.hold_field_button(Some((field, FieldButton::Up)));
    let at = shot(&mut doc);
    assert_eq!([at(89, 10), at(94, 15)], [[0x78; 3], WHITE]);
    assert_eq!([at(89, 21), at(94, 25)], [FACE, INK]);

    doc.hold_field_button(None);
    doc.clear_hover();
    let at = shot(&mut doc);
    assert_eq!([at(90, 12), at(94, 16)], [WHITE; 2]);
}

#[test]
fn a_search_field_with_text_has_a_cross() {
    let is_blue = |[r, _, b]: [u8; 3]| b > r.saturating_add(40);
    let mut doc = page("<input id=f type=search value=a>");
    doc.set_hover_to(5.0, 5.0);
    let at = shot(&mut doc);
    // 9px square, 3px from the end
    assert!(is_blue(at(92, 20)), "{:?}", at(92, 20));
    assert_eq!([at(88, 20), at(96, 20), at(92, 16)], [WHITE; 3]);

    let mut doc = page("<input id=f type=search value=''>");
    doc.set_hover_to(5.0, 5.0);
    assert_eq!(shot(&mut doc)(92, 20), WHITE);
}

#[test]
fn text_ends_at_the_button() {
    let style = "input::-webkit-search-cancel-button { appearance: none; width: 30px; margin: 0 }";
    let text = "a".repeat(40);
    let mut doc = page(&format!(
        "<style>{style}</style><input id=f type=search value={text}>"
    ));
    let at = shot(&mut doc);
    let inked = |x: u32| (0..40).any(|y| at(x, y) != WHITE);
    assert!((0..69).any(|x| inked(x) && x > 60));
    assert!(!(70..100).any(inked));
}
