//! Where Chrome 159 has the boxes of vertical text, in the same fonts
use crate::DocumentConfig;
use crate::traits::shell::{ColorScheme, Viewport};

const STYLE: &str = "body { margin: 0; font: 20px/30px monospace } \
                     #v { width: 200px; height: 90px } \
                     i { font-style: normal } \
                     b { font-weight: normal } \
                     .k { display: inline-block; width: 12px; height: 24px } \
                     .t { display: inline-block; line-height: 20px } \
                     .p { position: absolute; width: 8px; height: 5px } \
                     .c { margin: 0; font: inherit }";

/// Where the block, the inline elements and the boxes of `html` are, in whole pixels, when its block has
/// the style `css`
fn rects(css: &str, html: &str) -> String {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(756, 469, 1.0, ColorScheme::Light)),
        font_ctx: Some(crate::test_html::go_mono_and_cjk_font_ctx()),
        ..DocumentConfig::default()
    };
    let html = format!("<!DOCTYPE html><style>{STYLE}</style><div id=v style='{css}'>{html}</div>");
    let mut doc = crate::test_html::load(&html, config);
    doc.resolve(0.0);
    let found = doc.query_selector_all("#v, i, b, rt, .c").unwrap();
    let of_node = |id: &crate::NodeId| {
        let rects = doc.node_client_rects(*id);
        let shown = rects.iter().map(|rect| {
            [rect.x, rect.y, rect.width, rect.height]
                .map(|v| format!("{}", (v + 0.5).floor()))
                .join(" ")
        });
        shown.collect::<Vec<_>>().join(" + ")
    };
    found.iter().map(of_node).collect::<Vec<_>>().join(", ")
}

#[track_caller]
fn check(cases: &[(&str, &str, &str)]) {
    let shown = (cases.iter()).map(|(css, html, _)| rects(css, html));
    let wrong = (shown.zip(cases)).filter(|(shown, (_, _, expected))| shown != expected);
    let wrong = wrong.map(|(shown, (css, html, expected))| {
        format!("{css} {html}\n   ours {shown}\n Chrome {expected}\n")
    });
    let wrong = wrong.collect::<String>();
    assert!(wrong.is_empty(), "{wrong}");
}

#[test]
fn lines_are_turned() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 174 0 23 24, 144 0 23 24",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 4 0 23 24, 34 0 23 24",
        ),
        (
            "writing-mode: sideways-rl",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 174 0 23 24, 144 0 23 24",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 3 66 23 24, 33 66 23 24",
        ),
        (
            "writing-mode: vertical-rl; direction: rtl",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 174 30 23 24, 144 42 23 24",
        ),
        (
            "writing-mode: sideways-lr; text-align: end",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 3 36 23 24, 33 24 23 24",
        ),
        (
            "writing-mode: vertical-lr; text-align: center",
            "<i>ab</i> cd <i>ed</i>gh",
            "0 0 200 90, 4 15 23 24, 34 21 23 24",
        ),
    ]);
}

#[test]
fn ideographs_stand_upright() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i>ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 24, 174 44 23 20",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: upright",
            "<i>国</i><i>ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 46, 174 66 23 20",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: sideways",
            "<i>国</i><i>ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 24, 174 44 23 20",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>国</i>a<i>b国</i>",
            "0 0 200 90, 4 0 23 20, 4 32 23 32",
        ),
        (
            "writing-mode: vertical-rl; letter-spacing: 3px",
            "<i>国</i><i>ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 23, 174 23 23 30, 174 53 23 23",
        ),
    ]);
}

#[test]
fn letters_of_other_sizes_are_on_one_middle() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>a</i><i style=\"font-size: 30px\">b</i><i style=\"font-size: 10px\">c</i>",
            "0 0 200 90, 174 0 23 12, 168 12 34 18, 180 30 11 6",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><i style=\"font-size: 30px\">b</i><i style=\"font-size: 10px\">c</i>",
            "0 0 200 90, 4 0 23 12, -2 12 34 18, 10 30 11 6",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: sideways",
            "<i>a</i><i style=\"font-size: 30px\">b</i><i style=\"font-size: 10px\">c</i>",
            "0 0 200 90, 170 0 23 12, 168 12 34 18, 172 30 11 6",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><i style=\"font-size: 30px\">b</i><i style=\"font-size: 10px\">c</i>",
            "0 0 200 90, 7 78 23 12, -2 60 34 18, 17 54 11 6",
        ),
    ]);
}

#[test]
fn boxes_are_aligned_with_the_middle() {
    check(&[
        (
            "writing-mode: vertical-rl; line-height: 60px",
            "a<b class=k></b><b class=k style=\"vertical-align: middle\"></b><b class=k style=\"vertical-align: top\"></b><b class=k style=\"vertical-align: bottom\"></b><b class=k style=\"vertical-align: 4px\"></b>",
            "0 0 200 90, 164 12 12 24, 169 36 12 24, 188 60 12 24, 80 0 12 24, 108 24 12 24",
        ),
        (
            "writing-mode: vertical-lr; line-height: 60px",
            "a<b class=k></b><b class=k style=\"vertical-align: middle\"></b><b class=k style=\"vertical-align: top\"></b><b class=k style=\"vertical-align: bottom\"></b><b class=k style=\"vertical-align: 4px\"></b>",
            "0 0 200 90, 24 12 12 24, 29 36 12 24, 48 60 12 24, 60 0 12 24, 88 24 12 24",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: sideways; line-height: 60px",
            "a<b class=k></b><b class=k style=\"vertical-align: middle\"></b><b class=k style=\"vertical-align: top\"></b><b class=k style=\"vertical-align: bottom\"></b><b class=k style=\"vertical-align: 4px\"></b>",
            "0 0 200 90, 163 12 12 24, 162 36 12 24, 188 60 12 24, 80 0 12 24, 107 24 12 24",
        ),
        (
            "writing-mode: sideways-lr; line-height: 60px",
            "a<b class=k></b><b class=k style=\"vertical-align: middle\"></b><b class=k style=\"vertical-align: top\"></b><b class=k style=\"vertical-align: bottom\"></b><b class=k style=\"vertical-align: 4px\"></b>",
            "0 0 200 90, 25 54 12 24, 26 30 12 24, 0 6 12 24, 108 66 12 24, 81 42 12 24",
        ),
    ]);
}

