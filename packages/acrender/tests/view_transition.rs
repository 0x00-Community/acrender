//! acrender: a view transition begins as the page was and ends as it is, whatever its elements
//! paint with, and goes from one to the other in between.

#[path = "support/raster.rs"]
mod raster;
mod support;

use acdom::maps::HashSet;

use acde_scene::Scene;
use acdom::{BaseDocument, qual_name};
use raster::Picture;
use support::dump::{self, Dumper};

const SIZE: (u32, u32) = (200, 120);

struct Page {
    doc: BaseDocument,
    cache: acrender::PaintCache,
    scale: f64,
}

impl Page {
    fn new(style: &str, body: &str) -> Self {
        Self::at_scale(1.0, style, body)
    }

    fn at_scale(scale: f32, style: &str, body: &str) -> Self {
        let html = format!(
            "<!doctype html><style>html {{ background: white }} body {{ margin: 0 }}
             ::view-transition-group(*), ::view-transition-old(*), ::view-transition-new(*) {{
               animation-duration: 1s; animation-timing-function: linear }}
             #a {{ width: 40px; height: 40px; background: red; view-transition-name: a }}
             .now #a {{ background: blue }} {style}</style>{body}"
        );
        let (width, height) = SIZE;
        let config = support::config(width, height, scale, None);
        let mut doc = support::load(&html, config);
        doc.resolve(0.0);
        Self {
            doc,
            cache: acrender::PaintCache::default(),
            scale: scale.into(),
        }
    }

    /// The cached frame, checked against the page painted whole
    fn picture(&mut self) -> Picture {
        let none = HashSet::default();
        let size = self.size();
        let mut whole = Scene::new();
        acrender::paint_scene_reference(&mut whole, &mut self.doc, size, true, &none);
        let (mut scene, mut pieces) = (Scene::new(), Vec::new());
        let (doc, cache) = (&mut self.doc, &mut self.cache);
        acrender::paint_scene_cached(&mut scene, &mut pieces, doc, size, cache, true, &none);
        for piece in &pieces {
            for command in &piece.commands[piece.range.clone()] {
                let command = acrender::placed(command.clone(), piece.transform);
                scene.commands.push(command);
            }
        }
        let mut dumper = Dumper::default();
        let want = dumper.commands(&whole.commands);
        let got = dumper.commands(&scene.commands);
        assert_eq!(want.len(), got.len(), "commands of the cached frame");
        for (want, got) in want.iter().zip(&got) {
            assert!(dump::same_within(want, got, 1e-6), "{want}\n{got}");
        }
        raster::rasterize(&scene, (size.1, size.2)).on_white()
    }

    /// The scale, and the viewport in device pixels
    fn size(&self) -> (f64, u32, u32) {
        let (width, height) = self.doc.viewport().window_size;
        (self.scale, width, height)
    }

    fn settle(&mut self, now: f64) {
        self.doc.resolve(now);
        while self.doc.follow_transition().unwrap() {
            self.doc.resolve(now);
        }
    }

    /// Captures the page, gives the body the class `now` and shows the transition from its start
    fn change(&mut self) {
        let size = self.size();
        acrender::capture_transition(&mut self.doc, size, true).unwrap();
        self.set_class("now");
        self.doc.resolve(0.0);
        self.doc.show_transition().unwrap();
        self.settle(0.0);
    }

    fn set_class(&mut self, class: &str) {
        let body = self.doc.query_selector("body").unwrap().unwrap();
        let mut mutator = self.doc.mutate();
        mutator.set_attribute(body, qual_name!("class"), class);
    }
}

fn at(picture: &Picture, x: u32, y: u32) -> [u8; 3] {
    let at = ((y * picture.width + x) * 4) as usize;
    [picture.rgba[at], picture.rgba[at + 1], picture.rgba[at + 2]]
}

