//! acrender: boxes in space (see acdom `layout::space`): what is seen of them, in which order, and
//! what is hit; and that a frame of kept fragments is the one painted whole. The places are the
//! ones of Chrome 159

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::collections::HashSet;

use acde_scene::{RenderCommand, Scene};
use acdom::BaseDocument;
use support::dump::{self, Dumper};

const SIZE: (u32, u32) = (400, 300);
const RESET: &str = "<!DOCTYPE html><style>* { margin: 0 } body { height: 300px; position: relative }\
     .b { position: absolute; left: 100px; top: 100px; width: 100px; height: 100px }\
     .r { background: rgb(255, 0, 0) } .g { background: rgb(0, 200, 0) }\
     .u { background: rgb(0, 0, 255) } .deep { transform-style: preserve-3d }</style>";
const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 200, 0];
const BLUE: [u8; 3] = [0, 0, 255];

struct Page {
    doc: BaseDocument,
    cache: acrender::PaintCache,
}

impl Page {
    fn new(html: &str) -> Self {
        let html = format!("{RESET}{html}");
        let mut doc = support::load(&html, support::config(SIZE.0, SIZE.1, 1.0, None));
        doc.resolve(0.0);
        Self {
            doc,
            cache: acrender::PaintCache::default(),
        }
    }

    fn set(&mut self, id: &str, property: &str, value: &str) {
        let node = support::by_id(&self.doc, id);
        self.doc.mutate().set_style_property(node, property, value);
        self.doc.resolve(0.0);
    }

    /// The frame, which is the same painted whole and from the fragments of the one before
    fn frame(&mut self) -> Vec<RenderCommand> {
        let none = HashSet::new();
        let size = (1.0, SIZE.0, SIZE.1);
        let mut whole = Scene::new();
        acrender::paint_scene_reference(&mut whole, &mut self.doc, size, true, &none);
        let (mut scene, mut pieces) = (Scene::new(), Vec::new());
        acrender::paint_scene_cached(
            &mut scene,
            &mut pieces,
            &mut self.doc,
            size,
            &mut self.cache,
            true,
            &none,
        );
        let mut frame = scene.commands;
        for piece in &pieces {
            let commands = piece.commands[piece.range.clone()].iter().cloned();
            frame.extend(commands.map(|command| acrender::placed(command, piece.transform)));
        }
        let mut dumper = Dumper::default();
        let want = dumper.commands(&whole.commands);
        let got = dumper.commands(&frame);
        assert_eq!(want.len(), got.len(), "{want:#?}\n{got:#?}");
        for (want, got) in want.iter().zip(&got) {
            assert!(
                dump::same_within(want, got, 1e-6),
                "painted whole {want}\nfrom fragments {got}"
            );
        }
        frame
    }

    /// What is at each of `points`: its colour, and the element that is hit
    #[track_caller]
    fn shows(&mut self, points: &[(u32, u32, [u8; 3], &str)]) {
        let commands = self.frame();
        let mut scene = Scene::new();
        scene.commands = commands;
        let picture = raster::rasterize(&scene, SIZE).on_white();
        for &(x, y, colour, id) in points {
            let at = ((y * SIZE.0 + x) * 4) as usize;
            assert_eq!(picture.rgba[at..at + 3], colour, "the colour at {x}, {y}");
            let hit = self.doc.hit(x as f32 + 0.5, y as f32 + 0.5);
            let id_of = |node| {
                let element = self.doc.get_node(node)?.element_data()?;
                element.attr(acdom::local_name!("id")).map(str::to_string)
            };
            let hit = hit.and_then(|hit| id_of(hit.node_id));
            assert_eq!(hit.as_deref().unwrap_or(""), id, "the element at {x}, {y}");
        }
    }
}

/// Its near side is higher than its far one
#[test]
fn a_box_is_seen_in_perspective() {
    let mut page = Page::new(
        "<div style='position: absolute; inset: 0; perspective: 200px; perspective-origin: 150px 150px'>\
         <div id=a class='b r' style='transform: rotateY(60deg)'></div></div>",
    );
    // half its width is 50 px: 25 px seen from the front, 43.3 px nearer or further
    let [left, right] = [-1.0, 1.0].map(|side: f64| {
        let w = 1.0 + side * 50.0 * 60f64.to_radians().sin() / 200.0;
        (150.0 + side * 25.0 / w, 50.0 / w)
    });
    let ((x0, high), (x1, low)) = (left, right);
    assert!(high > 60.0 && low < 42.0);
    page.shows(&[
        (x0 as u32 + 2, (150.0 - high) as u32 + 3, RED, "a"),
        (x0 as u32 - 2, 150, WHITE, ""),
        (x1 as u32 - 2, 150, RED, "a"),
        (x1 as u32 - 2, (150.0 - high) as u32 + 3, WHITE, ""),
        (x1 as u32 + 2, 150, WHITE, ""),
    ]);
    page.set("a", "transform", "rotateY(-60deg)");
    page.shows(&[((300.0 - x0) as u32 - 2, (150.0 - high) as u32 + 3, RED, "a")]);
    // from the side there is nothing to see
    page.set("a", "transform", "rotateY(90deg)");
    page.shows(&[(150, 150, WHITE, "")]);
    page.set("a", "transform", "none");
    page.shows(&[(101, 101, RED, "a"), (199, 199, RED, "a")]);
}

