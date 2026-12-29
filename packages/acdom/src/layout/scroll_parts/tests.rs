use acss::values::ToCss;
use acss::{Pseudo, ScrollSide};

use crate::scrolling::{ScrollBehavior, ScrollContainer, ScrollLogicalPosition};
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId};

fn load(html: &str) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(756, 469, 1.0, ColorScheme::Light)),
        ..Default::default()
    };
    let mut doc = crate::test_html::load(&format!("<!doctype html>{html}"), config);
    doc.resolve(0.0);
    doc
}

fn all(doc: &BaseDocument, selector: &str) -> Vec<NodeId> {
    doc.query_selector_all(selector).unwrap().to_vec()
}

fn rect(doc: &BaseDocument, id: NodeId) -> [f32; 4] {
    let node = &doc.nodes[id];
    let at = node.absolute_position(0.0, 0.0);
    let size = node.final_layout().size;
    [at.x, at.y, size.width, size.height]
}

fn text(doc: &BaseDocument, id: NodeId, pseudo: Pseudo) -> Option<String> {
    let part = doc.scroll_part_of(id, pseudo)?;
    Some(doc.nodes[part].text_content())
}

const LAYOUT: &str = "<style>
    body { margin: 0; font: 16px/20px monospace; counter-reset: n }
    .s { overflow: auto; height: 60px; scroll-marker-group: before; width: 200px }
    .s::scroll-marker-group { height: 20px; background: #eee }
    .i { height: 50px; counter-increment: n }
    .i::scroll-marker { content: 'M' counter(n) }
    .t { overflow: auto; height: 40px }
    .s::scroll-button(down) { content: 'down' counter(n) }
    .s::scroll-button(up) { content: 'up' counter(n) }
    .g { position: absolute; left: 220px; top: 0; scroll-marker-group: after }
    .fx { display: flex; position: absolute; top: 200px; left: 0; gap: 5px }
    .fx .s { width: 80px }
    .in { position: absolute; top: 200px; left: 300px; width: 300px }
    .in .s { display: inline-block; width: 60px }
    </style>
    <div class=s><div class=i></div><div class=t><div class=i></div><div class=i></div></div><div class=i></div></div>
    <div class='s g'><div class=i></div><div class=i></div></div>
    <div class=fx><div class=s><div class=i></div><div class=i></div></div><b>x</b></div>
    <div class=in>a<div class=s><div class=i></div><div class=i></div></div>b</div>";

#[test]
fn the_group_and_the_buttons_are_beside_their_container() {
    let doc = load(LAYOUT);
    let [block, placed, flex, inline] = all(&doc, ".s")[..] else {
        panic!("four containers")
    };
    assert_eq!(rect(&doc, block), [0.0, 20.0, 200.0, 60.0]);
    let part = |id, pseudo| rect(&doc, doc.scroll_part_of(id, pseudo).unwrap());
    let group = Pseudo::ScrollMarkerGroup;
    let [up, _, _, down] = ScrollSide::ALL.map(Pseudo::ScrollButton);
    assert_eq!(part(block, group), [0.0, 0.0, 756.0, 20.0]);
    // the buttons are in one line after it, in the order of the sides
    let (first, second) = (part(block, up), part(block, down));
    assert_eq!(first[0], 0.0);
    assert!(first[1] >= 80.0 && second[0] >= first[2] && second[1] == first[1]);
    // the buttons of a positioned container go on where it would be
    assert_eq!(rect(&doc, placed), [220.0, 0.0, 200.0, 60.0]);
    assert_eq!(part(placed, up)[1], first[1]);
    assert!(part(placed, up)[0] >= second[0] + second[2]);
    // each is an item of a flex container, and the group has no width of its own
    assert_eq!(part(flex, group), [0.0, 200.0, 0.0, 20.0]);
    assert_eq!(rect(&doc, flex), [5.0, 200.0, 80.0, 60.0]);
    assert_eq!(part(flex, up)[0], 90.0);
    // a block splits the line of an inline container
    assert_eq!(part(inline, group), [300.0, 220.0, 300.0, 20.0]);
    assert_eq!(rect(&doc, inline), [300.0, 240.0, 60.0, 60.0]);
}

#[test]
fn a_marker_is_in_the_closest_group_with_the_counters_of_its_element() {
    let doc = load(LAYOUT);
    let containers = all(&doc, ".s");
    let items = all(&doc, ".i");
    // the container in it has no group
    assert_eq!(doc.marked_in(containers[0]), items[..4]);
    assert_eq!(doc.marked_in(containers[1]), items[4..6]);
    let markers = items
        .iter()
        .map(|&item| text(&doc, item, Pseudo::ScrollMarker).unwrap());
    let markers: Vec<String> = markers.collect();
    assert_eq!(markers[..5], ["M1", "M2", "M3", "M4", "M5"]);
    let down = Pseudo::ScrollButton(ScrollSide::BlockEnd);
    let buttons: Vec<_> = containers
        .iter()
        .map(|&s| text(&doc, s, down).unwrap())
        .collect();
    assert_eq!(buttons, ["down0", "down4", "down6", "down8"]);
}

#[test]
fn they_come_and_go_with_what_they_belong_to() {
    let mut doc = load(
        "<style>#s, #o { overflow: auto; scroll-marker-group: after; height: 50px }
         i::scroll-marker { content: 'x' } #s::scroll-button(*) { content: 'b' }
         .no { overflow: visible !important } .none { display: none }</style>
         <div id=o><div id=s><i id=a>a</i><i id=b>b</i></div></div>",
    );
    let id = |doc: &BaseDocument, name: &str| doc.query_selector(name).unwrap().unwrap();
    let [o, s, a, b] = ["#o", "#s", "#a", "#b"].map(|name| id(&doc, name));
    let mut count = doc.nodes.len();
    assert_eq!(doc.marked_in(s), [a, b]);
    assert_eq!(doc.marked_in(o), []);
    let class = |doc: &mut BaseDocument, id, value: &str| {
        (doc.mutate()).set_attribute(id, crate::qual_name!("class"), value);
        doc.resolve(0.0);
    };
    // no scroll container: no parts, and what is in it is marked further out
    class(&mut doc, s, "no");
    assert_eq!(doc.marked_in(s), []);
    assert_eq!(doc.marked_in(o), [a, b]);
    assert!(doc.scroll_part_of(s, Pseudo::ScrollMarkerGroup).is_none());
    class(&mut doc, s, "");
    assert_eq!(doc.marked_in(s), [a, b]);
    assert_eq!(doc.nodes.len(), count);
    class(&mut doc, a, "none");
    assert_eq!(doc.marked_in(s), [b]);
    class(&mut doc, a, "");
    // moved
    doc.mutate().append_children(s, &[a]);
    doc.resolve(0.0);
    assert_eq!(doc.marked_in(s), [b, a]);
    doc.mutate().append_children(o, &[a]);
    doc.resolve(0.0);
    assert_eq!((doc.marked_in(s), doc.marked_in(o)), (vec![b], vec![a]));
    // removed
    class(&mut doc, o, "none");
    assert!(!doc.has_scroll_parts());
    class(&mut doc, o, "");
    count = doc.nodes.len();
    doc.mutate().remove_and_drop_node(s);
    doc.resolve(0.0);
    assert_eq!(doc.marker_groups(), [o]);
    assert!(doc.nodes.len() < count);
}

#[test]
fn the_root_element_has_its_parts_in_it() {
    let doc = load(
        "<style>html { scroll-marker-group: before } html::scroll-marker-group { height: 30px }
         html::scroll-button(down) { content: 'd'; display: block; height: 20px }
         body { margin: 0; overflow: auto } p { margin: 0; height: 40px } p::scroll-marker { content: 'x' }</style>
         <p id=a>a<p id=b>b",
    );
    let root = all(&doc, "html")[0];
    let group = doc.scroll_part_of(root, Pseudo::ScrollMarkerGroup).unwrap();
    assert_eq!(rect(&doc, group), [0.0, 0.0, 756.0, 30.0]);
    assert_eq!(rect(&doc, all(&doc, "body")[0]), [0.0, 30.0, 756.0, 80.0]);
    let button = doc.scroll_part_of(root, Pseudo::ScrollButton(ScrollSide::BlockEnd));
    assert_eq!(rect(&doc, button.unwrap())[1], 110.0);
    assert_eq!(doc.marked_in(root), all(&doc, "p"));
}

const STATES: &str = "<style>
    body { margin: 0; font: 16px/20px monospace }
    .s { overflow: auto; height: 100px; width: 200px; scroll-marker-group: after }
    .s > div { height: 80px; margin-bottom: 20px }
    div::scroll-marker { content: 'm'; color: red }
    div::scroll-marker:target-before { color: blue }
    div::scroll-marker:target-current { color: green }
    .s::scroll-button(*) { content: 'b'; color: green }
    .s::scroll-button(*):disabled { color: red }
    .s::scroll-button(*):hover { background: blue }
    .s::scroll-button(*):active { background: green }
    nav { scroll-target-group: auto } a { color: red } a:target-current { color: green }
    a:target-after { color: blue }
    </style>
    <div class=s><div id=a></div><div id=b></div><div id=c></div></div>
    <nav><a href='#a'>a</a><a href='#b'>b</a><a href='x#c'>c</a><a href='#c'>c</a></nav>";

fn colours(doc: &BaseDocument, parts: impl Iterator<Item = NodeId>) -> String {
    let colour = |id: NodeId| {
        let colour = doc.resolved_style_value(id, "color");
        match colour.as_str() {
            "rgb(255, 0, 0)" => 'r',
            "rgb(0, 128, 0)" => 'g',
            "rgb(0, 0, 255)" => 'b',
            _ => '?',
        }
    };
    parts.map(colour).collect()
}

/// The colours of the markers, of the buttons and of the links
fn states(doc: &BaseDocument) -> [String; 3] {
    let scroller = all(doc, ".s")[0];
    let marker = |&id: &NodeId| doc.scroll_part_of(id, Pseudo::ScrollMarker).unwrap();
    let button = |side| {
        doc.scroll_part_of(scroller, Pseudo::ScrollButton(side))
            .unwrap()
    };
    [
        colours(doc, all(doc, ".s > div").iter().map(marker)),
        colours(doc, ScrollSide::ALL.into_iter().map(button)),
        colours(doc, all(doc, "a").into_iter()),
    ]
}

#[test]
fn what_is_shown_is_marked_and_buttons_end_where_the_content_does() {
    let mut doc = load(STATES);
    let scroller = all(&doc, ".s")[0];
    // up, left, right, down
    assert_eq!(states(&doc), ["grr", "rrrg", "gbrb"]);
    let scroll = |doc: &mut BaseDocument, y: f64| {
        doc.scroll_to(scroller, 0.0, y, ScrollBehavior::Instant);
        doc.resolve(0.0);
    };
    scroll(&mut doc, 100.0);
    assert_eq!(states(&doc), ["bgr", "grrg", "rgrb"]);
    scroll(&mut doc, 200.0);
    assert_eq!(states(&doc), ["bbg", "grrr", "rrrg"]);
    scroll(&mut doc, 10.0);
    assert_eq!(states(&doc), ["grr", "grrg", "gbrb"]);
    // what a scroll was to show is the current one, whether it got there or not
    let style = "height: 10px; margin-bottom: 0";
    let [b, c] = [all(&doc, "#b")[0], all(&doc, "#c")[0]];
    for id in [b, c] {
        (doc.mutate()).set_attribute(id, crate::qual_name!("style"), style);
    }
    doc.resolve(0.0);
    let start = ScrollLogicalPosition::Start;
    let nearest = ScrollContainer::Nearest;
    doc.scroll_into_view(b, ScrollBehavior::Instant, start, start, nearest);
    doc.resolve(0.0);
    assert_eq!(states(&doc)[0], "bgr");
    doc.scroll_into_view(c, ScrollBehavior::Instant, start, start, nearest);
    doc.resolve(0.0);
    assert_eq!(states(&doc)[0], "bbg");
}

#[test]
fn a_button_is_hovered_and_held_down_alone() {
    let mut doc = load(STATES);
    let scroller = all(&doc, ".s")[0];
    let down = doc.scroll_part_of(scroller, Pseudo::ScrollButton(ScrollSide::BlockEnd));
    let down = down.unwrap();
    let [x, y, ..] = rect(&doc, down);
    let ground = |doc: &BaseDocument| doc.resolved_style_value(down, "background-color");
    let idle = ground(&doc);
    assert_eq!(doc.element_from_point(x + 5.0, y + 5.0), Some(scroller));
    doc.set_hover_to(x + 5.0, y + 5.0);
    doc.resolve(0.0);
    assert_eq!(doc.hovered_scroll_part(), Some(down));
    assert_eq!(doc.get_hover_node_id(), Some(scroller));
    assert_eq!(ground(&doc), "rgb(0, 0, 255)");
    doc.active_node();
    doc.resolve(0.0);
    assert_eq!(ground(&doc), "rgb(0, 128, 0)");
    doc.unactive_node();
    doc.set_hover_to(5.0, 5.0);
    doc.resolve(0.0);
    assert_eq!(doc.hovered_scroll_part(), None);
    assert_eq!(ground(&doc), idle);
    // a marker is of the element it marks
    let b = all(&doc, "#b")[0];
    let marker = doc.scroll_part_of(b, Pseudo::ScrollMarker).unwrap();
    let text = doc.nodes[marker].children[0];
    assert_eq!(doc.nearest_non_anonymous_ancestor(marker), Some(b));
    assert_eq!(doc.scroll_part_at(text), Some(marker));
}

#[test]
fn the_focus_stops_at_what_can_be_used() {
    let mut doc = load(
        "<style>body { margin: 0 } .s { overflow: auto; width: 100px; height: 100px; scroll-marker-group: before tabs }
        .s::scroll-marker-group { height: 20px; display: flex }
        .i { height: 150px } .i::scroll-marker { content: 'm' } .h::scroll-marker { visibility: hidden }
        .s:focus-within { opacity: 0.5 }
        .s::scroll-marker-group:focus-within, .i::scroll-marker:focus-visible { color: lime }
        .s::scroll-button(up) { content: 'u' } .s::scroll-button(down) { content: 'd' }</style>
        <div class=s><div class=i></div><div class='i h'></div><div class='i e' style='scroll-snap-align: end'></div></div>",
    );
    let scroller = all(&doc, ".s")[0];
    let [first, hidden, last] = all(&doc, ".i")[..] else {
        panic!("three")
    };
    let group = doc.marker_group(scroller).unwrap();
    assert_eq!(group.elements, [first, hidden, last]);
    assert_eq!((group.current, group.tabs), (Some(first), true));
    let [up, down] = [ScrollSide::BlockStart, ScrollSide::BlockEnd].map(Pseudo::ScrollButton);
    let stops = |doc: &BaseDocument| {
        [
            doc.scroll_part_takes_focus(first, Pseudo::ScrollMarker),
            doc.scroll_part_takes_focus(hidden, Pseudo::ScrollMarker),
            doc.scroll_part_takes_focus(scroller, up),
            doc.scroll_part_takes_focus(scroller, down),
        ]
    };
    assert_eq!(stops(&doc), [true, false, false, true]);

    let lit = |doc: &BaseDocument| {
        let color = |id, pseudo| {
            let node = &doc.nodes[doc.scroll_part_of(id, pseudo).unwrap()];
            node.style().unwrap().groups.color().css() == "rgb(0, 255, 0)"
        };
        let opacity = doc.nodes[scroller].style().unwrap().groups.opacity().css();
        (
            opacity,
            color(scroller, Pseudo::ScrollMarkerGroup),
            color(first, Pseudo::ScrollMarker),
        )
    };
    assert_eq!(lit(&doc), ("1".into(), false, false));
    let marker = doc.scroll_part_of(first, Pseudo::ScrollMarker).unwrap();
    doc.focus_scroll_part(Some((marker, true)));
    doc.resolve(0.0);
    assert_eq!(lit(&doc), ("0.5".into(), true, true));
    doc.focus_scroll_part(None);
    doc.resolve(0.0);
    assert_eq!(lit(&doc), ("1".into(), false, false));

    // a page, then what is left of 350px
    let at = |doc: &BaseDocument| doc.nodes[scroller].scroll_offset().y;
    assert!(doc.activate_scroll_button(scroller, ScrollSide::BlockEnd));
    assert_eq!(at(&doc), 87.0);
    assert!(doc.activate_scroll_marker(last));
    assert_eq!(at(&doc), 350.0);
    doc.resolve(0.0);
    assert_eq!(doc.marker_group(scroller).unwrap().current, Some(last));
    assert_eq!(stops(&doc), [true, false, true, false]);
    assert!(doc.activate_scroll_marker(hidden));
    assert_eq!(at(&doc), 150.0);
    assert!(!doc.activate_scroll_marker(scroller));
    assert!(!doc.activate_scroll_button(first, ScrollSide::BlockEnd));
}

#[test]
fn a_part_that_becomes_a_layer_is_still_hit() {
    let mut doc = load(
        "<style>body { margin: 0 } .s { overflow: auto; width: 100px; height: 100px; scroll-marker-group: before }
        .s::scroll-marker-group { height: 20px; display: flex }
        .i { height: 150px } .i::scroll-marker { content: ''; width: 40px; height: 20px } .i::scroll-marker:focus { opacity: 0.5 }
        </style><div class=s><div class=i></div><div class=i></div></div>",
    );
    let second = all(&doc, ".i")[1];
    let marker = Some((second, Pseudo::ScrollMarker));
    assert_eq!(doc.scroll_part_from_point(50.0, 10.0), marker);
    let part = doc.scroll_part_of(second, Pseudo::ScrollMarker).unwrap();
    doc.focus_scroll_part(Some((part, false)));
    doc.resolve(0.0);
    assert_eq!(doc.scroll_part_from_point(50.0, 10.0), marker);
    doc.focus_scroll_part(None);
    doc.resolve(0.0);
    assert_eq!(doc.scroll_part_from_point(50.0, 10.0), marker);
}

/// The ids of the elements with a marker, group by group
fn marked(doc: &BaseDocument) -> Vec<String> {
    let name = |&id: &NodeId| doc.nodes[id].attr(markup5ever::local_name!("id"));
    let group = |scroller: &NodeId| {
        let ids = doc.marked_in(*scroller);
        let ids: Vec<&str> = ids.iter().filter_map(name).collect();
        format!("{}: {}", name(scroller).unwrap_or_default(), ids.join(" "))
    };
    doc.marker_groups().iter().map(group).collect()
}

#[test]
fn a_marker_is_in_the_group_of_what_its_element_scrolls_in() {
    let mut doc = load(
        "<style>.s { overflow: auto; scroll-marker-group: after } i::scroll-marker { content: '' }
        .a { position: absolute } .f { position: fixed } .r { position: relative }
        .t { transform: scale(1) }</style>
        <div class='s r' id=s><i id=a></i><i id=b class=a></i><i id=c class=f></i>
        <div class=s id=t><i id=d></i><i id=e class=a></i>
        <div class=t><i id=g class=f></i><i id=h class=a></i></div></div>
        <div id=x><i id=j class=f></i></div></div>",
    );
    assert_eq!(marked(&doc), ["s: a b e", "t: d g h"]);
    // what becomes the containing block of one takes it along
    let x = doc.query_selector("#x").unwrap().unwrap();
    let style = |doc: &mut BaseDocument, id, css| {
        let name = crate::qual_name!("style");
        doc.mutate().set_attribute(id, name, css);
        doc.resolve(0.0);
    };
    style(&mut doc, x, "transform: scale(1)");
    assert_eq!(marked(&doc), ["s: a b e j", "t: d g h"]);
    let s = doc.query_selector("#s").unwrap().unwrap();
    style(&mut doc, s, "position: static");
    assert_eq!(marked(&doc), ["s: a j", "t: d g h"]);
}

#[test]
fn a_marker_is_as_inert_as_its_group() {
    let doc = load(
        "<style>div { overflow: auto; scroll-marker-group: after } i::scroll-marker { content: '' }
        i, .g::scroll-marker-group, .own i::scroll-marker { interactivity: inert }
        .g i { interactivity: auto }</style>
        <div><i></i></div><div class=g><i></i></div><div class=own><i style='interactivity: auto'></i></div>",
    );
    let markers = all(&doc, "i").into_iter().map(|id| {
        let marker = doc.scroll_part_of(id, Pseudo::ScrollMarker).unwrap();
        doc.nodes[marker].is_inert()
    });
    assert_eq!(markers.collect::<Vec<_>>(), [false, true, true]);
}

#[test]
fn a_button_that_would_snap_back_is_disabled() {
    let mut doc = load(
        "<style>body { margin: 0 } div { width: 50px; padding: 0 20px; overflow: hidden;
        white-space: nowrap; scroll-snap-type: x mandatory; font: 16px monospace }
        i { display: inline-block; width: 45px; height: 45px; margin: 5px; scroll-snap-align: center }
        ::scroll-button(inline-start), ::scroll-button(inline-end) { content: '' }</style>
        <div><i></i><i></i></div>",
    );
    let scroller = doc.query_selector("div").unwrap().unwrap();
    let disabled = |doc: &BaseDocument| {
        [ScrollSide::InlineStart, ScrollSide::InlineEnd].map(|side| {
            let button = doc.scroll_part_of(scroller, Pseudo::ScrollButton(side));
            doc.is_scroll_button_disabled(button.unwrap()).unwrap()
        })
    };
    doc.resolve(1.0);
    assert_eq!(disabled(&doc), [true, false]);
    assert!(doc.activate_scroll_button(scroller, ScrollSide::InlineEnd));
    doc.resolve(2.0);
    assert_eq!(disabled(&doc), [false, true]);
    // there is no box of a button that is not asked for
    assert_eq!(doc.is_scroll_button_disabled(scroller), None);
}

