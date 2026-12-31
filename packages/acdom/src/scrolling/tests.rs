use super::{ScrollBehavior, ScrollContainer, ScrollLogicalPosition as Position, ScrollStep};
use crate::traits::node_id::NodeId;
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, Point, QualName};

/// A page of 400 x 300 px that is laid out, at 10 s
struct Page {
    doc: BaseDocument,
    now: f64,
}

impl Page {
    fn new(html: &str) -> Self {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<!doctype html><style>* {{ margin: 0; scrollbar-width: none }} \
             .s {{ width: 100px; height: 100px; overflow: auto }}</style>{html}"
        );
        let mut page = Self {
            doc: crate::test_html::load(&html, config),
            now: 10.0,
        };
        page.settle();
        page
    }

    fn id(&self, id: &str) -> NodeId {
        self.doc.get_element_by_id(id).expect("no such element")
    }

    fn after(&mut self, seconds: f64) {
        self.now += seconds;
        self.doc.resolve(self.now);
    }

    /// Until nothing moves
    fn settle(&mut self) {
        for _ in 0..40 {
            self.after(0.1);
        }
    }

    fn at(&self, id: &str) -> (f64, f64) {
        let at = self.doc.nodes[self.id(id)].scroll_offset();
        (at.x, at.y)
    }

    fn page_at(&self) -> f64 {
        self.doc.viewport_scroll().y
    }

    fn scroll(&mut self, id: &str, y: f64) {
        let id = self.id(id);
        self.doc.scroll_to(id, 0.0, y, ScrollBehavior::Instant);
        self.after(0.1);
    }

    fn style(&mut self, id: &str, style: &str) {
        let id = self.id(id);
        let name = QualName::new(None, markup5ever::ns!(), markup5ever::local_name!("style"));
        self.doc.mutate().set_attribute(id, name, style);
        self.after(0.1);
    }

    fn remove(&mut self, id: &str) {
        let id = self.id(id);
        self.doc.mutate().remove_and_drop_node(id);
        self.after(0.1);
    }

    fn reveal(&mut self, id: &str, block: Position, behavior: ScrollBehavior) -> Vec<u32> {
        let id = self.id(id);
        let all = ScrollContainer::All;
        self.doc
            .scroll_into_view(id, behavior, block, Position::Nearest, all)
    }

    fn key(&mut self, id: &str, vertical: bool, forward: bool, step: ScrollStep) -> bool {
        let id = self.id(id);
        let scrolls = self.doc.scroll_by_step(id, vertical, forward, step);
        self.settle();
        scrolls
    }

    /// The ids of the elements at a point, from the top
    fn hits(&self, x: f32, y: f32) -> Vec<String> {
        let name = |id: &NodeId| {
            let element = self.doc.nodes[*id].element_data().expect("an element");
            let id = element.attr(markup5ever::local_name!("id"));
            id.map_or_else(|| element.name.local.to_string(), str::to_owned)
        };
        let hits = self.doc.elements_from_point(x, y);
        hits.iter().map(name).collect()
    }
}

const TALL: &str = "<div id=s class=s><div style='height: 500px'></div></div>";

#[test]
fn a_smooth_scroll_runs_on_the_animation_clock() {
    let mut page = Page::new(TALL);
    let s = page.id("s");
    let scroll = page.doc.scroll_to(s, 0.0, 200.0, ScrollBehavior::Smooth);
    page.after(1.0);
    assert_eq!(page.at("s").1, 0.0, "it starts at the next frame");
    let whole = 200f64.sqrt() / 48.0;
    page.after(whole / 2.0);
    assert!((page.at("s").1 - 100.0).abs() < 1e-6, "half way");
    assert!(!page.doc.has_finished_scrolls());
    page.after(whole);
    assert_eq!(page.at("s").1, 200.0);
    assert_eq!(page.doc.scroll_animations, []);
    assert_eq!(
        page.doc.take_finished_scrolls(),
        [(scroll.unwrap(), false)],
        "it was not cut short"
    );
}

#[test]
fn another_scroll_cuts_a_smooth_one_short() {
    let mut page = Page::new(TALL);
    let s = page.id("s");
    let first = page.doc.scroll_to(s, 0.0, 200.0, ScrollBehavior::Smooth);
    page.after(0.0);
    page.after(0.1);
    let same = page.doc.scroll_to(s, 0.0, 200.0, ScrollBehavior::Smooth);
    assert_eq!(first, same, "one that goes there already goes on");
    let at_once = page.doc.scroll_to(s, 0.0, 50.0, ScrollBehavior::Instant);
    assert_eq!(at_once, None);
    assert_eq!(page.doc.take_finished_scrolls(), [(first.unwrap(), true)]);
    page.settle();
    assert_eq!(page.at("s").1, 50.0);
}