#[test]
fn a_box_of_text_is_on_the_middle_of_its_line() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>a</i><b class=t>ab<br>cd</b>",
            "0 0 200 90, 159 0 23 12, 160 12 40 24",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><b class=t>ab<br>cd</b>",
            "0 0 200 90, 19 0 23 12, 0 12 40 24",
        ),
        (
            "writing-mode: sideways-rl",
            "<i>a</i><b class=t>ab<br>cd</b>",
            "0 0 200 90, 159 0 23 12, 160 12 40 24",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><b class=t>ab<br>cd</b>",
            "0 0 200 90, 18 78 23 12, 0 54 40 24",
        ),
    ]);
}

#[test]
fn relative_boxes_move_as_the_page_goes() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "a<i style=\"position: relative; left: 5px; top: 9px\">b<b class=k></b></i>",
            "0 0 200 90, 179 21 23 36, 184 33 12 24",
        ),
        (
            "writing-mode: vertical-lr",
            "a<i style=\"position: relative; left: 5px; top: 9px\">b<b class=k></b></i>",
            "0 0 200 90, 9 21 23 36, 14 33 12 24",
        ),
        (
            "writing-mode: sideways-rl",
            "a<i style=\"position: relative; left: 5px; top: 9px\">b<b class=k></b></i>",
            "0 0 200 90, 179 21 23 36, 183 33 12 24",
        ),
        (
            "writing-mode: sideways-lr",
            "a<i style=\"position: relative; left: 5px; top: 9px\">b<b class=k></b></i>",
            "0 0 200 90, 8 51 23 36, 15 51 12 24",
        ),
    ]);
}

#[test]
fn borders_and_margins_are_physical() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "a<i style=\"border: solid; border-width: 1px 2px 3px 4px; margin: 5px 6px 7px 8px; padding: 1px\">b</i><i>c</i>",
            "0 0 200 90, 169 17 31 18, 174 42 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "a<i style=\"border: solid; border-width: 1px 2px 3px 4px; margin: 5px 6px 7px 8px; padding: 1px\">b</i><i>c</i>",
            "0 0 200 90, -1 17 31 18, 4 42 23 12",
        ),
        (
            "writing-mode: sideways-rl",
            "a<i style=\"border: solid; border-width: 1px 2px 3px 4px; margin: 5px 6px 7px 8px; padding: 1px\">b</i><i>c</i>",
            "0 0 200 90, 169 17 31 18, 174 42 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "a<i style=\"border: solid; border-width: 1px 2px 3px 4px; margin: 5px 6px 7px 8px; padding: 1px\">b</i><i>c</i>",
            "0 0 200 90, -2 53 31 18, 3 36 23 12",
        ),
    ]);
}

#[test]
fn positioned_boxes_are_where_they_would_be() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "ab<b class=p></b>cd",
            "0 0 200 90, 192 24 8 5",
        ),
        (
            "writing-mode: vertical-lr",
            "ab<b class=p></b>cd",
            "0 0 200 90, 0 24 8 5",
        ),
        (
            "writing-mode: sideways-rl",
            "ab<b class=p></b>cd",
            "0 0 200 90, 192 24 8 5",
        ),
        (
            "writing-mode: sideways-lr",
            "ab<b class=p></b>cd",
            "0 0 200 90, 0 61 8 5",
        ),
        (
            "writing-mode: vertical-rl; direction: rtl",
            "ab<b class=p></b>cd",
            "0 0 200 90, 192 66 8 5",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl",
            "ab<b class=p></b>cd",
            "0 0 200 90, 0 66 8 5",
        ),
        (
            "writing-mode: sideways-rl; direction: rtl",
            "ab<b class=p></b>cd",
            "0 0 200 90, 192 66 8 5",
        ),
        (
            "writing-mode: sideways-lr; direction: rtl",
            "ab<b class=p></b>cd",
            "0 0 200 90, 0 19 8 5",
        ),
    ]);
}

#[cfg(feature = "floats")]
#[test]
fn floats_are_beside_the_lines() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<b class=k style=\"float: left\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 188 0 12 24, 174 24 23 24, 174 60 23 24, 144 60 23 24",
        ),
        (
            "writing-mode: vertical-lr",
            "<b class=k style=\"float: left\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 0 0 12 24, 4 24 23 24, 4 60 23 24, 34 60 23 24",
        ),
        (
            "writing-mode: sideways-rl",
            "<b class=k style=\"float: left\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 188 0 12 24, 174 24 23 24, 174 60 23 24, 144 60 23 24",
        ),
        (
            "writing-mode: sideways-lr",
            "<b class=k style=\"float: left\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 0 66 12 24, 3 42 23 24, 3 6 23 24, 33 6 23 24",
        ),
        (
            "writing-mode: vertical-rl",
            "<b class=k style=\"float: right\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 188 66 12 24, 174 0 23 24, 174 36 23 24, 144 60 23 24",
        ),
        (
            "writing-mode: vertical-lr",
            "<b class=k style=\"float: right\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 0 66 12 24, 4 0 23 24, 4 36 23 24, 34 60 23 24",
        ),
        (
            "writing-mode: sideways-rl",
            "<b class=k style=\"float: right\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 188 66 12 24, 174 0 23 24, 174 36 23 24, 144 60 23 24",
        ),
        (
            "writing-mode: sideways-lr",
            "<b class=k style=\"float: right\"></b><i>ab</i> <i>cd</i> edgh <i>ab</i>",
            "0 0 200 90, 0 0 12 24, 3 66 23 24, 3 30 23 24, 33 6 23 24",
        ),
    ]);
}