/// Where the content of the group of `scroller` is scrolled to
fn group_scroll(doc: &BaseDocument, scroller: NodeId) -> f64 {
    let group = doc.scroll_part_of(scroller, Pseudo::ScrollMarkerGroup);
    doc.nodes[group.unwrap()].scroll_offset().x
}

#[test]
fn a_group_shows_the_marker_of_what_is_shown_where_it_snaps() {
    // as in Chrome, for the 2nd, 3rd, 6th, 5th, 4th, last and first
    let cases = [
        ("", "", [0.0, 0.0, 120.0, 120.0, 120.0, 440.0, 0.0]),
        (
            "scroll-snap-type: x mandatory",
            "scroll-snap-align: center",
            [0.0, 20.0, 260.0, 180.0, 100.0, 500.0, 0.0],
        ),
        (
            "scroll-snap-type: x proximity",
            "scroll-snap-align: start",
            [80.0, 160.0, 400.0, 320.0, 240.0, 500.0, 0.0],
        ),
        (
            "scroll-snap-type: x mandatory",
            "scroll-snap-align: end",
            [0.0, 0.0, 120.0, 40.0, 0.0, 440.0, 0.0],
        ),
        (
            "scroll-snap-type: y mandatory",
            "scroll-snap-align: start",
            [0.0, 0.0, 120.0, 120.0, 120.0, 440.0, 0.0],
        ),
        (
            "",
            "scroll-snap-align: start",
            [0.0, 0.0, 120.0, 120.0, 120.0, 440.0, 0.0],
        ),
    ];
    for (group, marker, expected) in cases {
        let items = "<i></i>".repeat(10);
        let mut doc = load(&format!(
            "<style>body {{ margin: 0 }} div {{ width: 200px; height: 50px; overflow: auto;
            scroll-marker-group: before; white-space: nowrap }}
            div::scroll-marker-group {{ height: 20px; width: 300px; display: flex; overflow: auto; {group} }}
            i {{ display: inline-block; width: 200px; height: 20px }}
            i::scroll-marker {{ content: ''; flex: none; width: 20px; margin-right: 60px; {marker} }}</style>
            <div>{items}</div>"
        ));
        let scroller = doc.query_selector("div").unwrap().unwrap();
        let at = [1.0, 2.0, 5.0, 4.0, 3.0, 9.0, 0.0].map(|item: f64| {
            doc.scroll_to(scroller, item * 200.0, 0.0, ScrollBehavior::Instant);
            doc.resolve(1.0);
            doc.resolve(2.0);
            group_scroll(&doc, scroller)
        });
        assert_eq!(at, expected, "{group} / {marker}");
    }
}

