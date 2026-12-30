use crate::BaseDocument;
use crate::test_html::load;

/// A page with `body`, whose elements `u` are blocks, `b` subgrids of both axes and `i` items. There is room
/// for 400px
fn page(body: &str) -> BaseDocument {
    let style = "body{margin:0;width:400px} u{display:grid} i{display:block} \
                 b{display:grid;grid-template:subgrid/subgrid}";
    let html = format!("<style>{style}</style><body>{body}");
    let mut doc = load(&html, Default::default());
    doc.resolve(0.0);
    doc
}

/// `width x height @ x,y` of what `selector` matches, from the box around it
fn places(body: &str, selector: &str) -> Vec<String> {
    let doc = page(body);
    let ids = doc.query_selector_all(selector).unwrap();
    let places = ids.into_iter().map(|id| {
        let layout = doc.nodes[id].final_layout();
        let (size, at) = (layout.size, layout.location);
        format!("{}x{} @ {},{}", size.width, size.height, at.x, at.y)
    });
    places.collect()
}

#[test]
fn a_subgrid_has_the_tracks_it_spans() {
    let items = "<i></i><i></i><i style='height:5px'></i>";
    let body = format!(
        "<u style='grid:10px 20px 30px/40px 50px 60px;gap:4px'>\
         <b style='grid-area:2/2/4/4'>{items}</b></u>"
    );
    assert_eq!(places(&body, "b"), ["114x54 @ 44,14"]);
    assert_eq!(
        places(&body, "i"),
        ["50x20 @ 0,0", "60x20 @ 54,0", "50x5 @ 0,24"]
    );
}

#[test]
fn a_subgrid_s_items_size_the_tracks_of_the_grid_around_it() {
    let body = "<u style='grid-template-columns:auto auto auto;width:max-content'>\
                <i style='width:10px;height:3px'></i>\
                <b style='grid-column:span 2;padding:1px 2px 3px 4px;margin:5px;border:1px solid'>\
                <i style='width:30px;height:7px'></i><i style='width:50px;height:9px'></i></b></u>";
    assert_eq!(places(body, "u"), ["108x25 @ 0,0"]);
    assert_eq!(places(body, "b"), ["88x15 @ 15,5"]);
    assert_eq!(places(body, "b i"), ["30x7 @ 5,2", "50x9 @ 35,2"]);
}

#[test]
fn rows_of_cards_are_level() {
    let card = |heights: [u32; 2]| {
        let items = heights.map(|height| format!("<i style='height:{height}px'></i>"));
        format!(
            "<b style='grid-row:span 2;grid-template-columns:none'>{}</b>",
            items.concat()
        )
    };
    let body = format!(
        "<u style='grid-template-columns:1fr 1fr;gap:10px'>{}{}</u>",
        card([10, 40]),
        card([30, 20])
    );
    assert_eq!(places(&body, "b"), ["195x80 @ 0,0", "195x80 @ 205,0"]);
    assert_eq!(
        places(&body, "i"),
        [
            "195x10 @ 0,0",
            "195x40 @ 0,40",
            "195x30 @ 0,0",
            "195x20 @ 0,40"
        ]
    );
}

#[test]
fn other_gaps_keep_the_tracks_level() {
    let items = "<i></i><i></i><i></i>";
    let body = format!(
        "<u style='grid:20px/100px 100px 100px;gap:20px'>\
         <b style='grid-column:1/4;gap:10px'>{items}</b></u>"
    );
    assert_eq!(
        places(&body, "i"),
        ["105x20 @ 0,0", "110x20 @ 115,0", "105x20 @ 235,0"]
    );
    let body = body.replace("gap:10px", "gap:40px");
    assert_eq!(
        places(&body, "i"),
        ["90x20 @ 0,0", "80x20 @ 130,0", "90x20 @ 250,0"]
    );
}

#[test]
fn a_subgrid_in_a_subgrid_has_the_tracks_of_the_outermost() {
    let body = "<u style='grid-template-columns:repeat(4,auto);width:max-content'>\
                <b style='grid-column:1/5;padding-left:3px'><b style='grid-column:2/5;padding-left:2px'>\
                <i style='width:20px;height:1px'></i><i style='width:30px'></i><i style='width:40px'></i>\
                </b></b><i style='width:9px'></i></u>";
    assert_eq!(places(body, "u"), ["101x1 @ 0,0"]);
    assert_eq!(places(body, "b"), ["101x1 @ 0,0", "92x1 @ 9,0"]);
    assert_eq!(
        places(body, "b i"),
        ["20x1 @ 2,0", "30x1 @ 22,0", "40x1 @ 52,0"]
    );
}

#[test]
fn a_subgrid_from_the_right_has_them_from_the_right() {
    let body = "<u style='grid:10px/10px 20px 30px;width:60px'>\
                <b style='grid-column:1/4;direction:rtl'><i></i><i></i></b></u>";
    assert_eq!(places(body, "i"), ["30x10 @ 30,0", "20x10 @ 10,0"]);
    let body = "<u style='grid:10px/auto auto auto;width:max-content'>\
                <b style='grid-column:1/4;direction:rtl;padding-left:5px'>\
                <i style='width:10px'></i><i style='width:20px'></i><i style='width:30px'></i></b></u>";
    assert_eq!(
        places(body, "i"),
        ["10x10 @ 55,0", "20x10 @ 35,0", "30x10 @ 5,0"]
    );
}