#[test]
fn columns_are_under_each_other() {
    check(&[
        (
            "writing-mode: vertical-rl; columns: 2; column-gap: 10px; height: 110px",
            "<i>ab</i> cd <i>ab</i> cd <i>ab</i> cd <i>ab</i>",
            "0 0 200 110, 174 0 23 24, 114 0 23 24, 174 60 23 24, 114 60 23 24",
        ),
        (
            "writing-mode: vertical-lr; columns: 2; column-gap: 10px; height: 110px",
            "<i>ab</i> cd <i>ab</i> cd <i>ab</i> cd <i>ab</i>",
            "0 0 200 110, 4 0 23 24, 64 0 23 24, 4 60 23 24, 64 60 23 24",
        ),
        (
            "writing-mode: sideways-rl; columns: 2; column-gap: 10px; height: 110px",
            "<i>ab</i> cd <i>ab</i> cd <i>ab</i> cd <i>ab</i>",
            "0 0 200 110, 174 0 23 24, 114 0 23 24, 174 60 23 24, 114 60 23 24",
        ),
        (
            "writing-mode: sideways-lr; columns: 2; column-gap: 10px; height: 110px",
            "<i>ab</i> cd <i>ab</i> cd <i>ab</i> cd <i>ab</i>",
            "0 0 200 110, 3 86 23 24, 63 86 23 24, 3 26 23 24, 63 26 23 24",
        ),
    ]);
}

#[test]
fn a_list_item_has_its_marker() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<ul style=\"margin: 0; padding: 0; list-style: inside square\"><li><i>ab</i></ul>",
            "0 0 200 90, 174 27 23 24",
        ),
        (
            "writing-mode: vertical-lr",
            "<ul style=\"margin: 0; padding: 0; list-style: inside square\"><li><i>ab</i></ul>",
            "0 0 200 90, 4 27 23 24",
        ),
        (
            "writing-mode: sideways-rl",
            "<ul style=\"margin: 0; padding: 0; list-style: inside square\"><li><i>ab</i></ul>",
            "0 0 200 90, 174 27 23 24",
        ),
        (
            "writing-mode: sideways-lr",
            "<ul style=\"margin: 0; padding: 0; list-style: inside square\"><li><i>ab</i></ul>",
            "0 0 200 90, 3 39 23 24",
        ),
    ]);
}

/// As the same letters in an element there (WPT css/css-lists/list-style-type-decimal-vertical-lr.html)
#[test]
fn an_inside_marker_of_another_size_is_on_the_middle_of_the_line() {
    for mode in ["vertical-lr", "vertical-rl"] {
        for size in ["10px", "40px"] {
            let css = format!("writing-mode: {mode}");
            let after = |marker: &str, start: &str| {
                let html = format!(
                    "<style>li {{ {marker} }} li::marker {{ content: '1.'; font-size: {size} }}</style>\
                     <li>{start}<i>a</i>"
                );
                rects(&css, &html).rsplit(", ").next().map(str::to_owned)
            };
            let span = format!("<span style='font-size: {size}'>1.</span>");
            assert_eq!(
                after("list-style: inside", ""),
                after("list-style: none; display: block", &span),
                "{mode} {size}"
            );
        }
    }
}

#[test]
fn emphasis_marks_are_beside_the_letters() {
    check(&[
        (
            "writing-mode: vertical-rl; line-height: 20px; text-emphasis: dot; text-emphasis-position: over right",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, 168 0 23 24, 137 0 23 24",
        ),
        (
            "writing-mode: vertical-rl; line-height: 20px; text-emphasis: dot; text-emphasis-position: over left",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, 179 0 23 24, 149 0 23 24",
        ),
        (
            "writing-mode: vertical-lr; line-height: 20px; text-emphasis: dot; text-emphasis-position: over right",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, -1 0 23 24, 30 0 23 24",
        ),
        (
            "writing-mode: vertical-lr; line-height: 20px; text-emphasis: dot; text-emphasis-position: over left",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, 9 0 23 24, 39 0 23 24",
        ),
        (
            "writing-mode: sideways-rl; line-height: 20px; text-emphasis: dot; text-emphasis-position: over right",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, 170 0 23 24, 141 0 23 24",
        ),
        (
            "writing-mode: sideways-rl; line-height: 20px; text-emphasis: dot; text-emphasis-position: over left",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, 179 0 23 24, 149 0 23 24",
        ),
        (
            "writing-mode: sideways-lr; line-height: 20px; text-emphasis: dot; text-emphasis-position: over right",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, -2 66 23 24, 28 66 23 24",
        ),
        (
            "writing-mode: sideways-lr; line-height: 20px; text-emphasis: dot; text-emphasis-position: over left",
            "<i>ab</i> cdeg <i>gh</i>",
            "0 0 200 90, 7 66 23 24, 36 66 23 24",
        ),
    ]);
}