#[test]
fn a_scroller_comes_to_rest_once() {
    let mut page = Page::new(TALL);
    let s = page.id("s");
    page.doc.take_ended_scrolls();
    page.doc.scroll_to(s, 0.0, 200.0, ScrollBehavior::Smooth);
    page.after(0.0);
    page.after(0.1);
    assert!(page.doc.take_ended_scrolls().is_empty(), "on the way");
    page.settle();
    assert_eq!(page.doc.take_ended_scrolls(), [s]);
    assert!(page.doc.take_ended_scrolls().is_empty());
}

#[cfg(feature = "scrollbars")]
#[test]
fn scrollbars_fade_on_the_animation_clock() {
    let mut page = Page::new(&format!(
        "<style>* {{ scrollbar-width: auto }}</style>{TALL}"
    ));
    let s = page.id("s");
    assert!(page.doc.scroll_node_by_has_changed(s, 0.0, -20.0, |_| {}));
    let start = page.now + 10.0;
    let mut opacity = |time: f64| {
        page.doc.resolve(start + time);
        page.doc.scrollbar_opacity(s)
    };
    assert_eq!(opacity(0.0), 1.0, "shown at the next frame");
    assert_eq!(opacity(0.4), 1.0, "held for 500 ms");
    assert!((opacity(0.6) - 0.5).abs() < 1e-3, "half faded at 600 ms");
    assert_eq!(opacity(0.71), 0.0, "gone after 700 ms");
}

#[test]
fn what_starts_at_the_right_scrolls_to_the_left() {
    let mut page = Page::new(
        "<div id=s class=s dir=rtl style='direction: rtl'><div style='width: 300px; height: 9px'></div></div>",
    );
    let s = page.id("s");
    page.doc.scroll_to(s, 50.0, 0.0, ScrollBehavior::Instant);
    assert_eq!(page.at("s").0, 0.0);
    page.doc.scroll_to(s, -900.0, 0.0, ScrollBehavior::Instant);
    assert_eq!(page.at("s").0, -200.0);
}

#[test]
fn a_scroll_ends_on_a_whole_pixel_and_small_ones_add_up() {
    let mut page = Page::new(TALL);
    for (to, at) in [(10.2, 10.0), (10.5, 11.0), (11.5, 12.0)] {
        page.scroll("s", to);
        assert_eq!(page.at("s").1, at);
    }
    let s = page.id("s");
    page.doc.scroll_by(s, 0.0, 0.3, ScrollBehavior::Instant);
    page.doc.scroll_by(s, 0.0, 0.3, ScrollBehavior::Instant);
    assert_eq!(page.at("s").1, 12.0);
    let wheel = |page: &mut Page| page.doc.scroll_node_by_has_changed(s, 0.0, -0.3, |_| {});
    assert_eq!(
        std::array::from_fn(|_| wheel(&mut page)),
        [false, true, false]
    );
    assert_eq!(page.at("s").1, 13.0);
    page.doc
        .set_viewport(Viewport::new(800, 600, 2.0, ColorScheme::Light));
    page.settle();
    page.scroll("s", 20.3);
    assert_eq!(page.at("s").1, 20.5);
}

#[test]
fn keys_scroll_by_a_line_a_page_and_to_an_end() {
    let mut page = Page::new(TALL);
    assert!(page.key("s", true, true, ScrollStep::Line));
    assert_eq!(page.at("s").1, 40.0);
    assert!(page.key("s", true, true, ScrollStep::Page));
    assert_eq!(page.at("s").1, 127.0);
    assert!(page.key("s", true, false, ScrollStep::Page));
    assert_eq!(page.at("s").1, 40.0);
    assert!(page.key("s", true, true, ScrollStep::End));
    assert_eq!(page.at("s").1, 400.0);
    assert!(
        !page.key("s", false, true, ScrollStep::Line),
        "no way there"
    );
}

#[test]
fn a_key_scrolls_what_is_around_a_scroller_at_its_end() {
    let html =
        |style| format!("<div id=o class=s style='height: 50px'><div {style}>{TALL}</div></div>");
    let mut page = Page::new(&html(""));
    page.scroll("s", 400.0);
    assert!(page.key("s", true, true, ScrollStep::Line));
    assert_eq!(page.at("o").1, 40.0);

    let mut page = Page::new(&html(""));
    page.style("s", "overscroll-behavior: contain");
    page.scroll("s", 400.0);
    assert!(!page.key("s", true, true, ScrollStep::Line));
    assert_eq!(page.at("o").1, 0.0);
}

const NESTED: &str = "<div id=o class=s style='height: 200px'><div style='height: 600px'></div>\
    <div id=s class=s><div style='height: 300px'></div><div id=t style='height: 20px'></div>\
    <div style='height: 300px'></div></div><div style='height: 600px'></div></div>";

#[test]
fn revealing_scrolls_everything_around() {
    for behavior in [ScrollBehavior::Instant, ScrollBehavior::Smooth] {
        let mut page = Page::new(NESTED);
        let started = page.reveal("t", Position::Start, behavior);
        page.settle();
        assert_eq!(
            (page.at("s").1, page.at("o").1),
            (300.0, 600.0),
            "{behavior:?}"
        );
        assert_eq!(page.doc.take_finished_scrolls().len(), started.len());
        assert_eq!(
            started.len(),
            usize::from(behavior == ScrollBehavior::Smooth) * 2
        );
    }
}