#[test]
fn without_perspective_a_turned_box_is_a_narrow_one() {
    let mut page = Page::new("<div id=a class='b r' style='transform: rotateY(60deg)'></div>");
    let points = [
        (127, 101, RED, "a"),
        (122, 150, WHITE, ""),
        (172, 198, RED, "a"),
        (177, 150, WHITE, ""),
    ];
    page.shows(&points);
}

/// The faces of a card, one the back of the other
#[test]
fn a_card_shows_the_side_that_is_turned_to_the_viewer() {
    let mut page = Page::new(
        "<div id=card class='b deep'>\
         <div id=front class=r style='position: absolute; inset: 0; backface-visibility: hidden'></div>\
         <div id=back class=u style='position: absolute; inset: 0; backface-visibility: hidden; \
         transform: rotateY(180deg)'></div></div>",
    );
    page.shows(&[(150, 150, RED, "front")]);
    for (angle, colour, id) in [
        (30, RED, "front"),
        (80, RED, "front"),
        (100, BLUE, "back"),
        (180, BLUE, "back"),
        (280, RED, "front"),
        (360, RED, "front"),
    ] {
        page.set("card", "transform", &format!("rotateY({angle}deg)"));
        page.shows(&[(150, 150, colour, id), (99, 150, WHITE, "")]);
    }
}

#[test]
fn what_is_nearer_is_in_front() {
    let html = |deep: &str| {
        format!(
            "<div id=box class='b {deep}'>\
             <div id=a class='b r' style='left: 0; top: 0; transform: translateZ(20px)'></div>\
             <div id=b class='b g' style='left: 0; top: 0; transform: translateZ(10px)'></div></div>"
        )
    };
    Page::new(&html("")).shows(&[(150, 150, GREEN, "b")]);
    let mut page = Page::new(&html("deep"));
    page.shows(&[(150, 150, RED, "a")]);
    page.set("b", "transform", "translateZ(30px)");
    page.shows(&[(150, 150, GREEN, "b")]);
    // seen from behind it is the other way round
    page.set("box", "transform", "rotateY(180deg)");
    page.shows(&[(150, 150, RED, "a")]);
    // what makes one picture of the box makes it flat
    page.set("box", "opacity", "0.999");
    page.set("box", "transform", "none");
    page.set("b", "transform", "translateZ(-30px)");
    page.set("a", "background", "rgb(0, 200, 0)");
    page.set("b", "background", "rgb(0, 200, 0)");
    page.set("box", "opacity", "1");
    page.set("box", "overflow", "hidden");
    page.shows(&[(150, 150, GREEN, "b")]);
    page.set("box", "overflow", "visible");
    page.shows(&[(150, 150, GREEN, "a")]);
}

#[test]
fn boxes_go_through_each_other() {
    let mut page = Page::new(
        "<div class='b deep'>\
         <div id=a class='b r' style='left: 0; top: 0; transform: rotateY(45deg)'></div>\
         <div id=b class='b u' style='left: 0; top: 0; transform: rotateY(-45deg)'></div></div>",
    );
    page.shows(&[
        (130, 150, RED, "a"),
        (148, 101, RED, "a"),
        (152, 101, BLUE, "b"),
        (170, 150, BLUE, "b"),
    ]);
}

/// A box seen in the perspective of a scroller is not scrolled as fast when it is far
#[test]
fn what_is_far_scrolls_slowly() {
    let mut page = Page::new(
        "<div id=s style='position: absolute; inset: 0; overflow: auto; perspective: 1px; \
         perspective-origin: 0 0'><div style='height: 2000px'></div>\
         <div id=far class='b r' style='transform-origin: 0 0; \
         transform: translate(100px, 100px) translateZ(-1px) scale(2)'></div>\
         <div id=near class='b g' style='left: 250px'></div></div>",
    );
    page.shows(&[
        (101, 101, RED, "far"),
        (101, 98, WHITE, ""),
        (260, 101, GREEN, "near"),
    ]);
    let scroller = support::by_id(&page.doc, "s");
    (page.doc).scroll_to(scroller, 0.0, 60.0, acdom::ScrollBehavior::Instant);
    page.doc.resolve(0.0);
    page.shows(&[
        (101, 71, RED, "far"),
        (101, 68, WHITE, ""),
        (260, 41, GREEN, "near"),
        (260, 38, WHITE, ""),
    ]);
}