#[test]
fn a_fieldset_scrolls_below_its_legend() {
    let mut doc = load(
        "<style>fieldset { overflow: hidden; height: 100px; padding: 0; border: 2px solid;
        scroll-marker-group: before; font: 16px/20px monospace } p { margin: 0; height: 100px }
        p::scroll-marker { content: '' }</style>
        <fieldset><legend>Legend</legend><p></p><p></p><p></p><p></p></fieldset>",
    );
    let third = all(&doc, "p")[2];
    let fieldset = doc.query_selector("fieldset").unwrap().unwrap();
    assert!(doc.activate_scroll_marker(third));
    assert_eq!(doc.nodes[fieldset].scroll_offset().y, 200.0);
}

#[test]
fn a_part_is_placed_by_the_element_it_is_of() {
    let place = |css: &str| {
        let doc = load(&format!(
            "<style>body {{ margin: 0 }} #s {{ width: 200px; height: 50px; overflow: hidden;
            margin: 100px; scroll-marker-group: before }}
            #s::scroll-marker-group {{ position: absolute; width: 40px; height: 20px }}
            #s::scroll-button(down) {{ content: ''; box-sizing: border-box; position: absolute;
            width: 30px; height: 10px; position-anchor: auto; left: anchor(right); top: anchor(top) }} {css}</style>
            <div id=s></div><div id=other></div>"
        ));
        let scroller = doc.query_selector("#s").unwrap().unwrap();
        let end = Pseudo::ScrollButton(ScrollSide::BlockEnd);
        [Pseudo::ScrollMarkerGroup, end].map(|part| {
            let [x, y, ..] = rect(&doc, doc.scroll_part_of(scroller, part).unwrap());
            [x, y]
        })
    };
    let button = [300.0, 100.0];
    let below = "#s::scroll-marker-group { position-area: bottom right }";
    assert_eq!(place(below), [[300.0, 150.0], button]);
    let named = "#s { anchor-name: --a; anchor-scope: --a } #other { anchor-name: --a }
        #s::scroll-marker-group { position-anchor: --a; position-area: top right }";
    assert_eq!(place(named), [[300.0, 80.0], button]);
    // an anchor that is placed itself is so before what comes after it alone
    let placed = "#s { position: absolute; left: 0; top: 0 }";
    assert_eq!(place(&format!("{below} {placed}"))[1], button);
    let not_yet = place(&format!("{below} {placed}"))[0];
    assert_ne!(not_yet, [300.0, 150.0]);
    let after = format!("{below} {placed} #s {{ scroll-marker-group: after }}");
    assert_eq!(place(&after), [[300.0, 150.0], button]);
}