#[test]
fn revealing_can_stop_at_the_nearest_scroller() {
    let mut page = Page::new(NESTED);
    let t = page.id("t");
    page.doc.scroll_into_view(
        t,
        ScrollBehavior::Instant,
        Position::Center,
        Position::Nearest,
        ScrollContainer::Nearest,
    );
    assert_eq!((page.at("s").1, page.at("o").1), (260.0, 0.0));
}

#[test]
fn revealing_heeds_margins_and_paddings() {
    let mut page = Page::new(NESTED);
    page.style("t", "height: 20px; scroll-margin: 7px");
    page.style("s", "scroll-padding: 5px");
    page.reveal("t", Position::Start, ScrollBehavior::Instant);
    assert_eq!(page.at("s").1, 288.0);
    page.reveal("t", Position::End, ScrollBehavior::Instant);
    assert_eq!(page.at("s").1, 232.0);
}

#[cfg(feature = "svg")]
#[test]
fn a_shape_is_revealed() {
    let mut page = Page::new(
        "<div id=s class=s><svg width=1000 height=1000 viewBox='0 0 500 500' style='display: block; padding: 10px'>\
         <g transform='translate(0 100)'><rect id=t y=50 width=10 height=10 /></g></svg></div>",
    );
    page.reveal("t", Position::Start, ScrollBehavior::Instant);
    assert_eq!(page.at("s").1, 310.0);
}

/// Areas of 80 px in a snap container of 100
const SNAP: &str = "<style>#s { scroll-snap-type: y mandatory } #s > div { height: 80px; scroll-snap-align: start }</style>\
    <div id=s class=s><div id=a></div><div id=b></div><div id=c></div><div id=d></div><div id=e></div></div>";

#[test]
fn a_scroll_ends_at_a_snap_area() {
    let mut page = Page::new(SNAP);
    page.scroll("s", 130.0);
    assert_eq!(page.at("s").1, 160.0);
    page.scroll("s", 110.0);
    assert_eq!(page.at("s").1, 80.0);
    assert!(page.key("s", true, true, ScrollStep::Line));
    assert_eq!(page.at("s").1, 160.0, "a line goes to the next one");
}

#[test]
fn a_user_scroll_snaps_when_it_rests() {
    let mut page = Page::new(SNAP);
    let s = page.id("s");
    page.doc.take_ended_scrolls();
    page.doc.scroll_node_by(s, 0.0, -70.0, |_| {});
    page.after(0.01);
    assert_eq!(page.at("s").1, 70.0, "where it was moved to");
    assert!(page.doc.take_ended_scrolls().is_empty());
    page.settle();
    assert_eq!(page.at("s").1, 80.0);
    assert_eq!(page.doc.take_ended_scrolls(), [s]);
}

#[test]
fn a_container_stays_with_its_snap_area() {
    let mut page = Page::new(SNAP);
    page.scroll("s", 160.0);
    page.style("a", "height: 30px");
    assert_eq!(page.at("s").1, 110.0);
    page.remove("c");
    assert_eq!(page.at("s").1, 30.0, "what is left stays where it was");
    page.remove("s");
    page.settle();
}

/// WPT's css-scroll-snap/overscroll-snap
#[test]
fn a_container_stays_at_the_end_of_an_area_larger_than_it() {
    let mut page = Page::new(
        "<style>#s { scroll-snap-type: y mandatory } #a { height: 340.5px; scroll-snap-align: start }</style>\
         <div id=s class=s><div id=a></div></div>",
    );
    let s = page.id("s");
    page.doc.scroll_node_by(s, 0.0, -400.0, |_| {});
    page.settle();
    assert_eq!(page.at("s").1, 241.0);
    page.style("a", "color: red; width: 90px");
    page.settle();
    assert_eq!(page.at("s").1, 241.0);
}

#[test]
fn a_smooth_scroll_never_goes_back() {
    let mut page = Page::new(LINES);
    let s = page.id("s");
    for (from, to) in [(200.0, 100.0), (0.0, 150.0)] {
        page.scroll("s", from);
        page.doc.scroll_to(s, 0.0, to, ScrollBehavior::Smooth);
        let mut last = from;
        for _ in 0..4000 {
            page.after(0.0005);
            let at = page.at("s").1;
            assert!((at - last) * (to - from) >= 0.0, "{last} -> {at}");
            last = at;
        }
        assert_eq!(last, to);
    }
}