#[test]
fn ruby_is_beside_its_base() {
    check(&[
        (
            "writing-mode: vertical-rl; font-size: 21px; line-height: 20px",
            "<i>ab</i><ruby><i>国</i><rt>ab</ruby> cde <i>gh</i>",
            "0 0 200 90, 165 0 24 25, 165 25 24 21, 188 25 12 21, 145 50 24 25",
        ),
        (
            "writing-mode: vertical-lr; font-size: 21px; line-height: 20px",
            "<i>ab</i><ruby><i>国</i><rt>ab</ruby> cde <i>gh</i>",
            "0 0 200 90, -2 0 24 25, -2 25 24 21, 21 25 12 21, 31 50 24 25",
        ),
        (
            "writing-mode: sideways-rl; font-size: 21px; line-height: 20px",
            "<i>ab</i><ruby><i>国</i><rt>ab</ruby> cde <i>gh</i>",
            "0 0 200 90, 166 0 24 25, 166 25 24 21, 189 25 12 21, 146 50 24 25",
        ),
        (
            "writing-mode: sideways-lr; font-size: 21px; line-height: 20px",
            "<i>ab</i><ruby><i>国</i><rt>ab</ruby> cde <i>gh</i>",
            "0 0 200 90, 10 65 24 25, 10 44 24 21, -1 44 12 21, 30 14 24 25",
        ),
    ]);
}

#[cfg(feature = "floats")]
#[test]
fn initial_letters_are_sunk_into_their_lines() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<style>#v::first-letter { initial-letter: 2 }</style>Tabcd abcd <i>abcd</i> ab",
            "0 0 200 90, 114 0 23 48",
        ),
        (
            "writing-mode: vertical-lr",
            "<style>#v::first-letter { initial-letter: 2 }</style>Tabcd abcd <i>abcd</i> ab",
            "0 0 200 90, 64 0 23 48",
        ),
        (
            "writing-mode: sideways-rl",
            "<style>#v::first-letter { initial-letter: 2 }</style>Tabcd abcd <i>abcd</i> ab",
            "0 0 200 90, 114 0 23 48",
        ),
        (
            "writing-mode: sideways-lr",
            "<style>#v::first-letter { initial-letter: 2 }</style>Tabcd abcd <i>abcd</i> ab",
            "0 0 200 90, 63 42 23 48",
        ),
    ]);
}

#[test]
fn units_of_characters_are_as_long_as_these() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<b class=k style=\"width: 1ic; height: 2ch\"></b>",
            "0 0 200 90, 175 0 20 20",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: upright",
            "<b class=k style=\"width: 1ic; height: 2ch\"></b>",
            "0 0 200 90, 175 0 20 40",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: sideways",
            "<b class=k style=\"width: 1ic; height: 2ch\"></b>",
            "0 0 200 90, 178 0 20 20",
        ),
        (
            "writing-mode: vertical-lr; text-orientation: upright",
            "<b class=k style=\"width: 1ic; height: 2ch\"></b>",
            "0 0 200 90, 5 0 20 40",
        ),
        (
            "writing-mode: sideways-lr",
            "<b class=k style=\"width: 1ic; height: 2ch\"></b>",
            "0 0 200 90, 2 70 20 20",
        ),
    ]);
}

#[test]
fn an_inline_box_is_as_wide_as_its_lines() {
    check(&[
        (
            "writing-mode: vertical-rl; height: auto; display: inline-block",
            "<i>国ab</i><br><i>c</i>",
            "0 0 200 44, 174 0 23 44, 144 0 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: auto; display: inline-block",
            "<i>国ab</i><br><i>c</i>",
            "0 0 200 44, 4 0 23 44, 34 0 23 12",
        ),
        (
            "writing-mode: sideways-rl; height: auto; display: inline-block",
            "<i>国ab</i><br><i>c</i>",
            "0 0 200 44, 174 0 23 44, 144 0 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: auto; display: inline-block",
            "<i>国ab</i><br><i>c</i>",
            "0 0 200 44, 3 0 23 44, 33 32 23 12",
        ),
    ]);
}

#[test]
fn boxes_in_other_lines_are_as_long_as_the_room() {
    check(&[
        (
            "height: 130px",
            "<b style=\"display: block; writing-mode: vertical-rl\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 130, 0 0 90 130, 64 0 23 48, 4 0 23 48",
        ),
        (
            "height: 130px",
            "<b style=\"display: block; writing-mode: vertical-rl; margin: 10px 0 20px\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 10 200 130, 0 10 150 100, 124 10 23 48, 4 10 23 48",
        ),
        (
            "height: 130px",
            "<b style=\"display: block; writing-mode: vertical-lr; height: 50%\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 130, 0 0 150 65, 4 0 23 48, 124 0 23 48",
        ),
        (
            "height: 130px",
            "<b style=\"display: block; writing-mode: sideways-lr; margin: 10%; padding: 5%\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 20 200 130, 20 20 170 90, 33 52 23 48, 153 52 23 48",
        ),
        (
            "height: 130px",
            "<b style=\"display: block; writing-mode: vertical-rl; max-height: 50%\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 130, 0 0 150 65, 124 0 23 48, 4 0 23 48",
        ),
        (
            "height: auto; max-height: 100px",
            "<b style=\"display: block; writing-mode: vertical-rl\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 100, 0 0 150 100, 124 0 23 48, 4 0 23 48",
        ),
        (
            "height: auto; max-height: 100px",
            "<b style=\"display: block; writing-mode: vertical-rl; height: 50%\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 50, 0 0 150 50, 124 0 23 48, 4 0 23 48",
        ),
        (
            "height: auto; max-height: 100px",
            "<b style=\"display: block; writing-mode: vertical-rl; margin: 10px 0\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 10 200 80, 0 10 150 80, 124 10 23 48, 4 10 23 48",
        ),
        (
            "height: auto; max-height: 100px; box-sizing: border-box; padding: 10px",
            "<b style=\"display: block; writing-mode: vertical-rl\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 100, 10 10 150 80, 134 10 23 48, 14 10 23 48",
        ),
        (
            "height: auto; max-height: 50px; min-height: 110px",
            "<b style=\"display: block; writing-mode: vertical-rl\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 110, 0 0 90 110, 64 0 23 48, 4 0 23 48",
        ),
        (
            "height: auto",
            "<b style=\"display: block; writing-mode: vertical-rl; height: 50%\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 235, 0 0 60 235, 34 0 23 48, 4 0 23 48",
        ),
        (
            "height: auto",
            "<b style=\"display: block; writing-mode: vertical-rl; font-size: 80px; line-height: 90px\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 200 469, 0 0 270 469, 179 0 93 192, -1 0 93 192",
        ),
        (
            "height: auto",
            "<b style=\"display: block; writing-mode: vertical-rl; font-size: 80px; line-height: 90px; margin: 50px 0\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 50 200 369, 0 50 450 369, 359 50 93 192, -1 50 93 192",
        ),
        (
            "writing-mode: vertical-rl; width: auto; height: 90px",
            "<b style=\"display: block; writing-mode: horizontal-tb; font-size: 80px; line-height: 90px\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 756 90, 0 0 756 180, 0 -2 192 93, 240 88 192 93",
        ),
        (
            "writing-mode: vertical-rl; width: auto; height: 90px",
            "<b style=\"display: block; writing-mode: horizontal-tb; width: 50%\"><i>abcd</i> abcd abcd abcd <i>dcba</i></b>",
            "0 0 378 90, 0 0 378 30, 0 3 48 23, 240 3 48 23",
        ),
    ]);
}