#[test]
fn what_is_shown_goes_by_where_it_would_be_aligned() {
    // where the second to fourth of four, each 100 high, 400 apart from 200 on, take over, as in Chrome
    for (align, expected) in [
        ("none", [450.0, 850.0, 1250.0]),
        ("center", [350.0, 750.0, 1150.0]),
        ("end", [250.0, 650.0, 1050.0]),
    ] {
        let items = [200, 600, 1000, 1400].map(|top| format!("<i style='top: {top}px'></i>"));
        let mut doc = load(&format!(
            "<style>div {{ width: 200px; height: 300px; overflow: auto; position: relative;
            scroll-marker-group: after }} p {{ height: 2000px; margin: 0 }}
            i {{ position: absolute; width: 100px; height: 100px; scroll-snap-align: {align} }}
            i::scroll-marker {{ content: '' }} i::scroll-marker:target-current {{ color: lime }}</style>
            <div><p></p>{}</div>",
            items.concat()
        ));
        let scroller = doc.query_selector("div").unwrap().unwrap();
        let mut current = |at: f64| {
            doc.scroll_to(scroller, 0.0, at, ScrollBehavior::Instant);
            doc.resolve(0.0);
            doc.marker_group(scroller).unwrap().current
        };
        let items: Vec<_> = [0.0, 520.0, 920.0, 1320.0].map(&mut current).to_vec();
        for (index, at) in expected.into_iter().enumerate() {
            assert_eq!(current(at - 5.0), items[index], "{align} {at}");
            assert_eq!(current(at + 5.0), items[index + 1], "{align} {at}");
        }
    }
}