#[test]
fn snap_changes_are_told() {
    let mut page = Page::new(SNAP);
    let [s, a, c] = ["s", "a", "c"].map(|id| page.id(id));
    let first = page.doc.take_snap_changes();
    assert!(first.iter().any(|of| of.settled && of.block == Some(a)));
    page.doc.scroll_to(s, 0.0, 160.0, ScrollBehavior::Smooth);
    page.after(0.0);
    let ahead = page.doc.take_snap_changes();
    assert!(ahead.iter().all(|of| !of.settled && of.block == Some(c)));
    assert_eq!(ahead.len(), 1);
    page.settle();
    let settled = page.doc.take_snap_changes();
    assert!(
        settled
            .iter()
            .all(|of| of.settled && of.scroller == s && of.block == Some(c))
    );
    assert_eq!(settled.len(), 1);
}

/// 20 lines of 20 px under a box that can grow
const LINES: &str = "<style>#s > p { height: 20px }</style><div id=s class=s><div id=top style='height: 20px'></div>\
    <p><p><p><p><p id=t><p><p><p><p><p><p><p><p><p><p></div>";

#[test]
fn what_is_seen_stays_when_something_above_grows() {
    let mut page = Page::new(LINES);
    page.scroll("s", 100.0);
    page.doc.take_scrolled();
    page.style("top", "height: 70px");
    assert_eq!(page.at("s").1, 150.0);
    assert_eq!(page.doc.take_scrolled(), [page.id("s")]);
}

#[test]
fn parts_of_a_pixel_above_what_is_seen_add_up() {
    let mut page = Page::new(LINES);
    page.scroll("s", 100.0);
    let at: Vec<f64> = (1..=8)
        .map(|n| {
            page.style("top", &format!("height: {}px", 20.0 + 0.25 * f64::from(n)));
            page.at("s").1
        })
        .collect();
    assert_eq!(at, [100.0, 101.0, 101.0, 101.0, 101.0, 102.0, 102.0, 102.0]);
}

#[test]
fn anchoring_can_be_off() {
    for (id, style) in [("s", "overflow-anchor: none"), ("s", "padding-top: 1px")] {
        let mut page = Page::new(LINES);
        page.scroll("s", 100.0);
        page.style(id, style);
        page.style("top", "height: 70px");
        let kept = style.starts_with("padding");
        assert_eq!(page.at("s").1 > 140.0, kept, "{style}");
    }
    let mut page = Page::new(LINES);
    page.style("top", "height: 70px");
    assert_eq!(page.at("s").1, 0.0, "at its start");
}

#[test]
fn an_anchor_can_go_away() {
    for hide in [false, true] {
        let mut page = Page::new(
            "<style>#s span { display: inline-block; width: 9px; height: 40px }</style><div id=s class=s>\
             <div id=top style='height: 60px'></div><div id=b><span></span><div style='height: 80px'></div><span></span></div>\
             <div id=t style='height: 400px'></div></div>",
        );
        page.scroll("s", 70.0);
        match hide {
            true => page.style("b", "display: none"),
            false => page.remove("b"),
        }
        page.style("top", "height: 90px");
        assert!(page.at("s").1.is_finite());
        page.settle();
    }
}

#[test]
fn a_scroller_starts_at_its_initial_target() {
    let html = "<div id=s class=s><div style='height: 300px'></div>\
         <div id=t style='height: 20px; scroll-initial-target: nearest'></div><div style='height: 300px'></div></div>";
    let mut page = Page::new(html);
    assert_eq!(page.at("s").1, 300.0);
    page.scroll("s", 10.0);
    page.style("s", "width: 90px");
    assert_eq!(page.at("s").1, 10.0, "only until it is scrolled");

    let mut page = Page::new(&html.replace("scroll-initial-target: nearest", ""));
    page.style("t", "scroll-initial-target: nearest; height: 20px");
    page.remove("t");
    page.settle();
}

#[test]
fn a_box_can_be_transformed_to_nowhere() {
    let mut page = Page::new(NESTED);
    page.style(
        "t",
        "height: 20px; transform: scale(1e38) translateY(1e38px)",
    );
    page.reveal("t", Position::Start, ScrollBehavior::Instant);
    page.settle();
    assert!(page.at("s").1.is_finite() && page.page_at().is_finite());
}

/// Chrome 159, and WPT's video-controls-stacking-hit-test
#[test]
fn the_controls_of_a_video_are_not_over_what_is_over_it() {
    for display in ["inline", "block"] {
        let mut page = Page::new(&format!(
            "<style>#a {{ position: absolute; width: 60px; height: 60px }} \
             video {{ width: 100px; height: 100px; display: {display} }}</style>\
             <div id=a></div><video id=v></video>",
        ));
        let video = page.id("v");
        let mut mutate = page.doc.mutate();
        let root = mutate.attach_shadow(video, false);
        let bar = mutate.create_element(crate::qual_name!("div", html), vec![]);
        let style = "position: relative; width: 100px; height: 100px";
        mutate.set_attribute(bar, crate::qual_name!("style"), style);
        mutate.append_children(root, &[bar]);
        drop(mutate);
        page.settle();
        assert_eq!(page.hits(10.0, 10.0)[..3], ["a", "div", "v"]);
        let inner = page.doc.hit(80.0, 10.0).unwrap().node_id;
        assert_eq!(inner, bar, "{display}: its control");
    }
}

