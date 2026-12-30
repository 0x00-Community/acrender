use crate::test_html::load;

/// Where what `selector` matches starts, down or across (`axis` 0) from the box around it, in a page with
/// `body`, whose `b` are boxes with an inline block as large as their font in each line
fn starts(axis: usize, body: &str, selector: &str) -> Vec<f32> {
    let style = "body{margin:0;width:400px;line-height:0} \
                 b{display:block} i{display:inline-block;width:1em;height:1em} \
                 .g{display:grid;grid-auto-flow:column} .f{display:flex} .v{writing-mode:vertical-lr}";
    let body = body.replace("*", "<i></i>");
    let html = format!("<!doctype html><style>{style}</style><body>{body}");
    let mut doc = load(&html, Default::default());
    doc.resolve(0.0);
    let ids = doc.query_selector_all(selector).unwrap();
    let starts = ids.into_iter().map(|id| {
        let at = doc.nodes[id].final_layout().location;
        [at.x, at.y][axis]
    });
    starts.collect()
}

fn font(px: u32, content: &str) -> String {
    format!("<b style='font-size:{px}px'>{content}</b>")
}

#[test]
fn last_lines_are_level() {
    let items = [font(20, "*<br>*"), font(30, "*"), font(10, "*<br>*<br>*")].concat();
    for class in ["g", "f"] {
        let of = |style: &str| {
            let body = format!("<div class={class} style='{style}'>{items}</div>");
            starts(1, &body, "b")
        };
        assert_eq!(
            of("align-items:last baseline"),
            [0.0, 10.0, 10.0],
            "{class}"
        );
        assert_eq!(of("align-items:baseline"), [10.0, 0.0, 20.0], "{class}");
        // (they are at the bottom together)
        let low = "align-items:last baseline;height:100px";
        assert_eq!(of(low), [60.0, 70.0, 70.0], "{class}");
    }
}

#[test]
fn margins_and_padding_count_for_the_room_they_have() {
    let body = "<div class=g style='align-items:last baseline'>\
                <b style='font-size:20px;margin-bottom:20px;padding-bottom:5px'>*</b>\
                <b style='font-size:30px'>*<br>*</b></div><s style='display:block'></s>";
    assert_eq!(starts(1, body, "b"), [40.0, 0.0]);
    assert_eq!(starts(1, body, ".g ~ s"), [85.0]);
}

#[test]
fn lines_of_a_wrapping_row_are_level_each() {
    let items = [
        font(20, "*"),
        font(30, "*<br>*"),
        font(10, "*"),
        font(20, "*"),
    ]
    .concat();
    let body = format!(
        "<div class=f style='flex-wrap:wrap;align-items:last baseline;width:50px'>{items}</div>"
    );
    assert_eq!(starts(1, &body, "b"), [40.0, 0.0, 70.0, 60.0]);
}

#[test]
fn a_container_has_the_last_baseline_of_its_last_line() {
    for (inner, lower) in [
        ("<div class=f>*</div>", 0.0),
        (
            "<div class=f style='flex-direction:column'><b>*</b><b>*</b></div>",
            20.0,
        ),
        (
            "<div class=g style='grid-auto-flow:row'><b>*</b><b>*</b></div>",
            20.0,
        ),
        ("<div><div class=f><b>*<br>*</b></div></div>", 20.0),
        (
            "<div style='height:30px;overflow:hidden'>*<br>*</div>",
            10.0,
        ),
        ("<div style='contain:layout;height:50px'>*</div>", 30.0),
    ] {
        let body = format!(
            "<div class=g style='align-items:last baseline;font-size:20px'>\
             <b id=x>*</b>{inner}</div>"
        );
        assert_eq!(starts(1, &body, "#x"), [lower], "{inner}");
    }
}

#[cfg(feature = "writing-mode")]
#[test]
fn vertical_lines_are_level_across() {
    let items = [font(20, "*<br>*"), font(30, "*")].concat();
    for (body, expected) in [
        (
            format!(
                "<div class='g v' style='align-items:last baseline;text-orientation:sideways'>{items}</div>"
            ),
            [0.0, 20.0],
        ),
        (
            format!("<div class=g style='grid-auto-flow:row;justify-items:start'>{items}</div>"),
            [0.0, 0.0],
        ),
    ] {
        assert_eq!(starts(0, &body, "b"), expected, "{body}");
    }
}

