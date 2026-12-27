use markup5ever::QualName;

use super::*;
use crate::{Attribute, DocumentConfig};

/// A page whose SVG animations wait for [`BaseDocument::start_svg_animations`] if `held`
struct Page {
    doc: BaseDocument,
    now: f64,
}

impl Page {
    fn new(content: &str) -> Self {
        let html = format!("<!DOCTYPE html><svg width=400 height=400>{content}</svg>");
        let doc = crate::test_html::load(&html, DocumentConfig::default());
        let mut page = Self { doc, now: 100.0 };
        page.doc.resolve(page.now);
        page
    }

    fn at(&mut self, time: f64) -> &mut Self {
        self.now = 100.0 + time;
        self.doc.resolve(self.now);
        self
    }

    fn id(&self, id: &str) -> NodeId {
        self.doc.get_element_by_id(id).expect("the element")
    }

    fn svg(&self) -> NodeId {
        self.doc
            .query_selector("svg")
            .ok()
            .flatten()
            .expect("an <svg>")
    }

    fn shown(&self, id: &str, name: &str) -> String {
        let element = self.doc.nodes[self.id(id)]
            .element_data()
            .expect("an element");
        element
            .shown(LocalName::from(name))
            .unwrap_or("none")
            .to_owned()
    }

    fn style(&self, id: &str, property: &str) -> String {
        self.doc.resolved_style_value(self.id(id), property)
    }

    fn bbox(&self, id: &str) -> [f32; 4] {
        self.doc.svg_bbox(self.id(id)).expect("a box")
    }

    /// Its matrix in thousandths
    fn place(&self, id: &str) -> [f64; 6] {
        let matrix = self
            .doc
            .svg_matrix(self.id(id), crate::svg::Space::Viewport)
            .expect("a matrix");
        matrix.1.as_coeffs().map(|n| (n * 1000.0).round() / 1000.0)
    }

    fn set(&mut self, id: &str, name: &str, value: &str) {
        let node = self.id(id);
        let name = QualName::new(None, ns!(), LocalName::from(name));
        self.doc.mutate().set_attribute(node, name, value);
    }

    fn events(&mut self) -> String {
        let events = self.doc.take_svg_animation_events().into_iter();
        let events = events.map(|event| {
            let element = self.doc.nodes[event.node]
                .element_data()
                .expect("an element");
            let id = element.attr(LocalName::from("id")).unwrap_or("?");
            match event.phase {
                Phase::Begin => format!("{id}+"),
                Phase::End => format!("{id}-"),
                Phase::Repeat(count) => format!("{id}*{count}"),
            }
        });
        events.collect::<Vec<_>>().join(" ")
    }
}

#[test]
fn an_attribute_is_animated_and_keeps_its_own_value() {
    let mut page = Page::new(
        "<rect id=r width=100 height=50><animate id=a attributeName=width from=100 to=200 dur=4s />\
         </rect>",
    );
    assert_eq!(page.at(2.0).shown("r", "width"), "150");
    assert_eq!(page.bbox("r"), [0.0, 0.0, 150.0, 50.0]);
    let rect = page.doc.nodes[page.id("r")].element_data().unwrap();
    assert_eq!(rect.attr(LocalName::from("width")), Some("100"));
    assert!(page.doc.is_animating());
    assert_eq!(page.at(4.0).bbox("r")[2], 100.0);
    assert!(!page.doc.is_animating());
    assert_eq!(page.events(), "a+ a-");
}

#[test]
fn values_come_from_every_kind_of_attribute() {
    let shown = |attributes: &str| {
        let mut page = Page::new(&format!(
            "<rect id=r x=10 width=100 height=50><animate attributeName=x dur=4s fill=freeze \
             {attributes} /></rect>"
        ));
        [0.0, 1.0, 3.0, 9.0]
            .map(|time| page.at(time).shown("r", "x"))
            .join(" ")
    };
    assert_eq!(shown("values='0;40;60'"), "0 20 50 60");
    assert_eq!(
        shown("values='0;40;60' keyTimes='0;0.25;1'"),
        "0 40 53.33333333333333 60"
    );
    assert_eq!(shown("values='0;10;60' calcMode=paced"), "0 15 45 60");
    assert_eq!(shown("values='0;40;60;' calcMode=discrete"), "0 0 60 60");
    assert_eq!(shown("from=20 to=40 additive=sum"), "30 35 45 50");
    assert_eq!(shown("from=20 by=40"), "20 30 50 60");
    assert_eq!(shown("by=40"), "10 20 40 50");
    assert_eq!(shown("to=50"), "10 20 40 50");
    assert_eq!(shown("to=50 additive=sum"), "10 20 40 50");
    assert_eq!(shown("by=8 repeatCount=3 accumulate=sum"), "10 12 16 28");
    assert_eq!(shown("from=5 to=a"), "10 10 10 10");
    assert_eq!(shown("from=5"), "10 10 10 10");
    assert_eq!(shown("from=5 to=9 keyTimes='0;0.5'"), "10 10 10 10");
    assert_eq!(shown("from=0px to=1in"), "0px 24px 0.75in 1in");
    assert_eq!(shown("from=10 to=10%"), "10 17.5 8.125% 10%");
}