#[test]
fn all_elements_at_a_point_are_found_from_the_top() {
    let mut page = Page::new(
        "<style>div { position: absolute; width: 50px; height: 50px }</style><body id=body>\
         <div id=a style='z-index: 1'></div><div id=b><div id=c></div></div><div id=d style='z-index: -1'></div>\
         <div id=e style='pointer-events: none'></div><div id=f style='visibility: hidden'></div>",
    );
    assert_eq!(page.hits(10.0, 10.0), ["a", "c", "b", "d", "html"]);
    assert_eq!(page.hits(200.0, 200.0), ["html"]);
    assert!(page.hits(500.0, 10.0).is_empty(), "outside the page");
    page.style("b", "overflow: hidden; width: 5px");
    assert_eq!(page.hits(10.0, 10.0), ["a", "d", "html"], "clipped");
}

#[test]
fn a_generated_box_is_hit_for_its_element_where_it_is_in_the_order() {
    let mut page = Page::new(
        "<style>div { position: absolute; width: 50px; height: 50px } #a::before { content: 'x'; position: absolute; inset: 0; z-index: 1 }</style>
         <div id=a></div><div id=b></div>",
    );
    page.after(0.0);
    assert_eq!(page.hits(10.0, 40.0), ["a", "b", "a", "html"]);
}

#[test]
fn an_inline_box_is_hit_on_its_padding() {
    let page = Page::new(
        "<body id=body><div id=s style='height: 40px; padding-top: 40px; font-size: 20px'>\
         <span id=a style='padding: 15px'><i id=i style='display: inline-block; width: 30px; height: 10px; vertical-align: top'></i></span></div>",
    );
    assert_eq!(page.hits(20.0, 45.0)[..2], ["i", "a"]);
    assert_eq!(page.hits(5.0, 45.0)[..2], ["a", "s"]);
    assert_eq!(page.hits(80.0, 45.0)[0], "s");
}

#[test]
fn what_is_cut_off_a_box_is_not_hit() {
    let page = Page::new(
        "<style>div { position: absolute; width: 100px; height: 100px }</style><body id=body>\
         <div id=under></div><div id=round style='border-radius: 50%'></div>\
         <div id=square style='left: 100px; border-radius: 50% / 0'></div>\
         <div id=bevel style='left: 200px; border-radius: 40px; corner-shape: bevel'></div>\
         <div id=clip style='top: 100px; clip-path: inset(0 50px 0 0)'><div id=in style='left: 40px'></div></div>\
         <div id=rect style='left: 200px; top: 100px; clip: rect(0, 100px, 30px, 0)'></div>\
         <div id=big style='top: 200px; border: 10px solid; border-radius: 60px; overflow: hidden'><div id=all></div></div>",
    );
    let top = |x, y| page.hits(x, y)[0].clone();
    assert_eq!(top(10.0, 10.0), "under");
    assert_eq!(top(16.0, 16.0), "round");
    assert_eq!(top(101.0, 1.0), "square");
    assert_eq!(top(215.0, 20.0), "html");
    assert_eq!(top(225.0, 20.0), "bevel");
    assert_eq!(top(45.0, 150.0), "in");
    assert_eq!(top(60.0, 150.0), "html");
    assert_eq!(top(250.0, 120.0), "rect");
    assert_eq!(top(250.0, 140.0), "html");
    assert_eq!(top(21.0, 221.0), "big", "the inner corner is round too");
    assert_eq!(top(30.0, 230.0), "all");
}

#[test]
fn what_a_user_can_scroll_is_known() {
    let tall = "<div style='height: 200px'></div>";
    let page = Page::new(&format!(
        "<body id=body style='overflow: auto'><div class=s id=a>{tall}</div><div class=s id=b></div>\
         <div class=s id=c style='overflow: hidden'>{tall}</div><div class=s id=d style='display: none'>{tall}</div>\
         <textarea id=e style='height: 10px'>\n\n\n\n\n</textarea><div style='height: 900px'></div>"
    ));
    let scrolls = ["a", "b", "c", "d", "e", "body"].map(|id| page.doc.is_scrollable(page.id(id)));
    assert_eq!(scrolls, [true, false, false, false, false, false]);
}

/// A style that pads the side of `.q` that `feature` is so for in the container `name`
fn pads(name: &str, feature: &str) -> String {
    let side = |side| {
        format!(
            "@container {name} scroll-state({feature}: {side}) {{ .q {{ padding-{side}: 1px }} }}"
        )
    };
    let sides = ["top", "right", "bottom", "left"].map(side).concat();
    format!("<style>.q {{ position: absolute; padding: 0 }} {sides}</style>")
}

/// The sides `#q` is padded on
fn padded(page: &Page) -> String {
    let padding = page.doc.nodes[page.id("q")].final_layout().padding;
    let sides = [
        ("top", padding.top),
        ("right", padding.right),
        ("bottom", padding.bottom),
        ("left", padding.left),
    ];
    let of = sides.into_iter().filter(|side| side.1 > 0.0);
    of.map(|side| side.0).collect::<Vec<_>>().join(" ")
}

