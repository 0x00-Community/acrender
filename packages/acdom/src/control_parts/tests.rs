use kurbo::Rect;
use markup5ever::local_name;

use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId, qual_name, test_html};

const THUMB: &str =
    "input::-webkit-slider-thumb { appearance: none; width: 20px; height: 30px; margin-top: -5px }
     input::-webkit-slider-runnable-track { height: 20px; border: 2px solid; padding: 0 3px }";

fn page(css: &str, html: &str) -> BaseDocument {
    let html = format!("<style>body {{ margin: 0 }} {css}</style>{html}");
    let viewport = Viewport::new(400, 300, 1.0, ColorScheme::Light);
    test_html::load(
        &html,
        DocumentConfig {
            viewport: Some(viewport),
            ..Default::default()
        },
    )
}

fn control(doc: &BaseDocument) -> NodeId {
    let is_control = |name: &str| matches!(name, "input" | "progress" | "meter");
    let mut nodes = doc.tree().iter();
    let found = nodes.find(|(_, node)| {
        (node.element_data()).is_some_and(|element| is_control(&element.name.local))
    });
    found.expect("a control").0
}

/// The size of the part `name`, when there is one
fn part(doc: &BaseDocument, name: &str) -> Option<(f32, f32)> {
    let mut nodes = doc.tree().iter();
    let part = nodes.find(|(_, node)| node.attr(local_name!("part")) == Some(name))?;
    let size = part.1.final_layout().size;
    Some((size.width, size.height))
}

#[test]
fn a_slider_has_the_boxes_the_page_styles() {
    let slider = "<input type=range style='appearance: none; width: 200px; margin: 0'>";
    let mut doc = page(THUMB, slider);
    doc.resolve(0.0);
    let id = control(&doc);
    doc.set_range_fraction(id, 0.2);
    doc.resolve(0.0);
    let boxes = doc.slider(id).expect("parts");
    // the thumb is moved in 200 - 2 * (2 + 3) px, of which it takes 20
    assert_eq!(boxes.track, Rect::new(5.0, 2.0, 195.0, 18.0));
    assert_eq!(boxes.thumb, Rect::new(39.0, -3.0, 59.0, 27.0));
    let size = doc.get_node(id).unwrap().final_layout().size;
    assert_eq!((size.width, size.height), (200.0, 20.0));

    let mut doc = page(THUMB, &format!("<div dir=rtl>{slider}</div>"));
    doc.resolve(0.0);
    let id = control(&doc);
    doc.set_range_fraction(id, 0.2);
    doc.resolve(0.0);
    let boxes = doc.slider(id).expect("parts");
    assert_eq!(boxes.thumb, Rect::new(141.0, -3.0, 161.0, 27.0));
}

#[test]
fn a_native_slider_keeps_the_thumb_of_the_theme() {
    let mut doc = page(THUMB, "<input type=range style='width: 200px; margin: 0'>");
    doc.resolve(0.0);
    let id = control(&doc);
    assert_eq!(part(&doc, super::THUMB), Some((16.0, 16.0)));
    doc.mutate()
        .set_attribute(id, qual_name!("style"), "appearance: none; margin: 0");
    doc.resolve(0.0);
    assert_eq!(part(&doc, super::THUMB), Some((20.0, 30.0)));
    doc.mutate().clear_attribute(id, qual_name!("style"));
    doc.resolve(0.0);
    assert_eq!(part(&doc, super::THUMB), Some((16.0, 16.0)));
}

#[test]
fn a_control_nobody_styles_has_no_tree() {
    for control_html in [
        "<input type=range>",
        "<progress value=.5></progress>",
        "<meter value=.5></meter>",
        "<input type=text style='appearance: none'>",
    ] {
        let mut doc = page("div { color: red }", control_html);
        doc.resolve(0.0);
        let id = control(&doc);
        assert!(!doc.get_node(id).unwrap().shows_parts(), "{control_html}");
        assert!(doc.slider(id).is_none());
    }
}