#[test]
fn the_lines_of_a_subgrid_have_the_names_of_those_around_and_its_own() {
    let body = "<u style='grid-template-areas:\"a b b\";grid-template-columns:[x] 10px [y] 20px [z] 30px'>\
                <b style='grid-column:2/4;grid-template-columns:subgrid [p] [q] [r]'>\
                <i style='grid-column:z'></i><i style='grid-column:q/r'></i>\
                <i style='grid-column:b'></i><i style='grid-column:-2'></i></b></u>";
    assert_eq!(
        places(body, "i")
            .iter()
            .map(|place| &place[..2])
            .collect::<Vec<_>>(),
        ["30", "30", "50", "30"]
    );
}

#[test]
fn a_subgrid_spans_as_many_tracks_as_it_names_lines() {
    let body = "<u style='grid:10px/repeat(4,10px)'>\
                <b style='grid-template-columns:subgrid [] [] [a]'></b>\
                <b style='grid-template-columns:subgrid repeat(2,[a])'></b>\
                <b style='grid-row:2;grid-template-columns:subgrid'></b></u>";
    assert_eq!(
        places(body, "b"),
        ["20x10 @ 0,0", "10x10 @ 20,0", "10x0 @ 0,10"]
    );
}

#[test]
fn what_goes_past_a_subgrid_is_in_its_last_track() {
    let body = "<u style='grid:10px/10px 20px 30px'><b style='grid-column:1/3'>\
                <i style='grid-column:2/9'></i><i style='grid-column:5'></i></b></u>";
    let columns = places(body, "i");
    assert!(
        columns.iter().all(|place| place.starts_with("20x")),
        "{columns:?}"
    );
}

#[test]
fn items_of_two_subgrids_in_a_row_are_level_by_their_baselines() {
    let item = |top: u32| {
        format!(
            "<b style='grid-template-columns:none'><i style='padding-top:{top}px;font-size:10px'>x</i></b>"
        )
    };
    let body = format!(
        "<style>i{{align-self:baseline}}</style><u style='grid-template-columns:1fr 1fr'>{}{}</u>",
        item(5),
        item(20)
    );
    let places = places(&body, "i");
    let tops = places.iter().map(|place| place.rsplit(',').next().unwrap());
    assert_eq!(tops.collect::<Vec<_>>(), ["15", "0"]);
}

#[test]
fn a_subgrid_has_no_size_of_its_own_along_its_tracks() {
    let body = "<u style='grid:auto/50px 60px'>\
                <b style='grid-column:1/3;grid-template-rows:none;width:10px;max-width:5px;justify-self:end'>\
                <i style='height:10px'></i></b></u>";
    assert_eq!(places(body, "b"), ["110x10 @ 0,0"]);
}

#[test]
fn a_subgrid_has_columns_of_its_own_beside_the_rows_of_others() {
    let body = "<u style='grid-template-columns:100px 1fr'><i style='width:20px;height:50px'></i>\
                <b style='grid-area:1/2;grid-template-columns:repeat(auto-fill,140px)'>\
                <i style='height:60px'></i><i></i></b></u>";
    assert_eq!(places(body, "u"), ["400x60 @ 0,0"]);
    assert_eq!(places(body, "b i"), ["140x60 @ 0,0", "140x60 @ 140,0"]);
}

#[test]
#[cfg(feature = "writing-mode")]
fn a_subgrid_whose_text_runs_down_has_the_tracks_the_other_way() {
    let body = "<u style='grid:10px 20px 30px/40px 50px;gap:0'>\
                <b style='grid-area:1/1/4/3;writing-mode:vertical-lr'>\
                <i></i><i></i><i></i><i></i></b></u>";
    assert_eq!(
        places(body, "b i"),
        [
            "40x10 @ 0,0",
            "40x20 @ 0,10",
            "40x30 @ 0,30",
            "50x10 @ 40,0"
        ]
    );
}

#[test]
fn an_edge_without_items_still_has_room_for_its_border() {
    let body = "<u style='grid-template-columns:auto auto;width:max-content'>\
                <b style='grid-column:span 2;border-left:9px solid'>\
                <i style='grid-column:2;width:20px;height:3px'></i></b></u>";
    assert_eq!(places(body, "b"), ["29x3 @ 0,0"]);
    assert_eq!(places(body, "b i"), ["20x3 @ 9,0"]);
}

#[test]
fn a_track_smaller_than_the_half_gap_is_less_than_nothing() {
    let body = "<u style='grid:30px/0px 40px;gap:0'>\
                <b style='grid-column:span 2;column-gap:10px'><i></i><i></i></b></u>";
    assert_eq!(places(body, "b"), ["40x30 @ 0,0"]);
    assert_eq!(places(body, "b i"), ["0x30 @ 0,0", "35x30 @ 5,0"]);
}

#[test]
fn a_limit_by_content_waits_for_the_tracks() {
    let body = "<u style='grid-template-columns:100px 60px'>\
                <u style='grid-column:span 2;min-width:min-content;grid-template-columns:subgrid'>\
                <i style='height:4px'></i><i></i></u></u>";
    assert_eq!(places(body, "u u i"), ["100x4 @ 0,0", "60x4 @ 100,0"]);
}