#[test]
fn a_container_is_told_which_ways_it_can_be_scrolled() {
    let scroller = "<div class=s id=s style='container: s / scroll-state'><i class=q id=q></i>\
         <div id=in style='width: 200px; height: 300px'></div></div>";
    let mut page = Page::new(&(pads("s", "scrollable") + scroller));
    assert_eq!(padded(&page), "right bottom");
    page.scroll("s", 50.0);
    assert_eq!(padded(&page), "top right bottom");
    page.scroll("s", 200.0);
    assert_eq!(padded(&page), "top right");
    page.style("in", "height: 10px");
    assert_eq!(padded(&page), "", "with the layout that changed it");
    page.style("in", "height: 300px");
    page.style("s", "container: s / scroll-state; overflow: hidden");
    assert_eq!(padded(&page), "", "a user cannot");
    page.style("s", "overflow: auto");
    assert_eq!(padded(&page), "", "no container any more");
}

#[test]
fn the_root_element_is_told_of_the_viewport() {
    let style = "<style>html { container: s / scroll-state } body { overflow: auto; container: b / scroll-state }</style>";
    let html = "<body><i class=q id=q></i><div style='height: 900px'></div>";
    let mut page = Page::new(&(pads("s", "scrollable") + style + html));
    assert_eq!(padded(&page), "bottom");
    page.doc.scroll_viewport_by(0.0, -20.0);
    page.settle();
    assert_eq!(padded(&page), "top bottom");
    let page = Page::new(&(pads("b", "scrollable") + style + html));
    assert_eq!(
        padded(&page),
        "",
        "the viewport took the overflow of the body"
    );
}

#[test]
fn a_container_is_told_which_way_it_was_last_scrolled() {
    let scroller = "<div class=s id=s style='container: s / scroll-state'><i class=q id=q></i>\
         <div style='width: 200px; height: 900px'></div></div>";
    let mut page = Page::new(&(pads("s", "scrolled") + scroller));
    let s = page.id("s");
    page.scroll("s", 300.0);
    assert_eq!(padded(&page), "", "not by a scroll to a place");
    page.doc.scroll_by(s, 0.0, 20.0, ScrollBehavior::Instant);
    page.after(0.1);
    assert_eq!(padded(&page), "bottom");
    page.doc.scroll_node_by(s, -10.0, 10.0, |_| {});
    page.after(0.1);
    assert_eq!(padded(&page), "top right", "each axis for itself");
    page.key("s", true, true, ScrollStep::Page);
    assert_eq!(padded(&page), "right bottom");
    page.key("s", true, false, ScrollStep::End);
    page.scroll("s", 300.0);
    assert_eq!(padded(&page), "right bottom", "that stays so");
}

#[test]
fn a_sticky_container_is_told_where_it_sticks() {
    let html = "<div class=s id=s><div style='height: 50px'></div>\
         <div id=bar style='position: sticky; top: 0; bottom: 0; height: 10px; container: s / scroll-state'><i class=q id=q></i></div>\
         <div style='height: 900px'></div></div>";
    let mut page = Page::new(&(pads("s", "stuck") + html));
    assert_eq!(padded(&page), "");
    page.scroll("s", 50.0);
    assert_eq!(padded(&page), "", "right where it would be");
    page.scroll("s", 51.0);
    assert_eq!(padded(&page), "top");
    page.style("s", "height: 20px");
    page.scroll("s", 0.0);
    assert_eq!(padded(&page), "bottom");
}

/// A box that scrolls in one axis alone leaves the other to the one around it (Chrome 159)
#[test]
fn an_area_snaps_each_axis_in_the_scroller_that_has_it() {
    let page = |inner: &str| {
        let style = "<style>div { scrollbar-width: none } #o { width: 200px; height: 200px; overflow: auto; \
             scroll-snap-type: both mandatory } #i { width: 200px; height: 400px; scroll-snap-type: x mandatory } \
             #space { width: 400px; height: 400px } #t { position: relative; left: 150px; top: 150px; \
             width: 100px; height: 100px; scroll-snap-align: center start }</style>";
        let html = format!(
            "{style}<div id=o><div id=i style='{inner}'><div id=space><div id=t></div></div></div></div>"
        );
        let page = Page::new(&html);
        (page.at("i"), page.at("o"))
    };
    assert_eq!(page("overflow: auto clip"), ((150.0, 0.0), (0.0, 100.0)));
    assert_eq!(page("overflow: auto hidden"), ((150.0, 0.0), (0.0, 0.0)));
    #[cfg(feature = "writing-mode")]
    {
        let vertical = page("overflow: auto clip; writing-mode: vertical-lr");
        assert_eq!(
            vertical,
            ((100.0, 0.0), (0.0, 150.0)),
            "aligned as the nearest flows"
        );
    }
}

