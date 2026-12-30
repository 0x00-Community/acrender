use taffy::AbsoluteAxis::{Horizontal, Vertical};

use super::BarPart;
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId, ScrollBehavior};

fn page(css: &str, html: &str) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
        ..DocumentConfig::default()
    };
    let html = format!(
        "<!doctype html><style>
         body {{ margin: 0 }}
         .s {{ width: 100px; height: 100px; overflow: auto }}
         .s::-webkit-scrollbar {{ width: 10px; height: 10px; background: #ddd }}
         .s::-webkit-scrollbar-thumb {{ background: #c33 }}
         {css}</style>{html}"
    );
    let mut doc = crate::test_html::load(&html, config);
    doc.resolve(0.0);
    doc
}

fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
    let named = |node: &crate::Node| {
        node.element_data()
            .is_some_and(|e| e.attr(markup5ever::local_name!("id")) == Some(name))
    };
    let mut nodes = doc.nodes.iter();
    nodes
        .find(|(_, node)| named(node))
        .map(|(id, _)| id)
        .unwrap()
}

/// `offsetWidth offsetHeight clientWidth clientHeight scrollWidth scrollHeight` of `name`, and where
/// its first child is and how large, as `/own/sbar.html` lists them
fn sizes(doc: &BaseDocument, name: &str) -> String {
    let node = &doc.nodes[by_id(doc, name)];
    let size = node.final_layout().size;
    let mut found = vec![
        size.width,
        size.height,
        node.client_width(),
        node.client_height(),
        node.scroll_width(),
        node.scroll_height(),
    ];
    let mut children = node.children.iter().map(|&id| &doc.nodes[id]);
    if let Some(child) = children.find(|child| child.is_element()) {
        let layout = child.final_layout();
        found.extend([
            layout.location.x,
            layout.location.y,
            layout.size.width,
            layout.size.height,
        ]);
    }
    let found: Vec<String> = found.iter().map(f32::to_string).collect();
    found.join(" ")
}

/// Where a part of a scrollbar is, `x0 y0 x1 y1`
fn place(doc: &BaseDocument, name: &str, axis: taffy::AbsoluteAxis, part: BarPart) -> String {
    let bars = doc.nodes[by_id(doc, name)].styled_bars();
    let place = bars.and_then(|bars| bars.bar(axis).place_of(part));
    place.map_or(String::new(), |at| {
        format!("{} {} {} {}", at.x0, at.y0, at.x1, at.y1)
    })
}

/// Chrome 159
#[test]
fn styled_scrollbars_take_room() {
    let tall = "<div style='height: 300px'></div>";
    let both = "<div style='width: 200px; height: 300px'></div>";
    let cases: &[(&str, &str, &str)] = &[
        ("", tall, "100 100 90 100 90 300 0 0 90 300"),
        (
            "#s::-webkit-scrollbar { width: 12px; height: 5px }",
            both,
            "100 100 88 95 200 300 0 0 200 300",
        ),
        (
            "#s::-webkit-scrollbar { width: 5px; height: 12px }",
            both,
            "100 100 95 88 200 300 0 0 200 300",
        ),
        (
            "#s { border: 3px solid; padding: 7px }",
            tall,
            "120 120 104 114 104 314 10 10 90 300",
        ),
        (
            "#s { border: 3px solid; padding: 7px } #s::-webkit-scrollbar { width: 12px; height: 5px }",
            both,
            "120 120 102 109 214 314 10 10 200 300",
        ),
        (
            "#s { direction: rtl }",
            tall,
            "100 100 90 100 90 300 10 0 90 300",
        ),
        // each would only be there for the other
        (
            "",
            "<div style='width: 95px; height: 95px'></div>",
            "100 100 100 100 100 100 0 0 95 95",
        ),
        (
            "",
            "<div style='aspect-ratio: 1; width: 100%'></div>",
            "100 100 100 100 100 100 0 0 100 100",
        ),
        (
            "#s::-webkit-scrollbar { display: none }",
            tall,
            "100 100 100 100 100 300 0 0 100 300",
        ),
        (
            "#s { overflow: scroll }",
            "<div style='aspect-ratio: 1; width: 50%'></div>",
            "100 100 90 90 90 90 0 0 45 45",
        ),
        (
            "#s { overflow: hidden scroll }",
            both,
            "100 100 90 100 200 300 0 0 200 300",
        ),
        // `scrollbar-color` has the scrollbars of the platform
        (
            "#s { scrollbar-color: red blue }",
            tall,
            "100 100 100 100 100 300 0 0 100 300",
        ),
        (
            "#s { zoom: 1.5 }",
            tall,
            "150 150 135 150 135 450 0 0 135 450",
        ),
        (
            "#s { display: grid }",
            tall,
            "100 100 90 100 90 300 0 0 90 300",
        ),
        (
            "#s { display: flex; flex-direction: column } #s > * { flex: none }",
            both,
            "100 100 90 90 200 300 0 0 200 300",
        ),
        (
            "#s { width: fit-content; max-width: 90px }",
            "<div style='width: 60px; height: 300px'></div>",
            "70 100 60 100 60 300 0 0 60 300",
        ),
        (
            "#s::-webkit-scrollbar { width: 25%; height: 2em; min-width: 14px }",
            both,
            "100 100 86 68 200 300 0 0 200 300",
        ),
        (
            "#s::-webkit-scrollbar:vertical { width: 6px } #s::-webkit-scrollbar:horizontal { height: 14px }",
            both,
            "100 100 94 86 200 300 0 0 200 300",
        ),
    ];
    for (css, inside, expected) in cases {
        let doc = page(css, &format!("<div class=s id=s>{inside}</div>"));
        assert_eq!(&sizes(&doc, "s"), expected, "{css} {inside}");
    }
}

/// The room comes and goes with what there is to scroll
#[test]
fn styled_scrollbars_come_and_go() {
    let mut doc = page(
        "#t { height: 300px } #t.low { height: 50px } #t.both { width: 95px; height: 95px }",
        "<div class=s id=s><div id=t></div></div>",
    );
    let target = by_id(&doc, "t");
    let mut widths = Vec::new();
    for class in ["", "low", "", "both", "low"] {
        let name = crate::qual_name!("class");
        doc.mutate().set_attribute(target, name, class);
        doc.resolve(0.0);
        widths.push(doc.nodes[by_id(&doc, "s")].client_width());
        // (and again there is nothing left to do)
        doc.resolve(0.0);
        assert_eq!(
            widths.last(),
            Some(&doc.nodes[by_id(&doc, "s")].client_width())
        );
    }
    assert_eq!(widths, [90.0, 100.0, 90.0, 100.0, 100.0]);
}

/// Chrome 159
#[test]
fn the_parts_of_a_styled_scrollbar_are_along_it() {
    use BarPart::*;
    let tall = "<div style='height: 300px; width: 200px'></div>";
    let html = format!("<div class=s id=s>{tall}</div>");
    let doc = page("", &html);
    assert_eq!(place(&doc, "s", Vertical, Bar), "90 0 100 90");
    assert_eq!(place(&doc, "s", Vertical, Thumb), "90 0 100 27");
    assert_eq!(place(&doc, "s", Horizontal, Bar), "0 90 90 100");
    assert_eq!(place(&doc, "s", Horizontal, Thumb), "0 90 41 100");

    let doc = page(
        "#s { overflow: hidden scroll } #s::-webkit-scrollbar-track { margin: 8px }
         #s::-webkit-scrollbar-button { display: block; height: 10px; background: #36c }
         #s::-webkit-scrollbar-button:end { height: 5px }",
        &html,
    );
    assert_eq!(place(&doc, "s", Vertical, BackAtStart), "90 0 100 10");
    assert_eq!(place(&doc, "s", Vertical, ForwardAtStart), "90 10 100 20");
    assert_eq!(place(&doc, "s", Vertical, BackAtEnd), "90 90 100 95");
    assert_eq!(place(&doc, "s", Vertical, ForwardAtEnd), "90 95 100 100");
    assert_eq!(place(&doc, "s", Vertical, Track), "90 28 100 82");
    assert_eq!(place(&doc, "s", Vertical, Thumb), "90 28 100 54");

    let doc = page("#s::-webkit-scrollbar-thumb { min-height: 60px }", &html);
    assert_eq!(place(&doc, "s", Vertical, Thumb), "90 0 100 60");
    let doc = page("#s::-webkit-scrollbar-thumb { min-height: 200px }", &html);
    assert_eq!(place(&doc, "s", Vertical, Thumb), "90 0 100 90");
    // nothing to scroll: no thumb
    let doc = page("#s { overflow: scroll }", "<div class=s id=s></div>");
    assert_eq!(place(&doc, "s", Vertical, Thumb), "");
    assert_eq!(place(&doc, "s", Vertical, Track), "90 0 100 90");
}

#[test]
fn a_thumb_follows_the_scrolling_and_the_pointer() {
    let mut doc = page(
        "#s::-webkit-scrollbar-thumb:hover { background: #00f }
         #s::-webkit-scrollbar-thumb:active { background: #0f0 }",
        "<div class=s id=s><div style='height: 1000px'></div></div>",
    );
    let id = by_id(&doc, "s");
    doc.scroll_to(id, 0.0, 450.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    assert_eq!(place(&doc, "s", Vertical, BarPart::Thumb), "90 37 100 63");
    assert_eq!(doc.nodes[id].scrollbar_drag_ratio(Vertical), 900.0 / 74.0);

    let colour = |doc: &BaseDocument| {
        let bars = doc.nodes[id].styled_bars().unwrap();
        let parts = &bars.vertical.parts;
        let thumb = parts.iter().find(|part| part.0 == BarPart::Thumb).unwrap();
        let style = doc.nodes[thumb.1].style().unwrap();
        style.value("background-color").unwrap()
    };
    assert_eq!(colour(&doc), "rgb(204, 51, 51)");
    doc.set_hover_to(95.0, 50.0);
    doc.resolve(0.0);
    let on = doc.hovered_scrollbar().unwrap();
    assert_eq!((on.node_id, on.part), (id, Some(BarPart::Thumb)));
    assert_eq!(colour(&doc), "rgb(0, 0, 255)");
    doc.press_styled_bar(Some(on));
    doc.resolve(0.0);
    assert_eq!(colour(&doc), "rgb(0, 255, 0)");
    doc.press_styled_bar(None);
    doc.set_hover_to(95.0, 90.0);
    doc.resolve(0.0);
    let on = doc.hovered_scrollbar().unwrap();
    assert_eq!(on.part, Some(BarPart::TrackAfter));
    assert_eq!(colour(&doc), "rgb(204, 51, 51)");
    doc.set_hover_to(50.0, 50.0);
    assert_eq!(doc.hovered_scrollbar(), None);
}

/// Chrome 159
#[test]
fn a_gutter_is_there_without_a_scrollbar() {
    let low = "<div style='height: 20px'></div>";
    let tall = "<div style='height: 200px'></div>";
    let cases: &[(&str, &str, &str)] = &[
        ("", low, "100 100 90 100 90 100 0 0 90 20"),
        ("overflow: hidden", low, "100 100 90 100 90 100 0 0 90 20"),
        (
            "overflow: auto hidden",
            low,
            "100 100 90 100 90 100 0 0 90 20",
        ),
        ("overflow: scroll", low, "100 100 90 90 90 90 0 0 90 20"),
        (
            "overflow: visible",
            low,
            "100 100 100 100 100 100 0 0 100 20",
        ),
        ("overflow: clip", low, "100 100 100 100 100 100 0 0 100 20"),
        ("direction: rtl", low, "100 100 90 100 90 100 10 0 90 20"),
        (
            "scrollbar-width: thin",
            low,
            "100 100 100 100 100 100 0 0 100 20",
        ),
        (
            "scrollbar-gutter: stable both-edges",
            low,
            "100 100 80 100 80 100 10 0 80 20",
        ),
        (
            "scrollbar-gutter: stable both-edges",
            tall,
            "100 100 80 100 80 200 10 0 80 200",
        ),
        (
            "scrollbar-gutter: stable both-edges; border: 2px solid; padding: 3px",
            low,
            "110 110 86 106 86 106 15 5 80 20",
        ),
        (
            "display: flex",
            "<div style='height: 20px; flex: 1'></div>",
            "100 100 90 100 90 100 0 0 90 20",
        ),
        (
            "height: 95px; overflow: auto",
            "<div style='height: 95px; width: 90px'></div>",
            "100 95 90 95 90 95 0 0 90 95",
        ),
    ];
    for &(css, html, expected) in cases {
        let css = format!("#s {{ scrollbar-gutter: stable; {css} }}");
        let doc = page(&css, &format!("<div class=s id=s>{html}</div>"));
        assert_eq!(sizes(&doc, "s"), expected, "{css}");
    }
    let mut doc = page("", "<div class=s id=s><div></div></div>");
    let id = by_id(&doc, "s");
    for (style, width) in [("scrollbar-gutter: stable", 90.0), ("", 100.0)] {
        doc.mutate()
            .set_attribute(id, crate::qual_name!("style"), style);
        doc.resolve(0.0);
        assert_eq!(doc.nodes[id].client_width(), width);
    }
}

/// Chrome 159
#[cfg(feature = "writing-mode")]
#[test]
fn the_gutter_of_vertical_lines_is_below_them() {
    let css = "#s { scrollbar-gutter: stable; writing-mode: vertical-rl }
         #s::-webkit-scrollbar { height: 7px }";
    let doc = page(
        css,
        "<div class=s id=s><div style='width: 20px'></div></div>",
    );
    assert_eq!(sizes(&doc, "s"), "100 100 100 93 100 93 80 0 20 93");
}

/// Chrome 159 at 800x600, like `/own/sbar3.html`
#[test]
fn styled_scrollbars_of_the_viewport_take_room_of_the_page() {
    let html = "<div id=wide style='width: 100vw; height: 20px'></div>
         <div id=full style='width: 100%; height: 20px'></div>
         <div id=fixed style='position: fixed; right: 0; bottom: 0; width: 100px; height: 30px'></div>
         <div id=placed style='position: absolute; right: 0; bottom: 0; width: 50px; height: 50px'></div>";
    let css = "body { height: 2000px } ::-webkit-scrollbar { width: 14px }";
    let mut doc = page(css, html);
    let at = |doc: &BaseDocument, name: &str| {
        let node = &doc.nodes[by_id(doc, name)];
        let (at, size) = (node.absolute_position(0.0, 0.0), node.final_layout().size);
        (at.x, at.y, size.width)
    };
    let theme = super::THICKNESS as f32;
    assert_eq!(at(&doc, "wide"), (0.0, 0.0, 800.0));
    assert_eq!(at(&doc, "full"), (0.0, 20.0, 786.0));
    assert_eq!(at(&doc, "placed").0, 736.0);
    assert_eq!(at(&doc, "fixed").0, 686.0);
    assert_eq!(doc.room_of_viewport_bars().height, theme);
    assert_eq!(doc.styled_bars_of_viewport().unwrap().places().count(), 3);
    let on = doc.viewport_bar_at(795.0, 5.0).unwrap();
    assert_eq!((on.axis, on.node_id), (Vertical, doc.root_element().id));

    // no more than what fits
    let body = by_id(&doc, "wide");
    let style = crate::qual_name!("style");
    doc.mutate().set_attribute(body, style, "width: 10px");
    doc.resolve(0.0);
    assert_eq!(doc.room_of_viewport_bars().height, 0.0);
    assert_eq!(doc.room_of_viewport_bars().width, 14.0);
}

#[test]
fn a_page_that_hides_its_scrollbars_has_none() {
    let css = "#s::-webkit-scrollbar { display: none }";
    let mut doc = page(
        css,
        "<div class=s id=s><div style='height: 300px'></div></div>",
    );
    let id = by_id(&doc, "s");
    assert!(!doc.nodes[id].wants_scrollbar(Vertical));
    // and those of the platform are back without the rule
    let name = crate::qual_name!("class");
    doc.mutate().set_attribute(id, name, "");
    let style = crate::qual_name!("style");
    let look = "width: 100px; height: 100px; overflow: auto";
    doc.mutate().set_attribute(id, style, look);
    doc.mutate()
        .set_attribute(id, crate::qual_name!("id"), "other");
    doc.resolve(0.0);
    assert!(doc.nodes[id].wants_scrollbar(Vertical));
    assert!(doc.nodes[id].styled_bars().is_none());
}

/// Lines end at the scrollbar, and start after it where it is at the left
#[test]
fn lines_leave_room_for_a_styled_scrollbar() {
    let css = "#s { font: 20px/20px monospace; width: 101px }
         span { display: inline-block; width: 30px; height: 20px }";
    let html = "<div class=s id=s><span id=a></span><span id=b></span><span id=c></span><span></span>\
         <span></span><span></span><span></span><span></span><span></span><span></span><span></span>\
         <span></span><span></span><span></span><span></span><span></span><span></span></div>";
    for (rtl, expected) in [
        ("", [(0.0, 0.0), (30.0, 0.0), (60.0, 0.0)]),
        (
            "#s { direction: rtl }",
            [(71.0, 0.0), (41.0, 0.0), (11.0, 0.0)],
        ),
    ] {
        let doc = page(&format!("{css} {rtl}"), html);
        let at = |name| {
            let at = doc.nodes[by_id(&doc, name)].final_layout().location;
            (at.x, at.y)
        };
        assert_eq!(["a", "b", "c"].map(at), expected, "{rtl}");
        let node = &doc.nodes[by_id(&doc, "s")];
        assert_eq!((node.scroll_width(), node.client_width()), (91.0, 91.0));
    }
    let css = format!("{css} #s {{ width: 95px }}");
    let doc = page(&css, html);
    assert!(doc.nodes[by_id(&doc, "c")].final_layout().location.y >= 20.0);
}

/// A held button goes on by lines and the held track by pages until the thumb is under the pointer
#[test]
fn a_held_part_scrolls() {
    let css = ".s::-webkit-scrollbar-button { display: block; height: 10px }";
    let html = "<div class=s id=s><div style='height: 1000px'></div></div>";
    let mut doc = page(css, html);
    let id = by_id(&doc, "s");
    // buttons to 20 and from 80; the thumb is 26 long
    let hold = |doc: &mut BaseDocument, y: f64, times: usize| {
        let held = doc.nodes[id].styled_bar_at(95.0, y);
        doc.press_styled_bar(held);
        let went = (0..times).map(|_| {
            let went = doc.scroll_by_held_bar(95.0, y);
            doc.resolve(0.0);
            went
        });
        let went = went.filter(|went| *went).count();
        // the smooth scroll ends
        let at = doc
            .scroll_ahead(crate::scrolling::ScrollTarget::Node(id))
            .0
            .y;
        doc.scroll_to(id, 0.0, at, ScrollBehavior::Instant);
        doc.resolve(0.0);
        (went, at)
    };
    assert_eq!(hold(&mut doc, 95.0, 3), (3, 120.0));
    assert_eq!(hold(&mut doc, 15.0, 1), (1, 160.0));
    assert_eq!(hold(&mut doc, 85.0, 1), (1, 120.0));
    assert_eq!(hold(&mut doc, 5.0, 9), (3, 0.0));
    // 900 px of content for 34 of the track, pages of 87
    assert_eq!(hold(&mut doc, 60.0, 20), (5, 435.0));
    assert_eq!(hold(&mut doc, 21.0, 20), (5, 0.0));
    doc.scroll_to(id, 0.0, 0.0, ScrollBehavior::Instant);
    doc.resolve(0.0);
    // the thumb itself does not
    assert_eq!(hold(&mut doc, 30.0, 2), (0, 0.0));

    let thumb = doc.nodes[id].styled_bar_at(95.0, 30.0).unwrap();
    assert_eq!(thumb.part, Some(BarPart::Thumb));
    let on = doc.scroll_to_pointer(thumb, 95.0, 50.0).unwrap();
    assert!((on - 17.0 * 900.0 / 34.0).abs() < 1e-9, "{on}");
    // the pointer left the part
    doc.press_styled_bar(doc.nodes[id].styled_bar_at(95.0, 95.0));
    assert!(!doc.scroll_by_held_bar(95.0, 60.0));
    doc.press_styled_bar(None);
    assert!(!doc.scroll_by_held_bar(95.0, 95.0));
}

/// Scrollbars get other styles with what is around their scroller, and with the page's own
#[test]
fn styles_that_come_with_a_class_or_another_overflow_are_seen() {
    let css = ".wide .s::-webkit-scrollbar { width: 30px }
         html.bare ::-webkit-scrollbar { display: none }
         html.own { overflow: hidden } html.own body { height: 100px; overflow: scroll }
         body::-webkit-scrollbar { width: 7px }";
    let html = "<div id=around><div class=s id=in><div style='height: 300px'></div></div></div>
         <div class=s id=out><div style='height: 300px'></div></div><p id=p></p>";
    let mut doc = page(css, html);
    let class = |doc: &mut BaseDocument, id: NodeId, value: &str| {
        let name = crate::qual_name!("class");
        doc.mutate().set_attribute(id, name, value);
        doc.resolve(0.0);
    };
    let widths =
        |doc: &BaseDocument| ["in", "out"].map(|name| doc.nodes[by_id(doc, name)].client_width());
    assert_eq!(widths(&doc), [90.0, 90.0]);
    let around = by_id(&doc, "around");
    class(&mut doc, around, "wide");
    assert_eq!(widths(&doc), [70.0, 90.0]);
    let root = doc.root_element().id;
    class(&mut doc, root, "bare");
    assert_eq!(widths(&doc), [100.0, 100.0]);
    assert!(
        doc.styled_bars_of_viewport()
            .is_none_or(|bars| bars.places().count() == 0)
    );
    class(&mut doc, root, "");
    class(&mut doc, around, "");
    assert_eq!(widths(&doc), [90.0, 90.0]);

    // the body scrolls itself where the page scrolls as its root element says
    let body = doc.nodes[around].parent.unwrap();
    assert!(doc.nodes[body].styled_bars().is_none());
    class(&mut doc, root, "own");
    assert_eq!(doc.nodes[body].client_width(), 793.0);
    class(&mut doc, root, "");
    assert!(doc.nodes[body].styled_bars().is_none());
    assert_eq!(doc.nodes[body].final_layout().size.width, 800.0);
}
