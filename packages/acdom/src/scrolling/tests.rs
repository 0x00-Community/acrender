use super::{ScrollBehavior, ScrollContainer, ScrollLogicalPosition as Position, ScrollStep};
use crate::traits::node_id::NodeId;
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, QualName};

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
fn keys_scroll_by_a_line_a_page_and_to_an_end() {
    let mut page = Page::new(TALL);
    assert!(page.key("s", true, true, ScrollStep::Line));
    assert_eq!(page.at("s").1, 40.0);
    assert!(page.key("s", true, true, ScrollStep::Page));
    assert_eq!(page.at("s").1, 127.5);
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
    page.doc.take_scrolled_by_layout();
    page.style("top", "height: 70px");
    assert_eq!(page.at("s").1, 150.0);
    assert_eq!(page.doc.take_scrolled_by_layout(), [page.id("s")]);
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