/// Edges that are not on whole pixels are as rounded as the numbers of a `matrix()` are
fn assert_same(a: &Picture, b: &Picture, what: &str) {
    let width = a.width;
    for (i, (a, b)) in a.rgba.iter().zip(&b.rgba).enumerate() {
        let (x, y) = (i as u32 / 4 % width, i as u32 / 4 / width);
        assert!(a.abs_diff(*b) <= 4, "{what}: {a} and {b} at {x}, {y}");
    }
}

#[test]
fn it_begins_as_the_page_was_and_ends_as_it_is() {
    let one = "<div id=a></div>";
    let nested = "<div id=a><div id=b>text</div></div>after";
    let cases = [
        (one, ".now #a { margin: 30px 0 0 100px; width: 60px }"),
        (
            one,
            "#a { opacity: 0.5 } .now #a { opacity: 1; margin-left: 50px }",
        ),
        (
            one,
            "#a { transform: rotate(30deg) } .now #a { transform: translate(90px, 30px) scale(1.5) }",
        ),
        (
            one,
            "body { background: linear-gradient(lime, yellow) } .now { background: orange }",
        ),
        (
            one,
            "#a { box-shadow: 0 0 0 9px green; margin: 20px } .now #a { box-shadow: none }",
        ),
        (
            one,
            "#a { filter: invert(1) } .now #a { filter: none; clip-path: circle(20px) }",
        ),
        (
            one,
            "#a { position: fixed; right: 0; bottom: 0 } .now #a { right: 50px }",
        ),
        (
            one,
            "body { view-transition-name: b; padding: 9px; background: teal } .now { padding: 30px }",
        ),
        (one, ".now #a { display: none }"),
        (one, "#a { display: none } .now #a { display: block }"),
        (
            one,
            "html { opacity: 0.5; clip-path: inset(10px) } #a { view-transition-name: none }",
        ),
        (
            one,
            "html { margin: 20px; border: 5px solid green } .now #a { height: 70px }",
        ),
        (
            nested,
            "#b { view-transition-name: b; width: 20px; height: 90px; background: green }
             .now #a { margin-left: 60px } .now #b { width: 30px }",
        ),
        (
            one,
            "#a { margin: 15px 0 0 15.4px; width: 40.125px; height: 30.875px }
             .now #a { margin-left: 60.3px; width: 50.6px }",
        ),
        (
            nested,
            "#a { margin: 7.3px 0 0 30.7px; width: 60px } .now #a { width: 30.5px }
             #b { view-transition-name: b; margin: -4.4px; width: 90px; height: 20px; background: lime }",
        ),
        (
            nested,
            "#a { view-transition-group: contain; border: 5px solid green; margin: 9px }
             .now #a { margin-left: 60px; border-width: 9px } .now #b { width: 30px }
             #b { view-transition-name: b; width: 20px; height: 90px; background: lime }",
        ),
    ];
    for (body, style) in cases {
        for scale in [1.0, 2.0] {
            let mut page = Page::at_scale(scale, style, body);
            let before = page.picture();
            page.change();
            assert_same(&page.picture(), &before, &format!("the start of {style}"));
            page.settle(5.0);
            let shown = page.picture();
            page.doc.end_transition();
            page.doc.resolve(5.0);
            assert_same(&shown, &page.picture(), &format!("the end of {style}"));
        }
    }
}

#[test]
fn halfway_an_element_is_halfway_there() {
    let mut page = Page::new(".now #a { margin-left: 100px }", "<div id=a></div>");
    page.change();
    page.settle(0.5);
    let picture = page.picture();
    let [r, g, b] = at(&picture, 70, 20);
    assert!((120..136).contains(&r) && g < 3 && (120..136).contains(&b));
    assert_eq!(at(&picture, 45, 20), [255; 3]);
    assert_eq!(at(&picture, 95, 20), [255; 3]);
}