#[test]
fn a_snap_area_is_told_whether_its_scroller_is_snapped_to_it() {
    let style = "<style>#s { scroll-snap-type: y mandatory } #s > * { height: 80px; scroll-snap-align: start; container-type: scroll-state }\
         i { display: block; height: 1px } @container scroll-state(snapped: y) { i { height: 2px } } @container scroll-state(snapped: x) { i { height: 3px } }</style>";
    let html = "<div class=s id=s><div><i id=a></i></div><div><i id=b></i></div><div style='height: 200px'></div></div>";
    let mut page = Page::new(&(style.to_string() + html));
    let heights =
        |page: &Page| ["a", "b"].map(|id| page.doc.nodes[page.id(id)].final_layout().size.height);
    assert_eq!(heights(&page), [2.0, 1.0]);
    let s = page.id("s");
    page.doc.scroll_node_by(s, 0.0, -60.0, |_| {});
    page.after(0.01);
    assert_eq!(
        heights(&page),
        [1.0, 2.0],
        "would be, if it came to rest now"
    );
    page.settle();
    assert_eq!(heights(&page), [1.0, 2.0]);
}

#[test]
fn a_style_that_undoes_what_it_asks_for_comes_to_an_end() {
    let style = "<style>#s { container-type: scroll-state } #in { height: 200px }\
         @container scroll-state(scrollable: bottom) { #in { height: 10px } }</style>";
    let mut page = Page::new(&(style.to_string() + "<div class=s id=s><div id=in></div></div>"));
    page.after(0.1);
    page.after(0.1);
    assert!(!page.doc.is_animating());
}

#[test]
fn a_part_of_an_element_is_shown_by_the_element_and_what_is_around_it() {
    let mut page = Page::new(
        "<div style='height: 400px'></div><div class=s id=s><div style='height: 500px'></div></div>\
         <div style='height: 600px'></div>",
    );
    let id = page.id("s");
    let line = |top: f64| kurbo::Rect::new(10.0, top, 11.0, top + 20.0);
    page.doc.scroll_rect_into_view(id, line(650.0));
    page.after(0.1);
    assert_eq!((page.at("s").1, page.page_at()), (170.0, 200.0));
    // it is seen now, and nothing moves
    page.doc.scroll_rect_into_view(id, line(280.0));
    page.after(0.1);
    assert_eq!((page.at("s").1, page.page_at()), (170.0, 200.0));
    page.doc.scroll_rect_into_view(id, line(180.0));
    page.after(0.1);
    assert_eq!((page.at("s").1, page.page_at()), (150.0, 200.0));
}

#[test]
fn a_box_shows_in_the_boxes_around_it() {
    let page = Page::new(
        "<div class=s id=auto><div style='height: 90px'></div><p id=half style='height: 20px'></p>\
         <div style='height: 50px'></div><p id=out style='height: 20px'></p></div>\
         <div style='overflow: visible; width: 100px; height: 100px'>\
         <p id=over style='width: 200px; height: 20px'></p></div>\
         <div style='overflow-x: clip; width: 100px; height: 10px'>\
         <p id=across style='width: 200px; height: 20px'></p></div>\
         <div class=s style='position: absolute; top: 0; left: 150px; border: 5px solid'>\
         <p id=edge style='margin-top: 100px; height: 20px'></p></div>\
         <div class=s style='position: absolute; top: 0; left: 260px; transform-origin: 0 0; \
         transform: scale(0.5)'><p id=small style='width: 150px; height: 20px'></p></div>\
         <div style='position: absolute; top: 0; left: 330px; clip-path: circle(10px at 10px 10px)'>\
         <p id=round style='width: 50px; height: 20px'></p></div>\
         <div style='position: absolute; top: 50px; left: 330px; clip: rect(5px, 20px, 10px, 0)'>\
         <p id=clip style='width: 50px; height: 20px'></p></div>\
         <div class=s style='position: absolute; top: 200px; left: 200px; height: 10px'>\
         <p id=fixed style='position: fixed; top: 250px; left: 200px; width: 9px; height: 9px'></p>\
         </div>",
    );
    let shown = |id: &str, root: Option<&str>, room: f64| {
        let id = page.id(id);
        let at = page.doc.get_client_bounding_rect(id).unwrap();
        let rect = kurbo::Rect::from_origin_size((at.x, at.y), (at.width, at.height));
        let root = root.map(|root| page.id(root));
        let shown =
            (page.doc).part_shown(id, rect, false, root, |port| port.inflate(room, room))?;
        Some([shown.x0, shown.y0, shown.x1, shown.y1])
    };
    assert_eq!(shown("half", None, 0.0), Some([0.0, 90.0, 100.0, 100.0]));
    assert_eq!(shown("out", None, 0.0), None);
    assert_eq!(shown("out", None, 65.0), Some([0.0, 160.0, 100.0, 165.0]));
    assert_eq!(
        shown("half", Some("auto"), 0.0),
        Some([0.0, 90.0, 100.0, 110.0])
    );
    assert_eq!(shown("half", Some("out"), 0.0), None);
    assert_eq!(shown("over", None, 0.0), Some([0.0, 100.0, 200.0, 120.0]));
    assert_eq!(shown("across", None, 0.0), Some([0.0, 200.0, 100.0, 220.0]));
    assert_eq!(shown("edge", None, 0.0), Some([155.0, 105.0, 255.0, 105.0]));
    assert_eq!(shown("small", None, 0.0), Some([260.0, 0.0, 310.0, 10.0]));
    assert_eq!(shown("clip", None, 0.0), Some([330.0, 55.0, 350.0, 60.0]));
    assert_eq!(
        shown("fixed", None, 0.0),
        Some([200.0, 250.0, 209.0, 259.0])
    );
    let round = shown("round", None, 0.0).unwrap().map(f64::round);
    assert_eq!(round, [330.0, 0.0, 350.0, 20.0]);
    let around = |id: &str| page.doc.box_around_shown(page.id(id)).unwrap();
    assert_eq!(around("auto"), kurbo::Rect::new(0.0, 0.0, 100.0, 100.0));
    assert_eq!(around("over"), kurbo::Rect::new(0.0, 100.0, 200.0, 120.0));
}