#[test]
fn a_sheet_that_comes_later_styles_the_controls_there_are() {
    let mut doc = page("", "<input type=range style='appearance: auto'><p>");
    doc.resolve(0.0);
    let id = control(&doc);
    assert!(doc.slider(id).is_none());
    doc.set_constructed_sheet(1, THUMB, "", false, None);
    doc.set_adopted_sheets(None, &[1]);
    doc.resolve(0.0);
    assert!(doc.slider(id).is_some());
}

#[test]
fn another_type_takes_the_slider_away_and_brings_it_back() {
    let mut doc = page(THUMB, "<input type=range>");
    doc.resolve(0.0);
    let id = control(&doc);
    assert!(part(&doc, super::THUMB).is_some());
    doc.mutate().set_attribute(id, qual_name!("type"), "text");
    doc.resolve(0.0);
    assert!(part(&doc, super::THUMB).is_none());
    assert!(!doc.get_node(id).unwrap().shows_parts());
    doc.mutate().set_attribute(id, qual_name!("type"), "range");
    doc.resolve(0.0);
    assert!(part(&doc, super::THUMB).is_some());
}

#[test]
fn progress_and_meter_fill_their_bars() {
    let css = "progress, meter { appearance: none; display: block; width: 200px; height: 10px }";
    let mut doc = page(css, "<progress value=30 max=120></progress>");
    doc.resolve(0.0);
    let id = control(&doc);
    assert_eq!(part(&doc, super::PROGRESS_BAR), Some((200.0, 10.0)));
    assert_eq!(part(&doc, super::PROGRESS_VALUE), Some((50.0, 10.0)));
    doc.mutate().set_attribute(id, qual_name!("value"), "60");
    doc.resolve(0.0);
    assert_eq!(part(&doc, super::PROGRESS_VALUE), Some((100.0, 10.0)));
    doc.mutate().clear_attribute(id, qual_name!("value"));
    doc.resolve(0.0);
    assert_eq!(part(&doc, super::PROGRESS_VALUE), Some((0.0, 10.0)));

    let meter = "<meter min=0 max=100 low=30 high=60 optimum=80 value=80></meter>";
    let mut doc = page(css, meter);
    doc.resolve(0.0);
    let id = control(&doc);
    for (value, name) in [
        ("80", "optimum"),
        ("50", "suboptimum"),
        ("20", "even-less-good"),
    ] {
        doc.mutate().set_attribute(id, qual_name!("value"), value);
        doc.resolve(0.0);
        let name = format!("::-webkit-meter-{name}-value");
        let width = value.parse::<f32>().unwrap() * 2.0;
        assert_eq!(part(&doc, &name).map(|size| size.0), Some(width), "{name}");
    }
}

#[test]
fn a_background_or_border_of_the_page_makes_a_gauge_an_ordinary_box() {
    let css = "meter, progress { background: none; border: 0 }
        .native { background: revert; border: revert }";
    for tag in ["meter", "progress"] {
        let mut doc = page(css, &format!("<{tag} value=.5></{tag}>"));
        doc.resolve(0.0);
        let id = control(&doc);
        let is_native = |doc: &BaseDocument| doc.get_node(id).unwrap().has_native_appearance();
        assert!(!is_native(&doc), "{tag}");
        let part = if tag == "meter" {
            super::METER_BAR
        } else {
            super::PROGRESS_BAR
        };
        assert!(self::part(&doc, part).is_some(), "{tag}");
        doc.mutate()
            .set_attribute(id, qual_name!("class"), "native");
        doc.resolve(0.0);
        assert!(is_native(&doc), "{tag}");
    }
}

#[test]
fn a_control_that_goes_takes_its_parts_along() {
    let mut doc = page(THUMB, "<input type=range>");
    doc.resolve(0.0);
    let id = control(&doc);
    doc.set_range_fraction(id, 0.75);
    doc.mutate().remove_and_drop_node(id);
    doc.resolve(0.0);
    assert!(part(&doc, super::THUMB).is_none());
}
