use crate::BaseDocument;
use crate::test_html::load;

/// Where the items of the lanes with `style` are and how large, `width x height @ x,y` from the lanes'
/// border box, and the size of the lanes. There is room for 400px
fn lanes(style: &str, items: &[&str]) -> (Vec<String>, String) {
    let doc = page(style, items);
    let of = |selector: &str| {
        let ids = doc.query_selector_all(selector).unwrap();
        ids.into_iter().map(|id| {
            let layout = doc.nodes[id].final_layout();
            let (size, at) = (layout.size, layout.location);
            (
                format!("{}x{}", size.width, size.height),
                format!("{},{}", at.x, at.y),
            )
        })
    };
    let items = of("i").map(|(size, at)| format!("{size} @ {at}")).collect();
    (items, of("#box").next().unwrap().0)
}

fn page(style: &str, items: &[&str]) -> BaseDocument {
    let items = items.iter().map(|style| format!("<i style='{style}'></i>"));
    let html = format!(
        "<body style='margin:0;width:400px'><div id=box style='display:grid-lanes;{style}'>{}</div>",
        items.collect::<String>()
    );
    let mut doc = load(&html, Default::default());
    doc.resolve(0.0);
    doc
}

#[test]
fn items_go_to_the_shortest_lane() {
    let items = ["height:50px", "height:20px", "height:30px", "height:10px"];
    let (at, size) = lanes("grid-template-columns:1fr 1fr;gap:10px;width:110px", &items);
    assert_eq!(
        at,
        [
            "50x50 @ 0,0",
            "50x20 @ 60,0",
            "50x30 @ 60,30",
            "50x10 @ 0,60"
        ]
    );
    assert_eq!(size, "110x70");

    let items = ["width:50px", "width:20px", "width:30px"];
    let (at, _) = lanes("grid-template-rows:20px 30px", &items);
    assert_eq!(at, ["50x20 @ 0,0", "20x30 @ 0,20", "30x30 @ 20,20"]);
}

#[test]
fn lanes_as_high_within_an_em_are_as_good() {
    let items = ["height:20px", "height:10px", "height:10px"];
    let columns = "grid-template-columns:50px 50px;width:100px";
    let (at, _) = lanes(&format!("{columns};font-size:10px"), &items);
    assert_eq!(at[2], "50x10 @ 0,20");
    let (at, _) = lanes(&format!("{columns};font-size:9px"), &items);
    assert_eq!(at[2], "50x10 @ 50,10");
    let (at, _) = lanes(&format!("{columns};fit-tolerance:0"), &items);
    assert_eq!(at[2], "50x10 @ 50,10");
    let (at, _) = lanes(&format!("{columns};fit-tolerance:infinite"), &items);
    assert_eq!(at[2], "50x10 @ 0,20");
}

#[test]
fn holes_are_filled_when_it_says_dense() {
    let items = [
        "height:10px",
        "height:40px",
        "height:10px;grid-column:span 2",
        "height:20px",
    ];
    let columns = "grid-template-columns:50px 50px;width:100px;fit-tolerance:0";
    let (at, _) = lanes(columns, &items);
    assert_eq!(at[3], "50x20 @ 0,50");
    let (at, _) = lanes(&format!("{columns};grid-lanes-pack:dense"), &items);
    assert_eq!(at[3], "50x20 @ 0,10");
    let (at, _) = lanes(&format!("{columns};grid-auto-flow:dense"), &items);
    assert_eq!(at[3], "50x20 @ 0,50");
}

#[test]
fn the_tracks_of_lanes_are_told() {
    let doc = page(
        "grid-template-columns:1fr 40px;width:100px",
        &["height:5px"],
    );
    let id = doc.query_selector("#box").unwrap().unwrap();
    assert_eq!(
        doc.resolved_style_value(id, "grid-template-columns"),
        "60px 40px"
    );
    assert_eq!(doc.resolved_style_value(id, "grid-template-rows"), "none");
}

#[test]
fn lanes_that_fill_the_other_way_start_at_the_end() {
    let items = [
        "height:20px",
        "height:30px",
        "height:10px;margin-bottom:5px",
    ];
    let columns = "grid-template-columns:50px 50px;width:100px;fit-tolerance:0;gap:0 10px";
    let columns = format!("{columns};row-gap:10px;column-gap:0;height:100px");
    let (at, _) = lanes(
        &format!("{columns};grid-lanes-direction:column fill-reverse"),
        &items,
    );
    assert_eq!(at, ["50x20 @ 0,80", "50x30 @ 50,70", "50x10 @ 0,55"]);
    let both = "grid-lanes-direction:column fill-reverse track-reverse";
    let (at, _) = lanes(&format!("{columns};{both}"), &items);
    assert_eq!(at, ["50x20 @ 50,80", "50x30 @ 0,70", "50x10 @ 50,55"]);
    let start = "align-content:start";
    let (at, _) = lanes(&format!("{columns};{both};{start}"), &items);
    assert_eq!(at, ["50x20 @ 50,25", "50x30 @ 0,15", "50x10 @ 50,0"]);
}