#[test]
fn hyphens_stand_upright_in_upright_lines() {
    check(&[
        (
            "writing-mode: vertical-rl; text-orientation: upright; height: 120px",
            "<i style=\"position: relative\">ab&shy;cd&shy;eg</i>",
            "0 0 200 120, 174 0 23 115 + 144 0 23 46",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: upright; height: 110px",
            "<i style=\"position: relative\">ab&shy;cd&shy;eg</i>",
            "0 0 200 110, 174 0 23 69 + 144 0 23 92",
        ),
        (
            "writing-mode: vertical-rl; height: 110px",
            "<i style=\"position: relative\">ab&shy;cd&shy;egab</i>",
            "0 0 200 110, 174 0 23 96",
        ),
    ]);
}

#[test]
fn controls_stand_as_their_lines_do() {
    check(&[
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><input class=c type=checkbox><i>b</i>",
            "0 0 200 400, 174 0 23 12, 179 12 13 13, 174 25 23 12",
        ),
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><input class=c type=range><i>b</i>",
            "0 0 200 400, 174 0 23 12, 177 12 16 129, 174 141 23 12",
        ),
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><progress class=c value=\".5\"></progress><i>b</i>",
            "0 0 200 400, 174 0 23 12, 171 12 20 200, 174 212 23 12",
        ),
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><meter class=c value=\".5\"></meter><i>b</i>",
            "0 0 200 400, 174 0 23 12, 171 12 20 100, 174 112 23 12",
        ),
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><input class=c type=color><i>b</i>",
            "0 0 200 400, 174 0 23 12, 172 12 27 50, 174 62 23 12",
        ),
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><button class=c>ab</button><button class=c style=\"height: 40px; width: 50px\"></button><i>b</i>",
            "0 0 200 400, 164 0 23 12, 157 12 36 40, 150 52 50 40, 164 92 23 12",
        ),
        (
            "writing-mode: vertical-rl; height: 400px",
            "<i>a</i><input class=c style=\"inline-size: 50px\" value=ab><textarea class=c rows=2 style=\"inline-size: 60px\"></textarea><i>b</i>",
            "0 0 200 400, 156 0 23 12, 149 12 36 58, 134 70 66 66, 156 136 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><input class=c type=checkbox><i>b</i>",
            "0 0 200 400, 4 0 23 12, 9 12 13 13, 4 25 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><input class=c type=range><i>b</i>",
            "0 0 200 400, 4 0 23 12, 7 12 16 129, 4 141 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><progress class=c value=\".5\"></progress><i>b</i>",
            "0 0 200 400, 4 0 23 12, 1 12 20 200, 4 212 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><meter class=c value=\".5\"></meter><i>b</i>",
            "0 0 200 400, 4 0 23 12, 1 12 20 100, 4 112 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><input class=c type=color><i>b</i>",
            "0 0 200 400, 4 0 23 12, 2 12 27 50, 4 62 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><button class=c>ab</button><button class=c style=\"height: 40px; width: 50px\"></button><i>b</i>",
            "0 0 200 400, 14 0 23 12, 7 12 36 40, 0 52 50 40, 14 92 23 12",
        ),
        (
            "writing-mode: vertical-lr; height: 400px",
            "<i>a</i><input class=c style=\"inline-size: 50px\" value=ab><textarea class=c rows=2 style=\"inline-size: 60px\"></textarea><i>b</i>",
            "0 0 200 400, 22 0 23 12, 15 12 36 58, 0 70 66 66, 22 136 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><input class=c type=checkbox><i>b</i>",
            "0 0 200 400, 3 388 23 12, 9 375 13 13, 3 363 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><input class=c type=range><i>b</i>",
            "0 0 200 400, 3 388 23 12, 6 259 16 129, 3 247 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><progress class=c value=\".5\"></progress><i>b</i>",
            "0 0 200 400, 3 388 23 12, 6 188 20 200, 3 176 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><meter class=c value=\".5\"></meter><i>b</i>",
            "0 0 200 400, 3 388 23 12, 6 288 20 100, 3 276 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><input class=c type=color><i>b</i>",
            "0 0 200 400, 3 388 23 12, 0 338 27 50, 3 326 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><button class=c>ab</button><button class=c style=\"height: 40px; width: 50px\"></button><i>b</i>",
            "0 0 200 400, 28 388 23 12, 22 348 36 40, 0 308 50 40, 28 296 23 12",
        ),
        (
            "writing-mode: sideways-lr; height: 400px",
            "<i>a</i><input class=c style=\"inline-size: 50px\" value=ab><textarea class=c rows=2 style=\"inline-size: 60px\"></textarea><i>b</i>",
            "0 0 200 400, 47 388 23 12, 41 330 36 58, 0 264 66 66, 47 252 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><input class=c type=checkbox><i>b</i>",
            "0 0 200 400, 4 363 23 12, 9 375 13 13, 4 388 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><input class=c type=range><i>b</i>",
            "0 0 200 400, 4 247 23 12, 7 259 16 129, 4 388 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><progress class=c value=\".5\"></progress><i>b</i>",
            "0 0 200 400, 4 176 23 12, 1 188 20 200, 4 388 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><meter class=c value=\".5\"></meter><i>b</i>",
            "0 0 200 400, 4 276 23 12, 1 288 20 100, 4 388 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><input class=c type=color><i>b</i>",
            "0 0 200 400, 4 326 23 12, 2 338 27 50, 4 388 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><button class=c>ab</button><button class=c style=\"height: 40px; width: 50px\"></button><i>b</i>",
            "0 0 200 400, 14 296 23 12, 7 308 36 40, 0 348 50 40, 14 388 23 12",
        ),
        (
            "writing-mode: vertical-lr; direction: rtl; height: 400px",
            "<i>a</i><input class=c style=\"inline-size: 50px\" value=ab><textarea class=c rows=2 style=\"inline-size: 60px\"></textarea><i>b</i>",
            "0 0 200 400, 22 252 23 12, 15 264 36 58, 0 322 66 66, 22 388 23 12",
        ),
    ]);
}

