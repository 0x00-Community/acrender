use crate::BaseDocument;
use crate::test_html::load;

/// The rules of the box with `style` round `items` (the style of each), those between the columns and
/// those between the rows: where they are, and from where to where. The page is 400px wide
fn rules(style: &str, items: &[&str]) -> [Vec<String>; 2] {
    let items = items.iter().map(|style| format!("<i style='{style}'></i>"));
    let html = format!(
        "<body style='margin:0'><div id=box style='rule:4px solid;{style}'>{}</div>",
        items.collect::<String>()
    );
    let mut doc = load(&html, Default::default());
    doc.resolve(0.0);
    [false, true].map(|rows| pieces(&doc, rows))
}

fn pieces(doc: &BaseDocument, rows: bool) -> Vec<String> {
    let id = doc.query_selector("#box").unwrap().unwrap();
    let rules = doc.gap_rules(&doc.nodes[id], rows);
    let of = |rule: &super::GapRule| {
        assert_eq!(rule.horizontal, rows);
        format!("{}: {}-{}", rule.at, rule.start, rule.end)
    };
    rules.iter().map(of).collect()
}

/// Three columns and three rows of 20px, 10px apart
const GRID: &str = "display:grid;grid-template:repeat(3,20px)/repeat(3,20px);gap:10px;";

fn in_grid(style: &str, areas: &[&str]) -> [Vec<String>; 2] {
    let areas: Vec<String> = areas.iter().map(|a| format!("grid-area:{a}")).collect();
    let areas: Vec<&str> = areas.iter().map(String::as_str).collect();
    rules(&format!("{GRID}{style}"), &areas)
}

#[test]
fn rules_run_through_the_tracks_of_a_grid_and_stop_at_items_over_their_gap() {
    let [columns, rows] = in_grid("", &["1/1", "2/2"]);
    assert_eq!(columns, ["25: 0-80", "55: 0-80"]);
    assert_eq!(rows, ["25: 0-80", "55: 0-80"]);

    let wide = ["1/1/2/3", "2/2"];
    let [columns, rows] = in_grid("", &wide);
    assert_eq!(columns, ["25: 30-80", "55: 0-80"]);
    assert_eq!(rows, ["25: 0-80", "55: 0-80"]);
    let [columns, _] = in_grid("rule-break:none", &wide);
    assert_eq!(columns, ["25: 0-80", "55: 0-80"]);
    let [columns, _] = in_grid("rule-break:intersection;rule-inset:0px", &wide);
    let expected = [
        "25: 30-50",
        "25: 60-80",
        "55: 0-20",
        "55: 30-50",
        "55: 60-80",
    ];
    assert_eq!(columns, expected);
}

#[test]
fn rules_show_only_beside_the_items_they_are_asked_for() {
    let items = ["1/1", "1/2", "2/2"];
    let shown = |items_beside: &str| {
        let style = format!("rule-visibility-items:{items_beside};rule-inset:0px");
        in_grid(&style, &items)
    };
    let [columns, rows] = shown("between");
    assert_eq!(columns, ["25: 0-20"]);
    assert_eq!(rows, ["25: 30-50"]);
    let [columns, rows] = shown("around");
    assert_eq!(columns, ["25: 0-50", "55: 0-50"]);
    assert_eq!(rows, ["25: 0-50", "55: 30-50"]);
}

#[test]
fn rules_that_join_others_reach_over_those_and_not_where_there_are_none() {
    let items = ["1/1", "1/2", "2/1", "2/2", "3/1"];
    let style = "rule-visibility-items:between;rule-inset-junction:overlap-join;rule-inset-cap:1px";
    let [columns, rows] = in_grid(style, &items);
    // (none is after the second column)
    assert_eq!(columns, ["25: 1-57"]);
    assert_eq!(rows, ["25: 1-49", "55: 1-27"]);

    let all = ["1/1/2/3", "2/1", "2/2"];
    let [columns, _] = in_grid("rule-inset-junction:overlap-join", &all);
    assert_eq!(columns, ["25: 23-80", "55: 0-80"]);
}

const FLEX: &str = "display:flex;flex-wrap:wrap;width:100px;gap:10px;";

#[test]
fn rules_are_between_the_items_and_the_lines_of_a_flex_container() {
    let items = ["width:45px;height:20px"; 2];
    let more = ["width:20px;height:30px", "width:70px;height:30px"];
    let items = [items, more].concat();
    let [columns, rows] = rules(FLEX, &items);
    assert_eq!(columns, ["50: 0-20", "25: 30-60"]);
    assert_eq!(rows, ["25: 0-100"]);

    let [columns, rows] = rules(
        &format!("{FLEX}rule-break:intersection;rule-inset:0px"),
        &items,
    );
    assert_eq!(columns, ["50: 0-20", "25: 30-60"]);
    assert_eq!(rows, ["25: 0-20", "25: 30-45", "25: 55-100"]);

    // (those between the items go over the ones between the lines, which only meet)
    let style = format!("{FLEX}rule-break:intersection;rule-inset:overlap-join");
    let [columns, rows] = rules(&style, &items);
    assert_eq!(columns, ["50: 0-27", "25: 23-60"]);
    assert_eq!(rows, ["25: 0-25", "25: 25-50", "25: 50-100"]);
}