#[test]
fn properties_are_animated_over_the_style() {
    let mut page = Page::new(
        "<style>rect { fill: blue }</style>\
         <rect id=r fill=red style='opacity: 0.5'>\
         <animate attributeName=fill from=black to=white dur=2s />\
         <set attributeName=visibility to=hidden begin=1s dur=2s />\
         <animate attributeName=opacity by=0.5 dur=2s fill=freeze /></rect>",
    );
    assert_eq!(page.at(0.0).style("r", "fill"), "rgb(0, 0, 0)");
    page.at(1.0);
    assert_eq!(page.style("r", "fill"), "rgb(128, 128, 128)");
    assert_eq!(page.style("r", "visibility"), "hidden");
    assert_eq!(page.style("r", "opacity"), "0.75");
    page.at(3.0);
    assert_eq!(page.style("r", "fill"), "rgb(0, 0, 255)");
    assert_eq!(page.style("r", "visibility"), "visible");
    assert_eq!(page.style("r", "opacity"), "1");
}

#[test]
fn transforms_replace_or_go_on() {
    let mut page = Page::new(
        "<g id=g transform='translate(5 6)'><rect id=r width=10 height=10 />\
         <animateTransform attributeName=transform type=scale from=1 to=3 dur=2s />\
         <animateTransform attributeName=transform type=translate by='10 20' dur=2s /></g>\
         <g id=h transform='translate(5 6)'>\
         <animateTransform attributeName=transform type=rotate from=0 to='90 5 5' dur=2s \
         additive=sum fill=freeze /></g>",
    );
    page.at(1.0);
    assert_eq!(page.shown("g", "transform"), "scale(2 2) translate(5 10)");
    assert_eq!(
        page.shown("h", "transform"),
        "translate(5 6) rotate(45 2.5 2.5)"
    );
    page.at(2.0);
    assert_eq!(page.shown("g", "transform"), "translate(5 6)");
    assert_eq!(
        page.shown("h", "transform"),
        "translate(5 6) rotate(90 5 5)"
    );
    assert_eq!(page.style("g", "transform"), "matrix(1, 0, 0, 1, 5, 6)");
}