#[test]
fn items_without_letters_are_on_the_middle() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>a</i><b style=\"display: inline-flex\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 174 0 23 12, 170 12 24 24, 179 12 12 24, 174 36 23 12",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>a</i><b style=\"display: inline-grid\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 174 0 23 12, 170 12 24 24, 179 12 12 24, 174 36 23 12",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>a</i><b style=\"display: inline-block\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 174 0 23 12, 173 12 24 24, 182 12 12 24, 174 36 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><b style=\"display: inline-flex\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 4 0 23 12, 0 12 24 24, 9 12 12 24, 4 36 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><b style=\"display: inline-grid\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 4 0 23 12, 0 12 24 24, 9 12 12 24, 4 36 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><b style=\"display: inline-block\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 4 0 23 12, 3 12 24 24, 12 12 12 24, 4 36 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><b style=\"display: inline-flex\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 3 78 23 12, 1 54 24 24, 10 54 12 24, 3 42 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><b style=\"display: inline-grid\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 3 78 23 12, 1 54 24 24, 10 54 12 24, 3 42 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><b style=\"display: inline-block\"><b class=k style=\"display: block; margin: 0 3px 0 9px\"></b></b><i>b</i>",
            "0 0 200 90, 5 78 23 12, 0 54 24 24, 9 54 12 24, 5 42 23 12",
        ),
    ]);
}

#[test]
fn inline_boxes_have_margins_along_their_lines() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>a</i><i style=\"margin: -5px 0 0\">b</i><i>c</i>",
            "0 0 200 90, 174 0 23 12, 174 7 23 12, 174 19 23 12",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>a</i><i style=\"margin: 10px 0 -5px\">b</i><i>c</i>",
            "0 0 200 90, 174 0 23 12, 174 22 23 12, 174 29 23 12",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>a</i><i style=\"margin: 0 0 7px\">b</i><i>c</i>",
            "0 0 200 90, 174 0 23 12, 174 12 23 12, 174 31 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><i style=\"margin: -5px 0 0\">b</i><i>c</i>",
            "0 0 200 90, 4 0 23 12, 4 7 23 12, 4 19 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><i style=\"margin: 10px 0 -5px\">b</i><i>c</i>",
            "0 0 200 90, 4 0 23 12, 4 22 23 12, 4 29 23 12",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>a</i><i style=\"margin: 0 0 7px\">b</i><i>c</i>",
            "0 0 200 90, 4 0 23 12, 4 12 23 12, 4 31 23 12",
        ),
        (
            "writing-mode: sideways-rl",
            "<i>a</i><i style=\"margin: -5px 0 0\">b</i><i>c</i>",
            "0 0 200 90, 174 0 23 12, 174 7 23 12, 174 19 23 12",
        ),
        (
            "writing-mode: sideways-rl",
            "<i>a</i><i style=\"margin: 10px 0 -5px\">b</i><i>c</i>",
            "0 0 200 90, 174 0 23 12, 174 22 23 12, 174 29 23 12",
        ),
        (
            "writing-mode: sideways-rl",
            "<i>a</i><i style=\"margin: 0 0 7px\">b</i><i>c</i>",
            "0 0 200 90, 174 0 23 12, 174 12 23 12, 174 31 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><i style=\"margin: -5px 0 0\">b</i><i>c</i>",
            "0 0 200 90, 3 78 23 12, 3 66 23 12, 3 59 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><i style=\"margin: 10px 0 -5px\">b</i><i>c</i>",
            "0 0 200 90, 3 78 23 12, 3 71 23 12, 3 49 23 12",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>a</i><i style=\"margin: 0 0 7px\">b</i><i>c</i>",
            "0 0 200 90, 3 78 23 12, 3 59 23 12, 3 47 23 12",
        ),
    ]);
}

