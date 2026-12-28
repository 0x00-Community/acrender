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

/// The box of the part `name` from the corner of its field
fn button(doc: &BaseDocument, name: &str) -> Option<(f32, f32, f32, f32)> {
    let mut nodes = doc.tree().iter();
    let (id, part) = nodes.find(|(_, node)| node.attr(local_name!("part")) == Some(name))?;
    let field = part.field_of_button()?.0.id;
    let at = |id: NodeId| doc.get_node(id).unwrap().absolute_position(0.0, 0.0);
    let size = part.final_layout().size;
    let (own, outer) = (at(id), at(field));
    Some((own.x - outer.x, own.y - outer.y, size.width, size.height))
}

const PLAIN: &str =
    "input { margin: 0; border: 0; padding: 0; width: 100px; font: 13px sans-serif }";

fn field(css: &str, html: &str) -> BaseDocument {
    let mut doc = page(&format!("{PLAIN} {css}"), html);
    doc.resolve(0.0);
    doc
}

#[test]
fn a_button_takes_room_from_the_text_of_its_field() {
    let doc = field("", "<input type=number value=1 style='height: 40px'>");
    let node = doc.get_node(control(&doc)).unwrap();
    let line = node.element_data().unwrap().text_input_data().unwrap();
    let line = line.line_height;
    let top = (40.0 - line) / 2.0;
    let near = |a: f32, b: f32| (a - b).abs() <= 0.51;
    let (x, y, width, height) = button(&doc, super::SPIN).unwrap();
    assert_eq!((x, width), (89.0, 11.0));
    assert!(near(y, top) && near(height, line), "{y} {height} {line}");
    assert_eq!(node.text_field_box(), (0.0, 89.0));

    let doc = field("", "<input type=search value=1 style='height: 40px'>");
    let node = doc.get_node(control(&doc)).unwrap();
    let (x, y, width, height) = button(&doc, super::CANCEL).unwrap();
    assert_eq!((x, width, height), (88.0, 9.0, 9.0));
    assert!(near(y, 15.5), "{y}");
    assert_eq!(node.text_field_box(), (0.0, 87.0));

    let doc = field("", "<input type=search value=1 dir=rtl>");
    let node = doc.get_node(control(&doc)).unwrap();
    assert_eq!(button(&doc, super::CANCEL).unwrap().0, 3.0);
    assert_eq!(node.text_field_box(), (13.0, 87.0));
}

#[test]
fn a_page_sizes_only_the_buttons_it_draws() {
    let sized = "{ width: 30px; height: 25px; margin: 0 }";
    let search = "<input type=search value=1>";
    let doc = field(
        &format!("input::-webkit-search-cancel-button {sized}"),
        search,
    );
    assert_eq!(part(&doc, super::CANCEL), Some((9.0, 9.0)));
    let own = "{ appearance: none; width: 30px; height: 25px; margin: 0 }";
    let doc = field(
        &format!("input::-webkit-search-cancel-button {own}"),
        search,
    );
    assert_eq!(part(&doc, super::CANCEL), Some((30.0, 25.0)));
    let node = doc.get_node(control(&doc)).unwrap();
    assert_eq!(node.final_layout().size.height, 25.0);
    assert_eq!(node.text_field_box(), (0.0, 70.0));
    // what pages write to have no spin button
    let none = "input::-webkit-inner-spin-button { -webkit-appearance: none; margin: 0 }";
    let doc = field(none, "<input type=number value=1>");
    let node = doc.get_node(control(&doc)).unwrap();
    assert_eq!(node.text_field_box(), (0.0, 100.0));
}

#[test]
fn a_field_has_the_button_of_its_type() {
    let mut doc = field("", "<input type=number value=1>");
    let id = control(&doc);
    for (input_type, spins, clears) in [
        ("search", false, true),
        ("text", false, false),
        ("range", false, false),
        ("NUMBER", true, false),
    ] {
        doc.mutate()
            .set_attribute(id, qual_name!("type"), input_type);
        doc.resolve(0.0);
        let has = |name: &str| part(&doc, name).is_some();
        let found = (has(super::SPIN), has(super::CANCEL));
        assert_eq!(found, (spins, clears), "{input_type}");
    }
}

/// Tells the document what its embedder knows of the field
fn changeable(doc: &mut BaseDocument) {
    use crate::ElementState as State;
    let field = control(doc);
    doc.change_state(field, |node| {
        let element = node.element_data_mut().unwrap();
        let has = |name| element.attr(name).is_some();
        let state = match (has(local_name!("disabled")), has(local_name!("readonly"))) {
            (true, _) => State::DISABLED,
            (_, true) => State::ENABLED,
            _ => State::ENABLED | State::READWRITE,
        };
        element.element_state.insert(state);
    });
}

#[test]
fn a_button_is_there_for_the_pointer_when_its_field_can_be_changed() {
    let at = |css: &str, html: &str, x: f32, y: f32| {
        let mut doc = field(css, html);
        changeable(&mut doc);
        doc.set_hover_to(5.0, 5.0);
        doc.resolve(0.0);
        doc.field_button_at(x, y).map(|(_, does)| does)
    };
    use super::FieldButton::{Clear, Down, Up};
    let number = "<input type=number value=1 style='height: 40px'>";
    assert_eq!(at("", number, 95.0, 16.0), Some(Up));
    assert_eq!(at("", number, 95.0, 24.0), Some(Down));
    assert_eq!(at("", number, 85.0, 24.0), None);
    for state in ["disabled", "readonly"] {
        let html = format!("<input type=number value=1 {state}>");
        assert_eq!(at("", &html, 95.0, 5.0), None, "{state}");
    }
    let search = "<input type=search value=1 style='height: 40px'>";
    assert_eq!(at("", search, 92.0, 20.0), Some(Clear));
    assert_eq!(at("", &search.replace("=1", ""), 92.0, 20.0), None);
}

#[test]
fn the_half_under_the_pointer_and_the_one_held_down_are_known() {
    use super::FieldButton::{Down, Up};
    let mut doc = field("", "<input type=number value=1 style='height: 40px'>");
    let id = control(&doc);
    changeable(&mut doc);
    doc.set_hover_to(5.0, 5.0);
    doc.resolve(0.0);
    let is_spin = |(_, node): &(NodeId, &crate::Node)| node.field_of_button().is_some();
    let spin = doc.tree().iter().find(is_spin).unwrap().0;
    assert_eq!(doc.field_button_state(spin), (None, None));
    doc.set_hover_to(95.0, 16.0);
    doc.hold_field_button(Some((id, Up)));
    assert_eq!(doc.field_button_state(spin), (Some(Up), Some(Up)));
    doc.set_hover_to(95.0, 24.0);
    assert_eq!(doc.field_button_state(spin), (Some(Down), Some(Up)));
    doc.hold_field_button(None);
    doc.clear_hover();
    assert_eq!(doc.field_button_state(spin), (None, None));
}