#[test]
fn the_first_of_a_container_from_the_end_is_the_one_shown_first() {
    for (style, lower) in [
        ("flex-direction:row-reverse", 20.0),
        ("flex-direction:row", 0.0),
        ("flex-direction:column-reverse", 20.0),
        ("flex-wrap:wrap-reverse;width:40px", 20.0),
    ] {
        let inner = [font(10, "*"), font(40, "*")].concat();
        let body = format!(
            "<div class=f style='align-items:baseline'><b id=x style='font-size:20px'>*</b>\
             <div class=f style='{style};align-items:flex-start'>{inner}</div></div>"
        );
        assert_eq!(starts(1, &body, "#x"), [lower], "{style}");
    }
}

#[test]
fn a_column_has_room_for_the_margins_before_the_baselines() {
    let of = |style: &str| {
        let body = format!(
            "<div class=f style='flex-direction:column;width:max-content;{style}'>\
             <b style='width:10px;height:5px;margin-left:20px'></b>\
             <b style='width:10px;height:5px;margin-right:20px'></b></div>"
        );
        let mut found = starts(0, &body, "b");
        let body = body.replace("style='flex", "style='display:inline-flex;flex");
        let body = format!("<s style='display:block;text-align:right'>{body}</s>");
        found.extend(starts(0, &body, "div"));
        found[..3].to_vec()
    };
    assert_eq!(of("align-items:baseline"), [20.0, 20.0, 350.0]);
    assert_eq!(of("align-items:flex-start"), [20.0, 0.0, 370.0]);
}

#[test]
fn a_row_has_its_last_baselines_level_in_all_its_subgrids() {
    let sub = |size: u32| {
        let items = [font(size, "*<br>*"), font(10, "*")].concat();
        format!(
            "<div class=g style='grid:subgrid/none;grid-row:span 2;grid-auto-flow:row;align-items:last baseline'>{items}</div>"
        )
    };
    let body = format!("<div class=g>{}{}</div>", sub(20), sub(30));
    assert_eq!(starts(1, &body, "b"), [20.0, 60.0, 0.0, 60.0]);
}

#[test]
fn rows_of_lanes_have_their_last_baselines_level() {
    let items = [font(20, "*<br>*"), font(30, "*"), font(10, "*<br>*<br>*")].concat();
    for direction in ["row", "row track-reverse", "row fill-reverse"] {
        let body = format!(
            "<div style='display:grid-lanes;grid-lanes-direction:{direction};\
             grid-template-rows:100px;align-items:last baseline'>{items}</div>"
        );
        assert_eq!(starts(1, &body, "b"), [60.0, 70.0, 70.0], "{direction}");
    }
}

#[test]
fn columns_of_lanes_have_the_lowest_of_the_last_baselines() {
    // (a margin does not change which item is the last)
    for (margin, lower) in [("0", 20.0), ("-50px 0 0", 0.0)] {
        let body = format!(
            "<div class=f style='align-items:last baseline'><u>*</u>\
             <div style='display:grid-lanes;grid-template-columns:50px 50px;font-size:20px'>\
             <b>*</b><b style='height:80px'></b><b style='margin:{margin}'>*</b></div></div>"
        );
        let body = body.replace("<u>", "<u style='display:block;font-size:20px'>");
        assert_eq!(starts(1, &body, "u"), [lower], "{margin}");
    }
}

#[cfg(feature = "writing-mode")]
#[test]
fn a_vertical_subgrid_has_items_level_with_those_around_it() {
    let body = format!(
        "<div class=g style='grid:auto/50px 50px;align-items:baseline'>{}\
         <div style='display:grid;grid:auto/subgrid;writing-mode:vertical-lr;align-self:stretch'>\
         <b class=h style='font-size:10px;justify-self:baseline;align-self:end'>*</b></div></div>",
        font(30, "*")
    );
    let body = body.replace(
        "class=h style='",
        "class=h style='writing-mode:horizontal-tb;",
    );
    assert_eq!(starts(1, &body, ".h"), [20.0]);
    assert_eq!(starts(0, &body, ".h"), [40.0]);
}
