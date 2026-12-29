use std::sync::Arc;

use acss::TransitionPseudo as Pseudo;

use super::TransitionError;
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId, qual_name};

fn load(body: &str) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
        ..DocumentConfig::default()
    };
    let html = format!("<!doctype html><style>body {{ margin: 0 }}</style>{body}");
    let mut doc = crate::test_html::load(&html, config);
    doc.resolve(0.0);
    doc
}

fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
    doc.query_selector(&format!("#{id}")).unwrap().unwrap()
}

fn style(doc: &mut BaseDocument, id: &str, css: &str) {
    let node = by_id(doc, id);
    doc.mutate().set_attribute(node, qual_name!("style"), css);
}

fn names(doc: &BaseDocument) -> Vec<String> {
    let named = doc.named_elements().unwrap();
    named.iter().map(|named| named.name.to_string()).collect()
}

fn begin(doc: &mut BaseDocument) {
    let picture: Arc<[acde_scene::RenderCommand]> = Arc::new([]);
    let old = doc.named_elements().unwrap().into_iter();
    let old = old.map(|element| doc.captured(element, picture.clone()).unwrap());
    let old = old.collect();
    doc.begin_transition(old);
}

fn show(doc: &mut BaseDocument) -> Result<(), TransitionError> {
    doc.resolve(0.0);
    doc.show_transition()?;
    settle(doc, 0.0)
}

fn settle(doc: &mut BaseDocument, now: f64) -> Result<(), TransitionError> {
    doc.resolve(now);
    for _ in 0..3 {
        if !doc.follow_transition()? {
            return Ok(());
        }
        doc.resolve(now);
    }
    panic!("the transition does not settle");
}

fn part(doc: &BaseDocument, of: Pseudo, name: &str) -> NodeId {
    doc.transition_part(of, name).unwrap()
}

fn value(doc: &BaseDocument, of: Pseudo, name: &str, property: &str) -> String {
    doc.resolved_style_value(part(doc, of, name), property)
}

fn rect(doc: &BaseDocument, of: Pseudo, name: &str) -> [f64; 4] {
    let rect = doc.get_client_bounding_rect(part(doc, of, name)).unwrap();
    [rect.x, rect.y, rect.width, rect.height]
}

const BOX: &str = "<div id=a style='view-transition-name:a;width:100px;height:50px'></div>";

#[test]
fn what_has_a_name_and_a_box_is_captured_in_paint_order() {
    let doc = load(
        "<style>div { height: 9px }</style>
         <div style='view-transition-name:last;position:relative;z-index:2'></div>
         <div style='view-transition-name:none'></div>
         <div style='view-transition-name:first;view-transition-class:x y'>
           <div style='view-transition-name:inside'></div></div>
         <div style='view-transition-name:under;position:relative;z-index:-1'></div>
         <div style='view-transition-name:gone;display:none'></div>
         <div style='view-transition-name:contents;display:contents'></div>
         <div style='content-visibility:hidden'><div style='view-transition-name:hidden'></div></div>",
    );
    assert_eq!(names(&doc), ["root", "under", "first", "inside", "last"]);
    let named = doc.named_elements().unwrap();
    assert_eq!(named[2].classes, ["x".into(), "y".into()]);
}

#[test]
fn two_of_a_name_are_refused() {
    let doc = load(&format!("{BOX}<p style='view-transition-name:a'></p>"));
    let error = doc.named_elements().unwrap_err();
    assert_eq!(error, TransitionError::Duplicate("a".into()));
}

#[test]
fn each_element_can_have_a_name_of_its_own() {
    let doc = load("<style>p { view-transition-name: match-element }</style><p>a</p><p>b</p>");
    let names = names(&doc);
    assert_eq!(names.len(), 3);
    assert!(names[1].starts_with("-ua-match-element-") && names[1] != names[2]);
}

#[test]
fn a_group_goes_from_where_its_element_was_to_where_it_is() {
    let mut doc = load(BOX);
    begin(&mut doc);
    let new = "view-transition-name:a;width:200px;height:80px;margin:20px 0 0 40px";
    style(&mut doc, "a", new);
    show(&mut doc).unwrap();
    assert_eq!(rect(&doc, Pseudo::Root, ""), [0.0, 0.0, 400.0, 300.0]);
    assert_eq!(value(&doc, Pseudo::Group, "a", "width"), "100px");
    let transform = |doc: &BaseDocument| value(doc, Pseudo::Group, "a", "transform");
    assert_eq!(transform(&doc), "matrix(1, 0, 0, 1, 0, 0)");
    assert_eq!(value(&doc, Pseudo::Old, "a", "opacity"), "1");
    assert_eq!(value(&doc, Pseudo::New, "a", "opacity"), "0");
    assert_eq!(
        value(&doc, Pseudo::New, "a", "mix-blend-mode"),
        "plus-lighter"
    );
    settle(&mut doc, 10.0).unwrap();
    assert_eq!(value(&doc, Pseudo::Group, "a", "width"), "200px");
    assert_eq!(transform(&doc), "matrix(1, 0, 0, 1, 40, 20)");
    assert_eq!(value(&doc, Pseudo::Old, "a", "opacity"), "0");
    // both as wide as the group, each as high as its own picture makes it
    assert_eq!(rect(&doc, Pseudo::Old, "a")[2..], [200.0, 100.0]);
    assert_eq!(rect(&doc, Pseudo::New, "a")[2..], [200.0, 80.0]);
}

