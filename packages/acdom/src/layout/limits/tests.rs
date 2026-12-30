use crate::test_html::load;

/// The size of the box `t`, with 10px of margins, borders and padding in each axis, where `body` has it for `*`
/// in a box `c` with a content box of 60px by 50px
fn size(place: &str, item: &str) -> [f32; 2] {
    let css = "body{margin:0;width:400px;font-size:10px} \
               .c{width:60px;height:50px;padding:5px 3px;border:2px solid} \
               .t{margin:1px 2px 3px;border:2px solid;padding:1px;font:inherit;box-sizing:content-box;\
                  appearance:none}";
    let html = format!("<!doctype html><style>{css}</style><body>{place}").replace('*', item);
    let mut doc = load(&html, Default::default());
    doc.resolve(0.0);
    let id = doc.query_selector_all(".t").unwrap()[0];
    let size = doc.nodes[id].final_layout().size;
    [size.width, size.height]
}

#[test]
fn height_stretch_fills_the_box_around_it() {
    let block = "<div class=c>*</div>";
    let line = "<div class=c>a*</div>";
    let through = "<div class=c><span>*</span></div>";
    let items = [
        "<div class=t style='height:stretch;width:10px'></div>",
        "<input class=t style='height:stretch;width:10px'>",
        "<input class=t style='height:stretch;width:10px;display:block'>",
        "<button class=t style='height:-webkit-fill-available;width:10px'></button>",
        "<button class=t style='height:stretch;width:10px;display:block'></button>",
        "<textarea class=t style='height:stretch;width:10px'></textarea>",
        "<span class=t style='height:stretch;width:10px;display:inline-block'></span>",
        "<img class=t style='height:stretch;width:10px'>",
        "<table class=t style='height:stretch;width:10px;box-sizing:border-box;min-width:16px'>\
         <td style='padding:0'></table>",
    ];
    for item in items {
        for place in [block, line, through] {
            assert_eq!(size(place, item), [16.0, 46.0], "{item} in {place}");
        }
    }
    // Nothing to fill
    let auto = "<div class=c style='height:auto'>*</div>";
    assert_eq!(size(auto, items[0]), [16.0, 6.0]);
}

#[test]
fn a_margin_that_collapses_takes_no_room() {
    let item = "<div class=t style='height:stretch'></div>";
    let around = |css: &str| format!("<div class=c style='padding:0;border:0;{css}'>*</div>");
    assert_eq!(size(&around(""), item)[1], 50.0);
    assert_eq!(size(&around("padding-top:1px"), item)[1], 49.0);
    assert_eq!(size(&around("overflow:hidden"), item)[1], 46.0);
}

#[test]
fn a_ratio_gives_the_width_of_a_stretched_height() {
    let item = "<div class=t style='height:stretch;aspect-ratio:2/1;box-sizing:border-box'></div>";
    assert_eq!(size("<div class=c>*</div>", item), [92.0, 46.0]);
    let canvas = "<canvas class=t width=30 height=60 \
                  style='height:stretch;width:1px;min-width:fit-content'></canvas>";
    assert_eq!(size("<div class=c>*</div>", canvas), [26.0, 46.0]);
}

#[test]
fn positioned_boxes_fill_what_is_left_from_their_place() {
    let place = |css: &str| {
        format!(
            "<div class=c style='position:relative;{css}'><div style='margin-left:20px;height:20px'>*</div></div>"
        )
    };
    let item = |css: &str| {
        format!("<div class=t style='position:absolute;width:stretch;height:stretch;{css}'></div>")
    };
    // The padding box is 66px by 60px
    assert_eq!(size(&place(""), &item("")), [39.0, 51.0]);
    assert_eq!(size(&place(""), &item("top:10px;left:0")), [62.0, 46.0]);
    assert_eq!(size(&place("direction:rtl"), &item("")), [59.0, 51.0]);
    let canvas =
        "<canvas class=t width=10 height=10 style='position:absolute;height:stretch'></canvas>";
    assert_eq!(size(&place(""), canvas), [51.0, 51.0]);
    let least =
        "<div class=t style='position:absolute;top:10px;width:9px;min-height:stretch'></div>";
    assert_eq!(size(&place("display:grid"), least), [15.0, 46.0]);
}

#[test]
fn limits_of_stretch_are_of_the_grid_area() {
    let grid = "<div class=c style='display:grid;grid:35px/40px'>*</div>";
    let least =
        "<div class=t style='min-width:stretch;min-height:stretch;width:5px;height:5px'></div>";
    let most =
        "<div class=t style='max-width:stretch;max-height:stretch;width:99px;height:99px'></div>";
    assert_eq!(size(grid, least), [36.0, 31.0]);
    assert_eq!(size(grid, most), [36.0, 31.0]);
}

#[test]
fn a_minimum_of_an_unknown_height_is_none() {
    let column = "<div style='display:flex;flex-direction:column;width:60px'>*</div>";
    let item = "<div class=t style='min-height:stretch;flex-basis:0'>x</div>";
    assert_eq!(size(column, item)[1], 6.0);
}