#[test]
fn tracks_that_go_the_other_way_stay_where_they_are_unless_they_are_too_wide() {
    let items = ["height:20px;width:30px", "height:20px", "height:20px"];
    let direction = "grid-lanes-direction:column track-reverse";
    let (at, _) = lanes(
        &format!("grid-template-columns:40px 40px;{direction}"),
        &items[..2],
    );
    assert_eq!(at, ["30x20 @ 40,0", "40x20 @ 0,0"]);
    let wide = format!("grid-template-columns:repeat(3,40px);width:100px;{direction}");
    let (at, _) = lanes(&wide, &items);
    assert_eq!(at, ["30x20 @ 80,0", "40x20 @ 40,0", "40x20 @ 0,0"]);
    let wide = format!("{wide};overflow:auto");
    let (at, _) = lanes(&wide, &items);
    assert_eq!(at, ["30x20 @ 60,0", "40x20 @ 20,0", "40x20 @ -20,0"]);
    let (at, _) = lanes(&format!("{wide};justify-content:start"), &items);
    assert_eq!(at, ["30x20 @ 80,0", "40x20 @ 40,0", "40x20 @ 0,0"]);
}

#[test]
fn lines_stay_where_they_are_in_tracks_that_go_the_other_way() {
    let direction = "grid-lanes-direction:column track-reverse;fit-tolerance:0";
    let columns = "grid-template-columns:[a] 10px [b-start] 20px [b-end] 30px [c]";
    let columns = format!("{columns};{direction}");
    let at = |place: &str| {
        let place = format!("height:5px;grid-column:{place}");
        lanes(&columns, &[place.as_str()]).0.remove(0)
    };
    assert_eq!(at("auto"), "30x5 @ 30,0");
    assert_eq!(at("1"), "10x5 @ 0,0");
    assert_eq!(at("-2"), "30x5 @ 30,0");
    assert_eq!(at("2 / span 2"), "50x5 @ 10,0");
    assert_eq!(at("span 2 / 3"), "30x5 @ 0,0");
    assert_eq!(at("b"), "20x5 @ 10,0");
    assert_eq!(at("b-start / c"), "50x5 @ 10,0");
    assert_eq!(at("a / b-end"), "30x5 @ 0,0");
    assert_eq!(at("span 2"), "50x5 @ 10,0");

    let doc = page(&columns, &["height:5px"]);
    let id = doc.query_selector("#box").unwrap().unwrap();
    let told = doc.resolved_style_value(id, "grid-template-columns");
    assert_eq!(told, "[a] 10px [b-start] 20px [b-end] 30px [c]");

    let areas = r#"grid-template-areas:"x y y";grid-template-columns:10px 20px 30px"#;
    let (at, _) = lanes(
        &format!("{areas};{direction}"),
        &["height:5px;grid-column:y"],
    );
    assert_eq!(at, ["50x5 @ 10,0"]);
}

#[test]
fn boxes_out_of_the_flow_of_reversed_lanes_are_at_their_ends() {
    let columns = "position:relative;width:100px;grid-template-columns:30px 30px";
    let boxes = ["auto", "2", "2 / 3", "auto / 2", "2;justify-self:start"]
        .map(|place| format!("position:absolute;width:10px;height:10px;top:0;grid-column:{place}"));
    let boxes: Vec<_> = boxes.iter().map(String::as_str).collect();
    let (at, _) = lanes(
        &format!("{columns};grid-lanes-direction:column track-reverse"),
        &boxes,
    );
    let at = at.iter().map(|at| at.split(" @ ").nth(1).unwrap());
    assert_eq!(
        at.collect::<Vec<_>>(),
        ["90,0", "90,0", "50,0", "20,0", "30,0"]
    );

    let filled = format!("{columns};height:50px;grid-lanes-direction:column fill-reverse");
    let (at, _) = lanes(
        &filled,
        &["position:absolute;width:10px;height:10px;grid-column:2"],
    );
    assert_eq!(at, ["10x10 @ 30,40"]);
}