/// As Chrome 159 passes the scroll of a frame on to its page
#[test]
fn a_scroll_past_the_end_of_the_document_is_left_to_what_it_is_in() {
    let past = |style: &str, content: &str| {
        let mut page = Page::new(&format!("<style>{style}</style>{content}"));
        let root = page.doc.root_element().id;
        let mut turn = |y: f64| {
            page.doc.scroll_node_by_has_changed(root, -3.0, -y, |_| {});
            let left = page.doc.take_overscroll();
            assert_eq!(page.doc.take_overscroll(), Point::ZERO);
            (left.x, left.y)
        };
        (turn(-10.0), turn(1e6).1 > 0.0, turn(40.0))
    };
    let long = "<div style='height: 5000px'></div>";
    let all = ((3.0, -10.0), true, (3.0, 40.0));
    assert_eq!(past("", long), all);
    assert_eq!(past("", "short"), all);
    assert_eq!(past("html { overflow: hidden }", long), all);
    assert_eq!(past("body { overscroll-behavior: contain }", long), all);
    let none = ((0.0, 0.0), false, (0.0, 0.0));
    assert_eq!(past("html { overscroll-behavior: contain }", long), none);
    assert_eq!(past("html { overscroll-behavior: none }", "short"), none);
    let sideways = ((3.0, 0.0), false, (3.0, 0.0));
    assert_eq!(past("html { overscroll-behavior-y: none }", long), sideways);
}

#[test]
fn a_page_is_told_of_every_scroller_that_was_scrolled_and_of_what_a_layout_left_elsewhere() {
    let mut page = Page::new(
        "<style>.s { width: 100px; height: 100px; overflow: auto } i { display: block; height: 600px }</style>
        <div id=a class=s><i id=ai></i></div><div id=b class=s><i id=bi></i></div><i id=tall style='height: 3000px'></i>",
    );
    let [a, b] = ["a", "b"].map(|id| page.id(id));
    let both = |page: &mut Page| {
        page.doc.take_scrolled();
        page.doc.take_ended_scrolls();
        page.scroll("b", 100.0);
        page.scroll("a", 100.0);
        assert_eq!(
            page.doc.take_scrolled(),
            [b, a],
            "in the order they were scrolled in"
        );
        assert_eq!(page.doc.take_ended_scrolls().len(), 2);
    };
    both(&mut page);
    page.scroll("a", 20.0);
    page.scroll("a", 100.0);
    assert_eq!(page.doc.take_scrolled(), [a], "back where it was");
    page.style("bi", "height: 0");
    page.style("ai", "height: 0");
    assert!(page.doc.has_scrolled());
    assert_eq!(
        page.doc.take_scrolled(),
        [a, b],
        "in the order of the document"
    );
    assert_eq!(page.doc.take_ended_scrolls().len(), 2);
    for id in ["ai", "bi"] {
        page.style(id, "");
    }
    both(&mut page);
    page.style("ai", "height: 0");
    page.scroll("b", 5.0);
    assert_eq!(
        page.doc.take_scrolled(),
        [b, a],
        "what was scrolled comes first"
    );
    page.style("ai", "");
    both(&mut page);
    page.style("a", "display: none");
    assert!(!page.doc.has_scrolled(), "hidden it is where it was");
    page.style("a", "");
    assert!(!page.doc.has_scrolled());
    page.scroll("a", 110.0);
    page.style("a", "display: none");
    assert_eq!(
        page.doc.take_scrolled(),
        [a],
        "scrolled before it was hidden"
    );
    page.style("a", "");
    page.style("a", "display: none");
    page.style("ai", "height: 150px");
    page.style("a", "");
    assert_eq!(
        page.doc.take_scrolled(),
        [a],
        "shown again it has less to scroll"
    );
}