#[test]
fn rules_follow_the_direction_of_the_container() {
    let sizes = ["width:20px;height:20px", "width:30px;height:20px"];
    let [columns, _] = rules(&format!("{FLEX}direction:rtl"), &sizes);
    assert_eq!(columns, ["75: 0-20"]);
    let [columns, _] = rules(&format!("{FLEX}flex-direction:row-reverse"), &sizes);
    assert_eq!(columns, ["75: 0-20"]);
    let style = format!("{FLEX}flex-direction:column;flex-wrap:nowrap");
    let [columns, rows] = rules(&style, &sizes);
    assert_eq!(columns, [""; 0]);
    assert_eq!(rows, ["25: 0-100"]);
}

/// Three columns of 20px, 20px high and 10px apart
const LINES: &str = "width:80px;columns:3;gap:10px;column-height:20px;";

#[test]
fn rules_are_between_the_lines_of_columns_and_end_at_what_spans_them() {
    let in_lines = |style: &str, heights: &[&str]| {
        let boxes = heights.iter().map(|height| match height.strip_prefix('s') {
            Some(height) => format!("display:block;column-span:all;height:{height}px"),
            None => format!("display:block;break-inside:avoid;height:{height}px"),
        });
        let boxes: Vec<String> = boxes.collect();
        let boxes: Vec<&str> = boxes.iter().map(String::as_str).collect();
        rules(&format!("{LINES}{style}"), &boxes)
    };
    let four = ["15"; 4];
    let [columns, rows] = in_lines("", &["15"; 5]);
    assert_eq!(columns, ["25: 0-20", "25: 30-50", "55: 0-20"]);
    assert_eq!(rows, ["25: 0-50"]);
    let [columns, rows] = in_lines("rule-visibility-items:all", &four);
    assert_eq!(columns, ["25: 0-20", "25: 30-50", "55: 0-20", "55: 30-50"]);
    assert_eq!(rows, ["25: 0-80"]);
    let [columns, rows] = in_lines("rule-inset:overlap-join", &four);
    assert_eq!(columns, ["25: 0-27", "55: 0-20"]);
    assert_eq!(rows, ["25: 0-25"]);
    let insets = "rule-inset-cap:3px;rule-inset-junction:-2px";
    let [columns, rows] = in_lines(insets, &four);
    assert_eq!(columns, ["25: 3-22", "55: 3-17"]);
    assert_eq!(rows, ["25: 3-22"]);

    let spanned = ["15", "s40", "10", "10", "10"];
    let [columns, rows] = in_lines("rule-break:intersection", &spanned);
    assert_eq!(columns, ["25: 70-80", "55: 70-80"]);
    assert_eq!(rows, ["25: 0-20", "25: 30-50", "25: 60-80"]);
    let [columns, rows] = in_lines("rule-break:none", &["15", "15", "15", "s40", "10", "10"]);
    assert_eq!(columns, ["25: 0-80", "55: 0-70"]);
    assert_eq!(rows, ["25: 0-80"]);
    let [columns, rows] = in_lines("", &["s20", "10", "10", "10"]);
    assert_eq!(columns, ["25: 20-50", "55: 20-50"]);
    assert!(rows.is_empty());
    let [columns, rows] = in_lines("row-gap:0", &four);
    assert_eq!(columns, ["25: 0-40", "55: 0-40"]);
    assert!(rows.is_empty());
}

#[test]
fn rules_beside_columns_that_are_not_there_have_an_end() {
    let style = "column-count:1000000000;column-height:1px;rule-visibility-items:all";
    let [columns, _] = rules(style, &["display:block;height:3000px"]);
    assert!(columns.len() <= 400_000);

    // (what spans the columns leaves next to nothing of a line)
    let style = "column-count:1000000000;column-height:20px;gap:0";
    let spanner = "display:block;column-span:all;height:19.95px";
    let [columns, _] = rules(style, &[spanner, "display:block;height:900000px"]);
    assert!(columns.len() <= 20_000, "{}", columns.len());
}

#[test]
fn a_list_of_values_goes_round_and_repeats_what_the_rest_leaves() {
    let of = |widths: &str, count: usize| {
        let html = format!("<i id=box style='column-rule-width:{widths}'></i>");
        let mut doc = load(&html, Default::default());
        doc.resolve(0.0);
        let id = doc.query_selector("#box").unwrap().unwrap();
        let style = doc.nodes[id].style().unwrap();
        let widths = style.groups.column_rule_width();
        let of = |index| super::value_of_gap(widths, index, count).map(|width| width.0);
        (0..count).map(of).collect::<Vec<_>>()
    };
    let px = |values: &[f32]| values.iter().copied().map(Some).collect::<Vec<_>>();
    assert_eq!(of("1px,2px", 5), px(&[1.0, 2.0, 1.0, 2.0, 1.0]));
    assert_eq!(of("repeat(2,1px),3px", 4), px(&[1.0, 1.0, 3.0, 1.0]));
    let auto = "1px,repeat(auto,2px,3px),4px";
    assert_eq!(of(auto, 6), px(&[1.0, 2.0, 3.0, 2.0, 3.0, 4.0]));
}