#[test]
fn a_backdrop_filter_is_the_one_of_the_group_alone() {
    let style = "#a { background: none; backdrop-filter: grayscale(1) } .now #a { backdrop-filter: grayscale(0) }";
    let mut page = Page::new(style, "<div id=a></div>");
    page.change();
    page.settle(0.5);
    page.picture();
    let mut scene = Scene::new();
    let size = page.size();
    acrender::paint_scene_reference(&mut scene, &mut page.doc, size, true, &HashSet::default());
    let filters = scene.commands.iter().filter_map(|command| match command {
        acde_scene::RenderCommand::PushLayer(layer) => layer.backdrop_filter.as_deref(),
        _ => None,
    });
    assert_eq!(filters.count(), 1);
}

#[test]
fn the_picture_of_the_page_has_what_the_host_lays_it_over() {
    let style = "html { background: none } ::view-transition-group(*), ::view-transition-old(*), ::view-transition-new(*) { animation: none; mix-blend-mode: normal } ::view-transition-new(*) { display: none }";
    for (base, want) in [(None, [255; 3]), (Some([0, 0, 200]), [0, 0, 200])] {
        let mut page = Page::new(style, "<div id=a></div>");
        let base = base.map(|[r, g, b]| peniko::Color::from_rgb8(r, g, b));
        page.doc.set_page_base(base);
        page.change();
        assert_eq!(at(&page.picture(), 150, 100), want);
    }
}

#[test]
fn what_is_scrolled_is_captured_where_it_is_seen() {
    let style =
        "body { height: 900px; background: linear-gradient(red, blue) } #a { margin-top: 330px }";
    let mut page = Page::new(style, "<div id=a></div><p>text");
    page.doc
        .set_viewport_scroll(acdom::Point { x: 0.0, y: 300.0 });
    page.settle(0.0);
    let before = page.picture();
    page.change();
    assert_same(&page.picture(), &before, "the start");
}

#[test]
fn the_new_picture_is_live_and_the_rest_of_the_page_waits() {
    let style = "#a { margin-left: 100px } html { view-transition-name: none }
        #c { height: 40px; background: lime } .last #c { background: orange } .last #a { background: aqua }";
    let mut page = Page::new(style, "<div id=a></div><div id=c></div>");
    page.change();
    page.settle(2.0);
    // the page itself is not in the transition: it is where it always is
    assert_eq!(at(&page.picture(), 10, 60), [0, 255, 0]);
    assert_eq!(at(&page.picture(), 120, 20), [0, 0, 255]);
    page.set_class("last");
    page.settle(2.0);
    assert_eq!(at(&page.picture(), 10, 60), [255, 165, 0]);
    assert_eq!(at(&page.picture(), 120, 20), [0, 255, 255]);
}

#[test]
fn a_page_places_the_pictures_as_those_of_images() {
    let style = "::view-transition-group(*), ::view-transition-old(*), ::view-transition-new(*) { animation: none !important }
        ::view-transition-old(a) { display: none }
        ::view-transition-group(a) { width: 100px; height: 60px }
        ::view-transition-new(a) { height: 100%; object-fit: contain; object-position: right }";
    let mut page = Page::new(style, "<div id=a></div>");
    page.change();
    let picture = page.picture();
    assert_eq!(at(&picture, 35, 30), [255; 3]);
    assert_eq!(at(&picture, 45, 5), [0, 0, 255]);
    assert_eq!(at(&picture, 95, 55), [0, 0, 255]);
}

#[test]
fn a_turned_box_in_a_layer_has_the_edges_of_one_that_is_not() {
    let turned = |more: &str| {
        let style = format!("#a {{ margin: 20px; transform: rotate(30deg); {more} }}");
        Page::new(&style, "<div id=a></div>").picture()
    };
    assert_same(&turned("opacity: 0.999"), &turned(""), "opacity");
    assert_same(&turned("mix-blend-mode: darken"), &turned(""), "blending");
}