#[test]
fn cells_with_other_lines_are_as_long_as_they_say() {
    check(&[
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: vertical-rl; height: 100px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 120 100",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: vertical-rl; max-height: 100px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 120 100",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: vertical-rl; min-height: 300px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 30 300",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: vertical-rl; height: 100px; padding: 10px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 140 120",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: vertical-rl; height: 100px; padding: 10px; box-sizing: border-box\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 140 100",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: sideways-lr; height: 100px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 120 100",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: sideways-lr; max-height: 100px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 120 100",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: sideways-lr; min-height: 300px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 30 300",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: sideways-lr; height: 100px; padding: 10px\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 140 120",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: sideways-lr; height: 100px; padding: 10px; box-sizing: border-box\">abcd abcd abcd abcd</table>",
            "0 0 200 90, 0 0 140 100",
        ),
        (
            "writing-mode: vertical-rl",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: horizontal-tb; width: 100px\">abcd abcd abcd abcd<td class=c style=\"padding: 0\">a</table>",
            "0 0 200 90, 100 0 100 120, 100 120 100 12",
        ),
        (
            "writing-mode: vertical-rl",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; writing-mode: horizontal-tb; max-width: 100px\">abcd abcd abcd abcd<td class=c style=\"padding: 0\">a</table>",
            "0 0 200 90, 100 0 100 120, 100 120 100 12",
        ),
        (
            "",
            "<div class=c style=\"display: table-cell; writing-mode: vertical-lr; height: 100px\">abcd abcd abcd abcd</div>",
            "0 0 200 90, 0 0 120 100",
        ),
        (
            "",
            "<table style=\"border-spacing: 0\"><tr><td class=c style=\"padding: 0; height: 100px\">ab<div class=c style=\"writing-mode: vertical-rl\">abcd abcd abcd abcd</div></table>",
            "0 0 200 90, 0 0 120 130, 0 30 120 100",
        ),
    ]);
}

#[test]
fn cells_with_other_lines_are_as_high_as_their_row() {
    check(&[
        (
            "height: 200px",
            "<table style=\"border-spacing: 0; height: 120px\"><tr><td style=\"padding: 0; writing-mode: vertical-rl; height: 60px\"><i>ab</i>cd <i>ab</i>cd</table>",
            "0 0 200 200, 19 0 23 24, 19 60 23 24",
        ),
        (
            "height: 200px",
            "<table style=\"border-spacing: 0; height: 120px\"><tr><td style=\"padding: 0; writing-mode: vertical-rl; max-height: 60px\"><i>ab</i>cd <i>ab</i>cd</table>",
            "0 0 200 200, 19 0 23 24, 19 60 23 24",
        ),
        (
            "height: 200px",
            "<table style=\"border-spacing: 0; height: 120px\"><tr><td style=\"padding: 0; writing-mode: sideways-lr; height: 60px\"><i>ab</i>cd <i>ab</i>cd</table>",
            "0 0 200 200, 18 96 23 24, 18 36 23 24",
        ),
        (
            "height: 200px",
            "<table style=\"border-spacing: 0; height: 120px\"><tr><td style=\"padding: 0; writing-mode: sideways-lr; max-height: 60px\"><i>ab</i>cd <i>ab</i>cd</table>",
            "0 0 200 200, 18 96 23 24, 18 36 23 24",
        ),
    ]);
}

#[test]
fn letters_stand_beside_each_other_in_one_square() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all\">ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all; font-size: 40px\">abc</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 162 20 46 40, 174 60 23 20",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>国</i><i style=\"text-combine-upright: all\">ab</i><i>国</i>",
            "0 0 200 90, 4 0 23 20, 4 20 23 20, 4 40 23 20",
        ),
        (
            "writing-mode: vertical-lr",
            "<i>国</i><i style=\"text-combine-upright: all; font-size: 40px\">abc</i><i>国</i>",
            "0 0 200 90, 4 0 23 20, -8 20 46 40, 4 60 23 20",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: sideways",
            "<i>国</i><i style=\"text-combine-upright: all\">ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "writing-mode: vertical-rl; text-orientation: sideways",
            "<i>国</i><i style=\"text-combine-upright: all; font-size: 40px\">abc</i><i>国</i>",
            "0 0 200 90, 166 0 23 20, 162 20 46 40, 166 60 23 20",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>国</i><i style=\"text-combine-upright: all\">ab</i><i>国</i>",
            "0 0 200 90, 3 70 23 20, 3 46 23 24, 3 26 23 20",
        ),
        (
            "writing-mode: sideways-lr",
            "<i>国</i><i style=\"text-combine-upright: all; font-size: 40px\">abc</i><i>国</i>",
            "0 0 200 90, 3 70 23 20, 22 18 46 72, 71 70 23 20",
        ),
        (
            "writing-mode: vertical-rl; letter-spacing: 5px",
            "<i>国</i><i style=\"text-combine-upright: all\">ab</i><i>国</i>",
            "0 0 200 90, 174 0 23 25, 174 25 23 20, 174 45 23 25",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all\"> a b </i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "writing-mode: vertical-rl; height: 50px",
            "<i>国</i><i>国</i><i style=\"text-combine-upright: all\">国 国</i><i>国</i>",
            "0 0 200 50, 174 0 23 20, 174 20 23 20, 144 0 23 20, 144 20 23 20",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all\">a<b>c</b>d</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 60, 174 40 23 20, 144 0 23 20",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all\"> </i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all\">&nbsp;</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all; white-space: pre\">a\nb</i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "writing-mode: vertical-rl",
            "<i>国</i><i style=\"text-combine-upright: all; white-space: pre\">  </i><i>国</i>",
            "0 0 200 90, 174 0 23 20, 174 20 23 20, 174 40 23 20",
        ),
        (
            "",
            "<i>国</i><i style=\"text-combine-upright: all\">ab</i><i>国</i>",
            "0 0 200 90, 0 3 20 23, 20 3 24 23, 44 3 20 23",
        ),
    ]);
}