#[test]
fn what_is_only_there_before_or_after_has_one_picture() {
    let gone = "<div id=b style='view-transition-name:b;width:30px;height:10px'></div>";
    let mut doc = load(&format!("{BOX}{gone}"));
    begin(&mut doc);
    style(
        &mut doc,
        "a",
        "view-transition-name:c;width:60px;height:50px",
    );
    style(&mut doc, "b", "display:none");
    show(&mut doc).unwrap();
    assert_eq!(doc.transition_part(Pseudo::New, "a"), None);
    assert_eq!(doc.transition_part(Pseudo::Old, "c"), None);
    assert_eq!(rect(&doc, Pseudo::Group, "b")[2..], [30.0, 10.0]);
    assert_eq!(rect(&doc, Pseudo::Group, "c")[2..], [60.0, 50.0]);
    assert_eq!(value(&doc, Pseudo::Group, "b", "animation-name"), "none");
    assert_eq!(value(&doc, Pseudo::ImagePair, "b", "isolation"), "auto");
    let fade = "-ua-view-transition-fade-out";
    assert_eq!(value(&doc, Pseudo::Old, "b", "animation-name"), fade);
    assert_eq!(
        value(&doc, Pseudo::ImagePair, "root", "isolation"),
        "isolate"
    );
}

#[test]
fn a_group_follows_its_element_with_its_transforms() {
    let mut doc = load(BOX);
    begin(&mut doc);
    show(&mut doc).unwrap();
    style(
        &mut doc,
        "a",
        "view-transition-name:a;width:100px;height:50px;transform:translate(30px,0) scale(2)",
    );
    settle(&mut doc, 10.0).unwrap();
    assert_eq!(
        value(&doc, Pseudo::Group, "a", "transform"),
        "matrix(2, 0, 0, 2, 30, 0)"
    );
    assert_eq!(value(&doc, Pseudo::Group, "a", "width"), "100px");
}

/// The answers of Chrome 159
#[test]
fn groups_go_into_the_group_that_holds_them_and_lie_on_whole_pixels() {
    let mut doc = load(
        "<style>#outer { view-transition-name: outer; view-transition-group: contain; position: absolute; left: 20.4px; top: 10.6px; border: 3px solid; width: 100px; height: 50px }
         .in { height: 10px } #deep { transform: perspective(200px) rotateY(20deg); width: 50px }</style>
         <div id=outer><div class=in style='view-transition-name: first'></div>
         <div class=in style='view-transition-name: named; view-transition-group: outer'></div>
         <div class=in style='view-transition-name: lost; view-transition-group: nobody'></div>
         <div class=in id=deep style='view-transition-name: deep'></div></div>",
    );
    begin(&mut doc);
    show(&mut doc).unwrap();
    let of = |name| value(&doc, Pseudo::Group, name, "transform");
    assert_eq!(of("outer"), "matrix(1, 0, 0, 1, 20, 11)");
    assert_eq!(of("first"), "matrix(1, 0, 0, 1, 0, 0)");
    assert_eq!(of("named"), "matrix(1, 0, 0, 1, 0, 10)");
    assert_eq!(of("lost"), "matrix(1, 0, 0, 1, 23, 34)");
    let deep = of("deep");
    assert!(deep.starts_with("matrix3d(0.9"), "{deep}");
    let children = part(&doc, Pseudo::GroupChildren, "outer");
    assert_eq!(
        doc.nodes[children].parent,
        Some(part(&doc, Pseudo::Group, "outer"))
    );
    assert_eq!(
        doc.nodes[part(&doc, Pseudo::Group, "first")].parent,
        Some(children)
    );
    assert_eq!(
        value(&doc, Pseudo::GroupChildren, "outer", "border-left-width"),
        "3px"
    );
    assert!(
        doc.transition_part(Pseudo::GroupChildren, "first")
            .is_none()
    );
}

#[test]
fn groups_that_would_be_in_each_other_are_not() {
    let name = |id: &str, name: &str| {
        format!(
            "<div id={id} style='view-transition-name:{name};view-transition-group:contain;height:9px'>"
        )
    };
    let mut doc = load(&format!(
        "{}{}</div></div>",
        name("a", "one"),
        name("b", "two")
    ));
    begin(&mut doc);
    style(
        &mut doc,
        "a",
        "view-transition-name:two;view-transition-group:contain",
    );
    style(
        &mut doc,
        "b",
        "view-transition-name:one;view-transition-group:contain",
    );
    show(&mut doc).unwrap();
    let within = |name| doc.nodes[part(&doc, Pseudo::Group, name)].parent.unwrap();
    assert_eq!(within("one"), part(&doc, Pseudo::GroupChildren, "two"));
    assert_eq!(within("two"), part(&doc, Pseudo::Root, ""));
}