#[test]
fn elements_move_along_points_and_paths() {
    let mut page = Page::new(
        "<path id=p d='M0 0H100V100' visibility=hidden />\
         <rect id=a width=10 height=10 transform='scale(2)'>\
         <animateMotion from='0,0' to='40,80' dur=4s fill=freeze /></rect>\
         <rect id=b width=10 height=10>\
         <animateMotion path='M0 0H100V100' dur=4s fill=freeze rotate=auto /></rect>\
         <rect id=c width=10 height=10>\
         <animateMotion dur=4s fill=freeze><mpath href='#p' /></animateMotion></rect>\
         <rect id=d width=10 height=10>\
         <animateMotion path='M0 0H100' keyPoints='1;0' keyTimes='0;1' dur=4s /></rect>",
    );
    let place = Page::place;
    page.at(1.0);
    assert_eq!(place(&page, "a"), [2.0, 0.0, 0.0, 2.0, 10.0, 20.0]);
    assert_eq!(place(&page, "b"), [1.0, 0.0, 0.0, 1.0, 50.0, 0.0]);
    assert_eq!(place(&page, "d"), [1.0, 0.0, 0.0, 1.0, 75.0, 0.0]);
    page.at(3.0);
    assert_eq!(place(&page, "b"), [0.0, 1.0, -1.0, 0.0, 100.0, 50.0]);
    assert_eq!(place(&page, "c"), [1.0, 0.0, 0.0, 1.0, 100.0, 50.0]);
    page.at(9.0);
    assert_eq!(place(&page, "d"), [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);
    page.set("p", "d", "M0 0H30");
    assert_eq!(place(page.at(9.0), "c"), [1.0, 0.0, 0.0, 1.0, 30.0, 0.0]);
}

#[test]
fn a_class_that_is_animated_matches() {
    let mut page = Page::new(
        "<style>.a { fill: red } .b { fill: lime }</style>\
         <rect id=r class=a><set attributeName=class to=b begin=1s dur=1s /></rect>",
    );
    assert_eq!(page.at(0.5).style("r", "fill"), "rgb(255, 0, 0)");
    assert_eq!(page.at(1.5).style("r", "fill"), "rgb(0, 255, 0)");
    assert_eq!(page.at(2.5).style("r", "fill"), "rgb(255, 0, 0)");
}

#[test]
fn the_clock_of_a_fragment_is_paused_and_set() {
    let mut page = Page::new("<rect id=r><animate id=a attributeName=x to=100 dur=10s /></rect>");
    let svg = page.svg();
    page.at(2.0);
    assert_eq!(page.doc.svg_time(svg, page.now), 2.0);
    page.doc.pause_svg(svg, true, page.now);
    page.at(5.0);
    assert!(page.doc.svg_is_paused(svg, page.now));
    assert_eq!(page.shown("r", "x"), "20");
    assert!(!page.doc.is_animating());
    page.doc.seek_svg(svg, 7.0, page.now);
    assert!(
        page.doc.is_animating(),
        "the values are not those of the time yet"
    );
    assert_eq!(page.at(5.0).shown("r", "x"), "70");
    page.doc.pause_svg(svg, false, page.now);
    assert_eq!(page.at(6.0).shown("r", "x"), "80");
    page.doc.seek_svg(svg, 20.0, page.now);
    assert_eq!(page.at(6.0).shown("r", "x"), "none");
    assert_eq!(page.events(), "a+ a-");
}

#[test]
fn clocks_wait_for_the_document() {
    let html =
        "<!DOCTYPE html><svg><rect id=r><set id=a attributeName=x to=5 end=2s /></rect></svg>";
    let doc = crate::test_html::load(html, DocumentConfig::default());
    let mut page = Page { doc, now: 0.0 };
    page.doc.hold_svg_animations();
    assert_eq!(page.at(3.0).shown("r", "x"), "none");
    let svg = page.svg();
    page.doc.seek_svg(svg, 1.0, page.now);
    page.doc.start_svg_animations(page.now);
    assert_eq!(page.at(3.0).shown("r", "x"), "5");
    assert_eq!(page.events(), "a+");
    assert_eq!(page.at(4.0).shown("r", "x"), "none");
}

#[test]
fn scripts_and_events_begin_animations() {
    let mut page = Page::new(
        "<circle id=c /><rect id=r>\
         <set id=a attributeName=x to=5 begin=indefinite dur=1s />\
         <set id=b attributeName=y to=6 begin='c.click+1s; focusin; accessKey(k)' /></rect>",
    );
    let (a, now) = (page.id("a"), page.now);
    assert_eq!(page.doc.svg_animation_start(a, now), None);
    page.at(3.0);
    page.doc.give_svg_animation(a, true, 0.0, page.now);
    assert_eq!(page.doc.svg_animation_start(a, page.now), Some(3.0));
    assert_eq!(page.at(3.0).shown("r", "x"), "5");
    let awaited = page.doc.svg_animations_await(page.now);
    let names: Vec<_> = awaited.iter().map(|w| (w.at, w.name.as_str())).collect();
    let (c, r) = (Some(page.id("c")), Some(page.id("r")));
    assert_eq!(names, [(c, "click"), (r, "focusin"), (None, "k")]);
    page.doc.svg_animation_event(&awaited[0], page.now);
    assert_eq!(page.at(3.5).shown("r", "y"), "none");
    assert_eq!(page.at(4.0).shown("r", "y"), "6");
    assert_eq!(page.events(), "a+ a- b+");
}

#[test]
fn what_an_animation_is_of_follows_the_document() {
    let mut page = Page::new(
        "<rect id=r /><g id=g><set id=a href='#r' attributeName=x to=5 /></g><rect id=s />",
    );
    assert_eq!(page.shown("r", "x"), "5");
    page.set("a", "href", "#s");
    page.at(1.0);
    assert_eq!(
        (page.shown("r", "x"), page.shown("s", "x")),
        ("none".into(), "5".into())
    );
    page.set("s", "id", "t");
    assert_eq!(page.at(1.0).shown("t", "x"), "none");
    page.set("r", "id", "s");
    assert_eq!(page.at(1.0).shown("s", "x"), "5");
    page.set("s", "x", "9");
    page.set("a", "to", "1");
    page.set("a", "attributeName", "y");
    page.at(1.0);
    assert_eq!(
        (page.shown("s", "x"), page.shown("s", "y")),
        ("9".into(), "1".into())
    );
    let group = page.id("g");
    page.doc.mutate().remove_node(group);
    assert_eq!(page.at(1.0).shown("s", "y"), "none");
    assert!(!page.doc.is_animating());
}

#[test]
fn an_animation_that_is_inserted_starts_on_the_clock_of_its_svg() {
    let mut page = Page::new("<rect id=r><set attributeName=y to=1 /></rect>");
    page.at(5.0);
    let rect = page.id("r");
    let attr = |name: &str, value: &str| Attribute {
        name: QualName::new(None, ns!(), LocalName::from(name)),
        value: value.into(),
    };
    let attrs = vec![
        attr("attributeName", "x"),
        attr("to", "100"),
        attr("dur", "10s"),
    ];
    let name = QualName::new(None, ns!(svg), LocalName::from("animate"));
    let mut mutator = page.doc.mutate();
    let animate = mutator.create_element(name, attrs);
    mutator.append_children(rect, &[animate]);
    drop(mutator);
    assert_eq!(page.at(5.0).shown("r", "x"), "50");
}

#[test]
fn from_changes_to_to_only_after_the_half() {
    let mut page = Page::new(
        "<feConvolveMatrix id=f />\
         <animate href='#f' attributeName=preserveAlpha from=false to=true dur=4s />\
         <rect id=r><animate attributeName=visibility from=visible to=hidden dur=4s /></rect>\
         <rect id=s><animate attributeName=visibility values='visible;hidden' dur=4s /></rect>\
         <rect id=t>\
         <animate attributeName=visibility from=visible to=hidden calcMode=discrete dur=4s /></rect>",
    );
    let mut at = |time| {
        page.at(time);
        let seen = |id| page.style(id, "visibility");
        let words = [
            page.shown("f", "preserveAlpha"),
            seen("r"),
            seen("s"),
            seen("t"),
        ];
        words.join(" ")
    };
    assert_eq!(at(1.9), "false visible visible visible");
    assert_eq!(at(2.0), "false visible hidden hidden");
    assert_eq!(at(2.1), "true hidden hidden hidden");
}

#[test]
fn what_moved_keeps_its_direction_at_the_end() {
    let mut page = Page::new(
        "<rect id=r width=10 height=10>\
         <animateMotion from=0,0 to=0,100 rotate=auto dur=1s fill=freeze /></rect>\
         <rect id=s width=10 height=10>\
         <animateMotion by=0,100 rotate=auto dur=1s fill=freeze /></rect>",
    );
    page.at(2.0);
    assert_eq!(page.place("r"), [0.0, 1.0, -1.0, 0.0, 0.0, 100.0]);
    assert_eq!(page.place("s"), page.place("r"));
}

#[test]
fn what_is_not_chosen_does_not_animate() {
    let mut page = Page::new(
        "<rect id=r /><g requiredExtensions='some:thing' id=g>\
         <set id=a href='#r' attributeName=x to=5 /></g>\
         <switch id=w><g><set id=b href='#r' attributeName=y to=6 /></g>\
         <g><set id=c href='#r' attributeName=width to=7 /></g></switch>",
    );
    assert_eq!(page.at(1.0).events(), "b+");
    let shown = |page: &Page| {
        ["x", "y", "width"]
            .map(|name| page.shown("r", name))
            .join(" ")
    };
    assert_eq!(shown(&page), "none 6 none");
    page.set("g", "requiredExtensions", "");
    page.at(1.0);
    assert_eq!(
        shown(&page),
        "none 6 none",
        "an empty list is not fulfilled either"
    );
}

#[test]
fn nothing_by_nothing_is_no_animation() {
    let page = Page::new(
        "<path id=p style='d: path(\"M 0 0 L 9 0\")'>\
         <animate attributeName=d from='' by='' dur=1s fill=freeze /></path>",
    );
    assert_eq!(page.bbox("p")[2], 9.0);
}

#[test]
fn a_keyword_is_a_value_of_the_geometry() {
    let mut page = Page::new(
        "<g style='d: path(\"M 0 0 H 100\")'><path id=p>\
         <animate attributeName=d values='M 0 0 H 50; inherit' dur=4s /></path></g>",
    );
    assert_eq!(page.at(2.0).bbox("p")[2], 75.0);
}