/// What is behind the eye is not seen, and what is close to it goes on out of the window
#[test]
fn a_floor_ends_at_the_eye() {
    let mut page = Page::new(
        "<div style='position: absolute; inset: 0; perspective: 100px; perspective-origin: 150px 100px'>\
         <div id=floor class='b r' style='transform-origin: 50% 0; \
         transform: translateY(20px) rotateX(90deg) scaleY(-10)'></div></div>",
    );
    // as if from 20 px above: its far edge is 1000 px away, and it is 100 px wide
    page.shows(&[(150, 100, WHITE, "")]);
    page.set(
        "floor",
        "transform",
        "translateY(20px) rotateX(80deg) scaleY(10)",
    );
    page.shows(&[
        (150, 110, WHITE, ""),
        (150, 200, RED, "floor"),
        (2, 185, WHITE, ""),
    ]);
}

#[test]
fn boxes_cut_in_boxes_that_are_cut_do_not_multiply() {
    let frame = |levels: usize| {
        let mut html = "<div class='b r' style='inset: 0'></div>".to_owned();
        for _ in 0..levels {
            html = format!(
                "<div class='b deep' style='left: 0; top: 0'><div class='b g' style='transform: rotateY(40deg)'></div>\
                 <div class='b' style='transform: rotateY(-40deg)'>{html}</div></div>"
            );
        }
        Page::new(&html).frame().len()
    };
    let (one, two, twenty) = (frame(1), frame(2), frame(20));
    assert!(
        two > one + 6,
        "{one} {two}: what is cut is painted once a part"
    );
    assert!(twenty < 4000, "{twenty}");
}

#[test]
fn what_is_out_of_sight_in_a_plane_is_painted_once_it_comes_into_view() {
    let mut page = Page::new(
        "<div style='position: absolute; inset: 0; perspective: 400px'><div id=belt style='position: absolute; \
         top: 100px; left: 0; width: 60000px; height: 100px; transform: translateX(0) rotateX(30deg)'>\
         <div class=r style='position: absolute; left: 100px; width: 100px; height: 100px'></div>\
         <div class=g style='position: absolute; left: 50100px; width: 100px; height: 100px'></div></div></div>",
    );
    page.shows(&[(150, 150, RED, "")]);
    let near = page.frame().len();
    page.set("belt", "transform", "translateX(-50000px) rotateX(30deg)");
    page.shows(&[(150, 150, GREEN, "")]);
    assert_eq!(page.frame().len(), near, "only what is near is drawn");
}

#[test]
fn a_gradient_has_no_seams() {
    let mut page = Page::new(
        "<div style='position: absolute; inset: 0; perspective: 120px'>\
         <div id=a class=b style='background: linear-gradient(red, red); \
         transform: rotateY(50deg) rotateX(20deg)'></div></div>",
    );
    let commands = page.frame();
    assert!(commands.len() > 8, "in pieces: {}", commands.len());
    let mut scene = Scene::new();
    scene.commands = commands;
    let picture = raster::rasterize(&scene, SIZE).on_white();
    let (pixels, _) = picture.rgba.as_chunks::<4>();
    for (y, row) in pixels.chunks(SIZE.0 as usize).enumerate() {
        let red = |px: &[u8; 4]| px[1] == 0;
        // from the first to the last that is all red there is none that is not
        let (first, last) = (row.iter().position(red), row.iter().rposition(red));
        let (Some(first), Some(last)) = (first, last) else {
            continue;
        };
        assert!(row[first..=last].iter().all(red), "a seam in row {y}");
    }
}

#[test]
fn a_layer_that_is_not_turned_is_in_the_plane_of_its_parent() {
    let mut page = Page::new(
        "<div class='b deep'>\
         <div id=moved class='b g' style='left: 0; top: 0; transform: translateZ(1px)'></div>\
         <div id=flat class='b r' style='left: 20px; top: 0'></div></div>\
         <div class=deep style='display: flex'>\
         <div id=item class=u style='width: 50px; height: 50px; z-index: -1; transform: translateX(1px)'></div>\
         <div id=under class=r style='width: 50px; height: 50px; margin-left: -50px; z-index: -2'></div></div>",
    );
    // the one before it in the page is nearer
    page.shows(&[(150, 150, GREEN, "moved"), (210, 150, RED, "flat")]);
    // the flex items are stacked by their `z-index`
    page.shows(&[(25, 25, BLUE, "item")]);
    // in the same place they paint as in the page
    page.set("moved", "transform", "translateX(1px)");
    page.shows(&[(110, 150, GREEN, "moved"), (150, 150, RED, "flat")]);
}

#[test]
fn a_transform_is_about_the_box_that_transform_box_names() {
    let mut page = Page::new(
        "<div id=box class='b r' style='border-left: 40px solid rgb(0, 0, 255); transform: rotate(180deg)'></div>",
    );
    page.shows(&[(110, 150, RED, "box"), (230, 150, BLUE, "box")]);
    page.set("box", "transform-box", "content-box");
    page.shows(&[(150, 150, RED, "box"), (270, 150, BLUE, "box")]);
}