#[test]
fn some_types_are_there_and_match_nothing() {
    let mut doc = load(&format!(
        "<style>html:active-view-transition-type(None, back) #a {{ color: red }}</style>{BOX}"
    ));
    let red = "rgb(255, 0, 0)";
    for (types, is_red) in [(["none", "-UA-x"], false), (["back", "none"], true)] {
        begin(&mut doc);
        doc.set_transition_types(Some(&types.map(String::from)));
        show(&mut doc).unwrap();
        assert_eq!(
            doc.resolved_style_value(by_id(&doc, "a"), "color") == red,
            is_red
        );
        doc.end_transition();
    }
}

#[test]
fn an_element_that_goes_ends_it_and_so_does_another_viewport() {
    let mut doc = load(BOX);
    begin(&mut doc);
    show(&mut doc).unwrap();
    // without its name it is still in the transition
    style(&mut doc, "a", "width:100px;height:50px");
    settle(&mut doc, 0.0).unwrap();
    style(&mut doc, "a", "display:none");
    doc.resolve(0.0);
    let error = doc.follow_transition().unwrap_err();
    assert_eq!(error, TransitionError::NotRendered);
    doc.end_transition();
    begin(&mut doc);
    doc.set_viewport(Viewport::new(300, 300, 1.0, ColorScheme::Light));
    assert_eq!(show(&mut doc), Err(TransitionError::Resized));
}

#[test]
fn a_page_styles_the_parts_and_has_its_own_nodes_back() {
    let mut doc = load(&format!(
        "<style>::view-transition-group(a) {{ animation-duration: 2s }}
         ::view-transition-old(*) {{ animation: none; opacity: 0.5 }}
         ::view-transition-group(.x) {{ color: red }}
         html:active-view-transition-type(back) #a {{ color: blue }}</style>{BOX}"
    ));
    let root = doc.root_element().id;
    let children = doc.nodes[root].children.clone();
    begin(&mut doc);
    doc.set_transition_types(Some(&["back".into()]));
    let named = "view-transition-name:a;view-transition-class:x;width:100px;height:50px";
    style(&mut doc, "a", named);
    show(&mut doc).unwrap();
    let blue = "rgb(0, 0, 255)";
    assert_eq!(doc.resolved_style_value(by_id(&doc, "a"), "color"), blue);
    assert_eq!(value(&doc, Pseudo::New, "a", "animation-duration"), "2s");
    assert_eq!(value(&doc, Pseudo::Old, "a", "opacity"), "0.5");
    assert_eq!(value(&doc, Pseudo::Group, "a", "color"), "rgb(255, 0, 0)");
    assert_eq!(*doc.nodes[root].dom_children(), children);
    // the page can change around it
    let body = doc.nodes[by_id(&doc, "a")].dom_parent().unwrap();
    let new = doc.mutate().create_element(qual_name!("p", html), vec![]);
    doc.mutate().append_children(root, &[new]);
    settle(&mut doc, 0.0).unwrap();
    doc.mutate().remove_and_drop_node(body);
    doc.resolve(0.0);
    let nodes = doc.nodes.iter().count();
    doc.end_transition();
    doc.set_transition_types(None);
    doc.resolve(0.0);
    assert!(doc.nodes.iter().count() < nodes);
    assert_eq!(doc.nodes[root].children.to_vec(), [children[0], new]);
    assert!(doc.nodes[root].shadow_root().is_none());
}

#[test]
fn it_is_above_the_top_layer() {
    let mut doc = load(&format!(
        "{BOX}<div id=top popover style='inset:0;width:300px;height:300px'></div>"
    ));
    let top = by_id(&doc, "top");
    begin(&mut doc);
    show(&mut doc).unwrap();
    doc.change_state(top, |node| {
        let states = &mut node.element_data_mut().unwrap().element_state;
        states.insert(crate::ElementState::POPOVER_OPEN);
    });
    settle(&mut doc, 0.0).unwrap();
    let hit = doc.element_from_point(5.0, 5.0).unwrap();
    assert_eq!(
        doc.part_of(hit).map(|(host, _)| host),
        Some(doc.root_element().id)
    );
    // what is let through it is not what it shows
    let css = "::view-transition { pointer-events: none }";
    doc.set_constructed_sheet(1, css, "", false, None);
    doc.set_adopted_sheets(None, &[1]);
    settle(&mut doc, 0.0).unwrap();
    let root = doc.root_element().id;
    assert_eq!(doc.element_from_point(200.0, 100.0), Some(root));
    doc.end_transition();
    doc.resolve(0.0);
    assert_eq!(doc.element_from_point(200.0, 100.0), Some(top));
}