#[test]
fn collapsed_borders_of_vertical_tables() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<table class=c style=\"border-collapse: collapse; \"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 168 0 32 72, 172 1 26 36, 172 37 26 35",
        ),
        (
            "writing-mode: vertical-rl",
            "<table class=c style=\"border-collapse: collapse; border: solid; border-width: 20px 0 0 30px\"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 146 0 54 90, 161 10 37 45, 161 55 37 35",
        ),
        (
            "writing-mode: vertical-lr",
            "<table class=c style=\"border-collapse: collapse; \"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 0 0 32 72, 4 1 26 36, 4 37 26 35",
        ),
        (
            "writing-mode: vertical-lr",
            "<table class=c style=\"border-collapse: collapse; border: solid; border-width: 20px 0 0 30px\"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 0 0 54 90, 15 10 37 45, 15 55 37 35",
        ),
        (
            "writing-mode: sideways-rl",
            "<table class=c style=\"border-collapse: collapse; \"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 168 0 32 72, 172 1 26 36, 172 37 26 35",
        ),
        (
            "writing-mode: sideways-rl",
            "<table class=c style=\"border-collapse: collapse; border: solid; border-width: 20px 0 0 30px\"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 146 0 54 90, 161 10 37 45, 161 55 37 35",
        ),
        (
            "writing-mode: sideways-lr",
            "<table class=c style=\"border-collapse: collapse; \"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 0 12 32 78, 4 53 26 34, 4 17 26 36",
        ),
        (
            "writing-mode: sideways-lr",
            "<table class=c style=\"border-collapse: collapse; border: solid; border-width: 20px 0 0 30px\"><tr><td class=c style=\"padding: 0; border: solid; border-width: 2px 4px 6px 8px; width: 20px; height: 30px\"><td class=c style=\"padding: 0; border-top: 10px solid; width: 20px; height: 30px\"></table>",
            "0 0 200 90, 0 2 54 88, 15 53 37 34, 15 12 37 41",
        ),
    ]);
}

#[cfg(feature = "floats")]
#[test]
fn boxes_with_other_lines_are_beside_floats() {
    check(&[
        (
            "writing-mode: vertical-rl",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:75%; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 180 0 20 23, 170 23 30 68",
        ),
        (
            "writing-mode: vertical-rl",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:80%; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 180 0 20 23, 150 0 30 72",
        ),
        (
            "writing-mode: vertical-rl",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:auto; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 180 0 20 23, 170 23 30 30",
        ),
        (
            "writing-mode: vertical-lr",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:75%; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 0 0 20 23, 0 23 30 68",
        ),
        (
            "writing-mode: vertical-lr",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:80%; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 0 0 20 23, 20 0 30 72",
        ),
        (
            "writing-mode: vertical-lr",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:auto; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 0 0 20 23, 0 23 30 30",
        ),
        (
            "writing-mode: sideways-lr",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:75%; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 0 68 20 23, 0 0 30 68",
        ),
        (
            "writing-mode: sideways-lr",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:80%; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 0 68 20 23, 20 18 30 72",
        ),
        (
            "writing-mode: sideways-lr",
            "<b class=f style=\"float:left; width:20px; height:25%\"></b><i style=\"display:block; width:30px; height:auto; writing-mode:horizontal-tb\">ab</i>",
            "0 0 200 90, 0 68 20 23, 0 38 30 30",
        ),
    ]);
}

#[test]
fn long_lines_in_a_container_without_a_height_are_as_long_as_the_page() {
    check(&[
        (
            "display: flex; height: auto; width: 300px",
            "<i style=\"display:block; writing-mode:vertical-rl\">ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab </i>",
            "0 0 300 469, 0 0 150 469",
        ),
        (
            "display: flex; max-height: 200px; height: auto; width: 300px",
            "<i style=\"display:block; writing-mode:vertical-rl\">ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab </i>",
            "0 0 300 200, 0 0 360 200",
        ),
        (
            "contain: size; height: auto; width: 300px",
            "<i style=\"display:block; writing-mode:vertical-rl\">ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab </i>",
            "0 0 300 0, 0 0 150 469",
        ),
        (
            "contain: size; max-height: 200px; height: auto; width: 300px",
            "<i style=\"display:block; writing-mode:vertical-rl\">ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab </i>",
            "0 0 300 0, 0 0 360 200",
        ),
        (
            "min-height: 600px; max-height: 100px; height: auto; width: 300px",
            "<i style=\"display:block; writing-mode:vertical-rl\">ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab </i>",
            "0 0 300 600, 0 0 150 469",
        ),
        (
            "display: flex; min-height: 100px; height: auto; width: 300px",
            "<i style=\"display:block; writing-mode:vertical-rl\">ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab ab </i>",
            "0 0 300 469, 0 0 150 469",
        ),
    ]);
}

/// How much narrower than they are in the font the letters of `text` are, where that is 20px large
fn made_narrower(text: &str) -> Vec<f32> {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(756, 469, 1.0, ColorScheme::Light)),
        font_ctx: Some(crate::test_html::narrow_forms_font_ctx()),
        ..DocumentConfig::default()
    };
    let style = "writing-mode: vertical-rl; text-combine-upright: all; font: 20px monospace";
    let html = format!("<!DOCTYPE html><p id=p style='{style}'>{text}</p>");
    let mut doc = crate::test_html::load(&html, config);
    doc.resolve(0.0);
    let node = &doc.nodes[doc.query_selector("#p").unwrap().unwrap()];
    let text = node
        .element_data()
        .and_then(|e| e.inline_layout_data.as_deref())
        .unwrap();
    let runs = text
        .layout
        .lines()
        .flat_map(|line| line.runs().collect::<Vec<_>>());
    runs.map(|run| text.in_square(&run).unwrap().scale)
        .collect()
}

#[test]
fn letters_too_wide_for_their_square_are_in_the_narrower_forms_of_the_font() {
    let is = |text, scale: f32| {
        let made = made_narrower(text);
        assert!(
            made.iter().all(|own| (own - scale).abs() < 0.01),
            "{text} {made:?}"
        );
    };
    is("a", 1.0);
    // half of an em each, a third of it, and none is narrow enough
    is("ab", 1.0);
    is("aba", 1.0);
    is("abab", 1.1 / 4.0);
}
