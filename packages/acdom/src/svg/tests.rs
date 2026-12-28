//! What the tree of an `<svg>` says: where things are, in the font Go Mono (0.6 em an advance)

use kurbo::{Affine, Point, Rect};

use super::{Item, Kind, Paint, SvgTree, Text, build};
use crate::{BaseDocument, DocumentConfig};

/// The advance of Go Mono at 100 px
const EM: f64 = 122_900.0 / 2048.0;

fn page(svg: &str) -> BaseDocument {
    let config = DocumentConfig {
        font_ctx: Some(crate::test_html::go_mono_font_ctx()),
        ..DocumentConfig::default()
    };
    let style = "<style>text { font: 100px monospace }</style>";
    let mut doc = crate::test_html::load(&format!("<!DOCTYPE html>{style}{svg}"), config);
    doc.resolve(0.0);
    doc
}

/// The tree of an `<svg>` of 1000 by 1000 px with `content`
fn tree(content: &str) -> SvgTree {
    tree_of(&format!(
        "<svg width=1000 height=1000 xmlns:xlink='http://www.w3.org/1999/xlink'>{content}</svg>"
    ))
}

fn tree_of(svg: &str) -> SvgTree {
    let doc = page(svg);
    let svg = doc.query_selector("svg").ok().flatten().expect("an <svg>");
    build(&doc, svg, (1000.0, 1000.0)).0
}

/// Every item, those around first, with the transform to the content box
fn walk<'a>(items: &'a [Item], at: Affine, visit: &mut dyn FnMut(&'a Item, Affine)) {
    for item in items {
        let own = at * item.transform;
        visit(item, own);
        if let Kind::Group(group) = &item.kind {
            walk(&group.items, own * group.transform, visit);
        }
    }
}

fn all(tree: &SvgTree) -> Vec<(&Item, Affine)> {
    let mut out = Vec::new();
    walk(&tree.items, tree.transform, &mut |item, at| {
        out.push((item, at))
    });
    out
}

fn texts(tree: &SvgTree) -> Vec<&Text> {
    let text = |(item, _): (&'_ Item, Affine)| match &item.kind {
        Kind::Text(_) => Some(std::ptr::from_ref(item)),
        _ => None,
    };
    let found: Vec<_> = all(tree).into_iter().filter_map(text).collect();
    let mut out = Vec::new();
    walk(&tree.items, tree.transform, &mut |item, _| {
        if let Kind::Text(text) = &item.kind {
            out.push(&**text);
        }
    });
    assert_eq!(found.len(), out.len());
    out
}

/// Where the characters start on their baselines, in the order they are on the line
fn starts(tree: &SvgTree) -> Vec<(f64, f64)> {
    let of = |text: &Text| {
        let start = |(_, to): &(Rect, Affine)| {
            let p = *to * Point::ORIGIN;
            (p.x, p.y)
        };
        text.cells.iter().map(start).collect::<Vec<_>>()
    };
    texts(tree).into_iter().flat_map(of).collect()
}

#[track_caller]
fn assert_starts(content: &str, expected: &[(f64, f64)]) {
    let got = starts(&tree(content));
    let near =
        |(a, b): (&(f64, f64), &(f64, f64))| (a.0 - b.0).abs() < 0.1 && (a.1 - b.1).abs() < 0.1;
    assert!(
        got.len() == expected.len() && got.iter().zip(expected).all(near),
        "{content}: {got:?}, not {expected:?}"
    );
}

#[track_caller]
fn assert_rect(got: Option<Rect>, expected: Rect) {
    let got = got.expect("a box");
    let near = |a: f64, b: f64| (a - b).abs() < 0.1;
    assert!(
        near(got.x0, expected.x0)
            && near(got.y0, expected.y0)
            && near(got.x1, expected.x1)
            && near(got.y1, expected.y1),
        "{got:?}, not {expected:?}"
    );
}

#[test]
fn characters_follow_each_other() {
    assert_starts(
        "<text x=10 y=200>abc</text>",
        &[(10.0, 200.0), (10.0 + EM, 200.0), (10.0 + 2.0 * EM, 200.0)],
    );
}

#[test]
fn white_space_collapses_across_elements_and_goes_at_both_ends() {
    assert_starts(
        "<text> a <tspan> b </tspan> </text>",
        &[(0.0, 0.0), (EM, 0.0), (2.0 * EM, 0.0)],
    );
    assert_starts(
        "<text xml:space=preserve> a</text>",
        &[(0.0, 0.0), (EM, 0.0)],
    );
    assert_starts(
        "<g xml:space=preserve><text> a</text></g>",
        &[(0.0, 0.0), (EM, 0.0)],
    );
}

#[test]
fn lists_position_characters_and_those_after_follow() {
    assert_starts(
        "<text x='10 300' y='50 60'>abc</text>",
        &[(10.0, 50.0), (300.0, 60.0), (300.0 + EM, 60.0)],
    );
    assert_starts(
        "<text x=10 dx='0 5' dy='1 2'>abc</text>",
        &[(10.0, 1.0), (15.0 + EM, 3.0), (15.0 + 2.0 * EM, 3.0)],
    );
}

#[test]
fn an_inner_position_wins_and_the_outer_list_counts_on() {
    assert_starts(
        "<text x='10 20 30 40'>a<tspan x=500>b</tspan>c</text>",
        &[(10.0, 0.0), (500.0, 0.0), (30.0, 0.0)],
    );
}

#[test]
fn a_position_does_not_take_a_grapheme_apart() {
    // the second position is the one of the mark
    let got = starts(&tree("<text x='10 200 300'>a\u{301}b</text>"));
    assert_eq!(got.len(), 2, "{got:?}");
    assert!((got[1].0 - 300.0).abs() < 0.1, "{got:?}");
}

#[test]
fn text_is_anchored_chunk_by_chunk() {
    assert_starts(
        "<text x=500 text-anchor=middle>ab</text>",
        &[(500.0 - EM, 0.0), (500.0, 0.0)],
    );
    assert_starts(
        "<text x=500 text-anchor=end>a<tspan x=300>b</tspan></text>",
        &[(500.0 - EM, 0.0), (300.0 - EM, 0.0)],
    );
}

#[test]
fn text_length_spreads_what_is_in_it() {
    let extra = (400.0 - 3.0 * EM) / 2.0;
    assert_starts(
        "<text textLength=400>abc</text>",
        &[(0.0, 0.0), (EM + extra, 0.0), (400.0 - EM, 0.0)],
    );
    let scaled = 400.0 / 3.0;
    assert_starts(
        "<text textLength=400 lengthAdjust=spacingAndGlyphs>abc</text>",
        &[(0.0, 0.0), (scaled, 0.0), (2.0 * scaled, 0.0)],
    );
    assert_starts("<text textLength=0>ab</text>", &[(0.0, 0.0), (EM, 0.0)]);
}

#[test]
fn text_runs_along_a_path_and_what_is_past_it_is_not_there() {
    let path = "<path id=p d='M 100 0 V 150'/>";
    assert_starts(
        &format!("{path}<text><textPath href=#p>abc</textPath></text>"),
        &[(100.0, 0.0), (100.0, EM)],
    );
    assert_starts(
        &format!("{path}<text><textPath href=#p startOffset=50%>a</textPath></text>"),
        &[(100.0, 75.0)],
    );
    assert_starts(
        &format!("{path}<text><textPath href=#none>a</textPath></text>"),
        &[],
    );
}

#[test]
fn a_path_length_of_zero_pushes_any_offset_past_the_end() {
    let path = "<path id=p pathLength=0 d='M 0 0 H 900'/>";
    let at = |offset: &str| {
        let text = format!("<text><textPath href=#p startOffset={offset}>a</textPath></text>");
        starts(&tree(&format!("{path}{text}"))).len()
    };
    assert_eq!((at("0"), at("1"), at("10%")), (1, 0, 1));
}

#[test]
fn vertical_text_runs_down() {
    let got = starts(&tree(
        "<text x=100 y=10 writing-mode=vertical-rl text-orientation=sideways>ab</text>",
    ));
    assert_eq!(got.len(), 2);
    assert!((got[1].1 - got[0].1 - EM).abs() < 0.1, "{got:?}");
    assert!((got[1].0 - got[0].0).abs() < 0.1, "{got:?}");
}

#[test]
fn the_box_of_text_is_as_high_as_its_font() {
    let tree = tree("<text x=10 y=200>ab</text>");
    let (ascent, descent) = (193_500.0 / 2048.0, 43_200.0 / 2048.0);
    assert_rect(
        tree.items[0].bounds,
        Rect::new(10.0, 200.0 - ascent, 10.0 + 2.0 * EM, 200.0 + descent),
    );
}

fn solid(paint: Option<&Paint>) -> [u8; 4] {
    match paint {
        Some(Paint::Solid(color)) => color.to_rgba8().to_u8_array(),
        other => panic!("{other:?} is no colour"),
    }
}

#[test]
fn decorations_are_painted_as_what_decorates() {
    let tree = tree(
        "<g text-decoration=underline fill=#f00>
            <text fill=#0f0><tspan fill=#00f text-decoration=line-through>a</tspan></text></g>",
    );
    let text = texts(&tree)[0];
    assert_eq!(text.under.len(), 1);
    assert_eq!(text.over.len(), 1);
    assert_eq!(solid(text.under[0].fill.as_ref()), [255, 0, 0, 255]);
    assert_eq!(solid(text.over[0].fill.as_ref()), [0, 0, 255, 255]);
    assert_eq!(solid(text.fill.as_ref()), [0, 0, 255, 255]);
}

#[test]
fn an_element_without_a_box_decorates_nothing() {
    for svg in [
        "<text><tspan text-decoration=underline display=contents>a</tspan></text>",
        "<g text-decoration=underline display=contents><text>a</text></g>",
    ] {
        let tree = tree(svg);
        assert_eq!(texts(&tree)[0].under.len(), 0, "{svg}");
    }
}

#[test]
fn a_shadow_widens_what_text_may_paint() {
    let of = |style: &str| tree(&format!("<text style='{style}'>a</text>")).items[0].ink;
    let (plain, shadowed) = (
        of("").unwrap(),
        of("text-shadow: 30px 40px 10px red").unwrap(),
    );
    assert!((shadowed.x1 - plain.x1 - 45.0).abs() < 0.1);
    assert!((shadowed.y1 - plain.y1 - 55.0).abs() < 0.1);
}

#[test]
fn ex_is_measured() {
    let doc = page("<svg><text>a</text></svg>");
    let text = doc.query_selector("text").ok().flatten().unwrap();
    let ex = crate::font_metrics::x_height(&doc.font_ctx, doc.nodes[text].style().unwrap());
    let ch = crate::font_metrics::zero_advance(&doc.font_ctx, doc.nodes[text].style().unwrap());
    assert!(ex > 45.0 && ex < 60.0 && ex != 50.0, "{ex}");
    // the subset has no zero
    assert!(ch == 50.0 || (ch - EM).abs() < 0.1, "{ch}");
    assert_starts("<text x=2ex>a</text>", &[(2.0 * ex, 0.0)]);
}

#[test]
fn a_view_box_is_fitted_and_nested_viewports_clip() {
    let tree = tree_of(
        "<svg viewBox='0 0 10 20'><svg x=1 y=2 width=3 height=4><rect width=9 height=9 /></svg></svg>",
    );
    assert_eq!(
        tree.transform.as_coeffs(),
        [50.0, 0.0, 0.0, 50.0, 250.0, 0.0]
    );
    let Kind::Group(inner) = &tree.items[0].kind else {
        panic!("a nested <svg> is a group");
    };
    assert_eq!(inner.clip, Some(Rect::new(1.0, 2.0, 4.0, 6.0)));
}

#[test]
fn a_use_shows_a_copy_that_answers_for_it() {
    let tree = tree(
        "<defs><g id=a fill=#f00><rect width=5 height=5 /></g></defs><use href=#a x=10 y=20 />",
    );
    let all = all(&tree);
    let (rect, at) = all.last().expect("the copy of the <rect>");
    assert_eq!(*at * Point::ORIGIN, Point::new(10.0, 20.0));
    assert_eq!(rect.owner, tree.items[0].node);
    assert_ne!(rect.owner, rect.node);
}

#[test]
fn references_that_never_end_are_not_followed() {
    let items = |content: &str| all(&tree(content)).len();
    assert_eq!(items("<g id=a><use href=#a /></g>"), 1);
    // each shows the other
    items("<g id=a><use href=#b /></g><g id=b><use href=#a /></g>");
    // two to the power of thirty rectangles
    let mut bomb = "<defs><g id=g0><rect width=1 height=1 /></g>".to_string();
    for n in 1..=30 {
        let last = n - 1;
        bomb += &format!("<g id=g{n}><use href=#g{last} /><use href=#g{last} /></g>");
    }
    let count = items(&format!("{bomb}</defs><use href=#g30 />"));
    assert!(count < 1 << 18, "{count}");
}

#[test]
fn gradients_and_clip_paths_are_resolved() {
    let tree = tree(
        "<linearGradient id=g><stop stop-color=red /><stop offset=1 /></linearGradient>
        <clipPath id=c clipPathUnits=objectBoundingBox><rect width=.5 height=1 /></clipPath>
        <rect x=10 width=40 height=20 fill='url(#g)' clip-path='url(#c)' />",
    );
    let item = &tree.items[0];
    let Kind::Shape(shape) = &item.kind else {
        panic!("a <rect> is a shape");
    };
    assert!(matches!(shape.fill, Some(Paint::Gradient(..))));
    let clips = &item.effects.as_ref().expect("a clip").clips;
    let clip = kurbo::Shape::bounding_box(&clips[0].shapes[0].path);
    assert_rect(Some(clip), Rect::new(10.0, 0.0, 30.0, 20.0));
}

#[test]
fn text_after_a_length_moves_with_it() {
    // one more step than the gaps there are, as in browsers
    let step = 200.0 - 2.0 * EM;
    assert_starts(
        "<text><tspan textLength=200>ab</tspan><tspan textLength=100>c</tspan>d<tspan x=700>e</tspan></text>",
        &[
            (0.0, 0.0),
            (EM + step, 0.0),
            (2.0 * EM + 2.0 * step, 0.0),
            (3.0 * EM + 2.0 * step, 0.0),
            (700.0, 0.0),
        ],
    );
}

#[test]
fn many_elements_in_a_text_take_time_by_their_number() {
    const MANY: usize = 8_000;
    let one = "<tspan textLength=70 text-decoration=underline>a</tspan>";
    let tree = tree(&format!("<text>{}</text>", one.repeat(MANY)));
    assert_eq!(texts(&tree).len(), MANY);
    let positions = "1 ".repeat(MANY);
    let nested = "<tspan unicode-bidi=isolate>".repeat(100);
    let text = "a".repeat(MANY);
    let controls = tree_of(&format!(
        "<svg><text x='{positions}'>{nested}{text}</text></svg>"
    ));
    assert_eq!(starts(&controls).len(), MANY);
}

#[test]
fn what_is_in_many_boxes_is_drawn_for_each_once_more() {
    let path = "<path d='M 0 0 h 100 v 100 z' stroke=red stroke-width=8 vector-effect=non-scaling-stroke />";
    let stroke = |content: &str| {
        let tree = tree(content);
        let (item, at) = *all(&tree).last().expect("the path");
        let Kind::Shape(shape) = &item.kind else {
            panic!("a shape")
        };
        at.transform_rect_bbox(shape.stroke_box(item.bounds).expect("a stroke box"))
    };
    let half = "<g style='transform-box: fill-box; transform: scale(0.5)'>";
    let two = stroke(&format!("{half}{half}{path}</g></g>"));
    let same = "<g style='transform-box: fill-box; transform: translate(0px)'>";
    let (open, close) = (same.repeat(60), "</g>".repeat(62));
    let nested = stroke(&format!("{half}{open}{half}{path}{close}"));
    assert_eq!(nested, two);
    assert!(
        (two.width() - 25.0).abs() > 8.0,
        "the stroke keeps its width: {two:?}"
    );
}

#[test]
fn the_dots_of_decorations_are_counted_over_the_whole_tree() {
    let text = "<text textLength=900000 text-decoration='underline dotted 1px'>ab</text>";
    let tree = tree(&text.repeat(40));
    let elements = |text: &Text| text.under.iter().map(|l| l.path.elements().len()).sum();
    let lines: Vec<usize> = texts(&tree).into_iter().map(elements).collect();
    assert!(lines.iter().sum::<usize>() < 1 << 20, "{lines:?}");
    assert!(lines.iter().all(|n| *n > 0));
}

#[test]
fn the_dashes_of_strokes_are_counted_over_the_whole_tree() {
    let line = "<path d='M0 0H300000' stroke=red stroke-dasharray=1 />";
    let tree = tree(&line.repeat(8));
    let dashes: Vec<u32> = all(&tree)
        .into_iter()
        .map(|(item, _)| match &item.kind {
            Kind::Shape(shape) => shape.pen.as_ref().expect("a pen"),
            _ => panic!("a <path> is a shape"),
        })
        .inspect(|pen| assert_eq!(pen.stroke.dash_pattern.is_empty(), pen.dashes == 0))
        .map(|pen| pen.dashes)
        .collect();
    assert_eq!(dashes.len(), 8);
    assert!(dashes[0] >= 300_000, "{dashes:?}");
    assert_eq!(dashes[7], 0, "a line past the limit is solid: {dashes:?}");
    assert!(
        dashes.iter().sum::<u32>() <= super::shape::MAX_DASHES,
        "{dashes:?}"
    );
}

#[test]
fn the_lines_of_many_elements_around_many_chunks_come_to_an_end() {
    let open = "<tspan text-decoration=underline>".repeat(400);
    let chunks = "<tspan y=0>a</tspan>".repeat(400);
    let tree = tree(&format!(
        "<text>{open}{chunks}{}</text>",
        "</tspan>".repeat(400)
    ));
    let texts = texts(&tree);
    assert_eq!(texts.len(), 400, "the text is all there");
    let lines: usize = texts.iter().map(|text| text.under.len()).sum();
    assert!(lines > 400);
    assert!(lines <= super::text::MAX_STRETCHES, "{lines}");
}

#[test]
fn what_copies_are_made_of_is_counted_over_the_whole_tree() {
    let long = "h1v1".repeat(5_000);
    let copies = "<use href=#p />".repeat(600);
    let tree = tree(&format!(
        "<defs><path id=p d='M0 0{long}' /></defs>{copies}<rect width=5 height=5 />"
    ));
    let paths: Vec<usize> = all(&tree)
        .into_iter()
        .filter_map(|(item, _)| match &item.kind {
            Kind::Shape(shape) => Some(shape.path.elements().len()),
            _ => None,
        })
        .collect();
    let sum: usize = paths.iter().sum();
    assert!(paths[0] > 10_000);
    assert!(sum < 1 << 22, "{sum}");
    assert!(
        *paths.last().expect("a shape") < 10,
        "what is no copy is there"
    );
}

/// A map may be in one path (`acss::limits::PATH_COMMANDS`)
#[test]
fn a_path_of_very_many_commands_is_drawn() {
    let tree = tree(&format!("<path d='M0 0{}' />", "h1v1".repeat(100_000)));
    let Kind::Shape(shape) = &all(&tree)[0].0.kind else {
        panic!("a <path> is a shape");
    };
    assert_eq!(shape.path.elements().len(), 200_001);
}

/// Each measures the path it is on
#[test]
fn the_paths_that_text_is_on_are_counted() {
    let long = "h1v1".repeat(50_000);
    let on = "<textPath href=#p>a</textPath>".repeat(100);
    let tree = tree(&format!(
        "<defs><path id=p d='M0 0{long}' /></defs><text>{on}</text>"
    ));
    let shown = texts(&tree).len();
    assert!((10..30).contains(&shown), "{shown}");
}

#[test]
fn the_dashes_of_lines_on_text_are_as_many_as_the_lines_are_long() {
    let tree = tree(
        "<text textLength=900000 lengthAdjust=spacingAndGlyphs stroke=red stroke-dasharray=1 text-decoration=underline>ab</text>",
    );
    let text = texts(&tree)[0];
    let pen = text.pen.as_ref().expect("a pen");
    assert!(
        (1_000_000..).contains(&pen.dashes) || pen.stroke.dash_pattern.is_empty(),
        "{}",
        pen.dashes
    );
    // over a million: there may not be as many
    let line = text.under[0].pen.as_ref().expect("a pen");
    assert_eq!((line.dashes, line.stroke.dash_pattern.len()), (0, 0));
}

/// The path and the places of a text are written in attributes
#[test]
fn what_is_in_the_attributes_of_copied_text_is_counted() {
    let copies = "<use href=#p />".repeat(20_000);
    for text in [
        format!(
            "<text id=p><textPath path='M0 0{}'>a</textPath></text>",
            "h9v9".repeat(5_000)
        ),
        format!("<text id=p x='{}'>a</text>", "1 ".repeat(50_000)),
    ] {
        let tree = tree(&format!("{text}{copies}"));
        let shown = texts(&tree).len();
        assert!((10..2_000).contains(&shown), "{shown}");
    }
}

/// How much is in a mask may depend on the size of what it is on, which is only known when that is laid out
#[test]
fn what_boxes_refer_to_is_counted_at_their_size() {
    let long = "h1v1".repeat(5_000);
    let copies = "<use href=#p />".repeat(100);
    let boxes = "<div class=b style='width:900px;height:9px;mask:url(#m)'></div>".repeat(30);
    let doc = page(&format!(
        "<svg><defs><path id=p d='M0 0{long}' /><mask id=m><svg width='calc(100% - 100px)' height=9>{copies}</svg></mask></defs></svg>{boxes}"
    ));
    let boxes = doc.query_selector_all(".b").expect("a selector");
    let shown = |node: &crate::NodeId| {
        let effects = doc.svg_effects(*node).expect("a mask");
        let mut elements = 0;
        let super::MaskSource::Element(mask) = &effects.masks[0].source else {
            return 0;
        };
        walk(&mask.items, Affine::IDENTITY, &mut |item, _| {
            if let Kind::Shape(shape) = &item.kind {
                elements += shape.path.elements().len();
            }
        });
        elements
    };
    // the same in each frame
    for _ in 0..2 {
        let shown: Vec<usize> = boxes.iter().map(shown).collect();
        assert!(shown[0] > 1_000_000, "{shown:?}");
        assert_eq!(shown[29], 0, "{shown:?}");
        assert!(
            shown.iter().sum::<usize>() < super::MOST_WORK * 3 / 2,
            "{shown:?}"
        );
    }
}

/// Each `<svg>`, and each box with a mask, has what it is limited to, but not when there are many
#[test]
fn copies_are_counted_over_the_whole_page() {
    let mut bomb = "<g id=g0><rect width=1 height=1 /></g>".to_string();
    for n in 1..=20 {
        let last = n - 1;
        bomb += &format!("<g id=g{n}><use href=#g{last} /><use href=#g{last} /></g>");
    }
    let bomb = format!("<svg><defs>{bomb}<mask id=m><use href=#g20 /></mask></defs></svg>");
    let many = "<svg class=u width=9 height=9><use href=#g20 /></svg>".repeat(30);
    let boxes = "<div class=b style='mask:url(#m);height:1px'></div>".repeat(30);
    let mut doc = page(&format!(
        "{bomb}{boxes}{many}<svg id=last width=9 height=9><use href=#g3 /></svg>"
    ));
    assert!(
        doc.svg_work() < super::MOST_WORK * 3 / 2,
        "{}",
        doc.svg_work()
    );
    assert!(doc.svg_work() > super::MOST_WORK / 2);
    let shapes = |doc: &BaseDocument, id: &str| {
        let node = by_id(doc, id);
        let element = doc.nodes[node].element_data().expect("an element");
        match element.image_data() {
            Some(crate::node::ImageData::Svg(data)) => {
                all(&data.as_inline().expect("an <svg>").tree).len()
            }
            _ => 0,
        }
    };
    assert!(shapes(&doc, "last") < 2);
    // what is gone leaves its room to others
    for node in doc.query_selector_all(".u, .b").expect("a selector") {
        doc.mutate().remove_and_drop_node(node);
    }
    doc.resolve(0.0);
    assert!(doc.svg_work() < 1000, "{}", doc.svg_work());
    assert!(shapes(&doc, "last") > 8);
}

#[test]
fn a_gradient_takes_its_stops_from_far_and_not_from_itself() {
    let mut gradients =
        "<linearGradient id=g0><stop stop-color=red /><stop offset=1 /></linearGradient>\
                         <linearGradient id=a href=#b /><linearGradient id=b href=#a />"
            .to_string();
    for n in 1..=100 {
        gradients += &format!("<linearGradient id=g{n} href=#g{} />", n - 1);
    }
    let tree = tree(&format!(
        "{gradients}<rect width=9 height=9 fill='url(#g100)' /><rect width=9 height=9 fill='url(#a)' />"
    ));
    let fills: Vec<_> = (tree.items.iter())
        .map(|item| match &item.kind {
            Kind::Shape(shape) => &shape.fill,
            _ => panic!("a <rect> is a shape"),
        })
        .collect();
    assert!(matches!(fills[0], Some(Paint::Gradient(..))));
    assert!(fills[1].is_none());
}

/// A page whose `<image>`s are two red px side by side
fn with_picture(attributes: &str) -> BaseDocument {
    let config = DocumentConfig {
        net_provider: Some(std::sync::Arc::new(Data)),
        ..DocumentConfig::default()
    };
    let picture =
        "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='2' height='1'/>";
    let page =
        format!("<svg width=100 height=100><image id=i {attributes} href=\"{picture}\" /></svg>");
    let mut doc = crate::test_html::load(&page, config);
    for _ in 0..3 {
        doc.resolve(0.0);
    }
    doc
}

/// Answers `data:` URLs that are text
struct Data;

impl crate::traits::net::NetProvider for Data {
    fn fetch(
        &self,
        _: usize,
        request: crate::traits::net::Request,
        handler: Box<dyn crate::traits::net::NetHandler>,
    ) {
        let url = request.url.to_string();
        let (_, data) = url.split_once(',').expect("a data: URL");
        let bytes: Vec<u8> = percent_encoding::percent_decode_str(data).collect();
        handler.bytes(url.clone(), bytes.into());
    }
}

fn picture_of(doc: &BaseDocument) -> Option<(Option<Rect>, [f64; 6], Option<Rect>)> {
    let svg = doc.query_selector("svg").ok().flatten().expect("an <svg>");
    let tree = build(doc, svg, (100.0, 100.0)).0;
    let item = tree.items.first()?;
    match &item.kind {
        Kind::Image(picture) => Some((item.bounds, picture.transform.as_coeffs(), picture.clip)),
        other => panic!("{other:?} is no picture"),
    }
}

#[test]
fn an_image_is_loaded_and_fitted() {
    let of = |attributes: &str| picture_of(&with_picture(attributes)).expect("a picture");
    let (bounds, transform, clip) = of("x=10 y=20");
    assert_eq!(bounds, Some(Rect::new(10.0, 20.0, 12.0, 21.0)));
    assert_eq!((transform, clip), ([1.0, 0.0, 0.0, 1.0, 10.0, 20.0], None));
    // the other side by its ratio
    assert_eq!(of("width=10").0, Some(Rect::new(0.0, 0.0, 10.0, 5.0)));
    // an SVG is made for the size it gets
    let (_, transform, clip) = of("width=10 height=10");
    assert_eq!((transform, clip), ([1.0, 0.0, 0.0, 1.0, 0.0, 2.5], None));
    let (_, transform, clip) = of("width=10 height=10 preserveAspectRatio='xMidYMid slice'");
    assert_eq!(transform, [1.0, 0.0, 0.0, 1.0, -5.0, 0.0]);
    assert_eq!(clip, Some(Rect::new(0.0, 0.0, 10.0, 10.0)));
}

#[test]
fn an_image_without_a_link_shows_nothing() {
    let mut doc = with_picture("width=10 height=10");
    let image = doc.query_selector("image").ok().flatten().unwrap();
    let name = crate::QualName::new(None, markup5ever::ns!(), "href".into());
    doc.mutate().clear_attribute(image, name);
    doc.resolve(0.0);
    assert!(picture_of(&doc).is_none());
}

fn by_id(doc: &BaseDocument, id: &str) -> crate::NodeId {
    doc.get_element_by_id(id).expect("an element of that id")
}

/// The transform of the box of the `<foreignObject>` `#f` to its `<svg>`, and its size
fn placed(doc: &BaseDocument) -> ([f64; 6], (f32, f32)) {
    let node = &doc.nodes[by_id(doc, "f")];
    let to = node.transform().as_deref().expect("a transform");
    let size = node.final_layout().size;
    (to.as_coeffs(), (size.width, size.height))
}

#[test]
fn a_foreign_object_is_laid_out_where_the_tree_has_it() {
    let doc = page(
        "<svg width=200 height=200 viewBox='0 0 100 100'><g transform='translate(10 20)'>\
         <foreignObject id=f x=5 y=5 width=40% height=30><div id=d>x</div></foreignObject>\
         </g></svg>",
    );
    assert_eq!(
        placed(&doc),
        ([2.0, 0.0, 0.0, 2.0, 30.0, 50.0], (40.0, 30.0))
    );
    let width = doc.nodes[by_id(&doc, "d")].final_layout().size.width;
    assert_eq!(width, 40.0);
}

#[test]
fn a_zoomed_foreign_object_is_laid_out_in_zoomed_px() {
    let doc = page(
        "<svg width=100 height=100 style='zoom: 2'>\
         <foreignObject id=f x=5 y=5 width=40 height=30><div>x</div></foreignObject></svg>",
    );
    assert_eq!(
        placed(&doc),
        ([1.0, 0.0, 0.0, 1.0, 10.0, 10.0], (80.0, 60.0))
    );
}

#[test]
fn a_foreign_object_shown_nowhere_takes_no_hits() {
    let doc = page(
        "<style>body { margin: 0 }</style><svg id=s width=200 height=200><defs>\
         <foreignObject id=f width=50 height=50><div id=d>xxxxxxxxx</div></foreignObject>\
         </defs></svg>",
    );
    assert_eq!(placed(&doc).1, (0.0, 0.0));
    assert_eq!(doc.hit(5.0, 5.0).map(|h| h.node_id), Some(by_id(&doc, "s")));
}

#[test]
fn a_copied_foreign_object_is_laid_out_for_its_first_place() {
    let svg = "<svg width=200 height=200><defs><g id=g>\
               <foreignObject id=f width=50 height=50><div>x</div></foreignObject></g></defs>\
               <use href='#g' x=20 /><use href='#g' x=100 /></svg>";
    let doc = page(svg);
    assert_eq!(
        placed(&doc),
        ([1.0, 0.0, 0.0, 1.0, 20.0, 0.0], (50.0, 50.0))
    );
    let tree = tree_of(svg);
    let marks = all(&tree)
        .into_iter()
        .filter_map(|(item, _)| match &item.kind {
            Kind::Foreign(foreign) => Some(foreign.placed),
            _ => None,
        });
    assert_eq!(marks.collect::<Vec<_>>(), [true, false]);
}

#[test]
fn a_foreign_object_of_another_svg_is_not_shown() {
    let doc = page(
        "<svg width=1 height=1><foreignObject id=f width=50 height=50></foreignObject></svg>\
         <svg id=s width=200 height=200><use href='#f' /></svg>",
    );
    let tree = build(&doc, by_id(&doc, "s"), (200.0, 200.0)).0;
    assert!(!tree.holds_boxes());
}

#[test]
fn a_foreign_object_appears_with_the_box_of_its_svg() {
    let mut doc = page(
        "<svg id=s width=0 height=200><foreignObject id=f width=50 height=50>\
         <div>x</div></foreignObject></svg>",
    );
    let width = crate::QualName::new(None, markup5ever::ns!(), "width".into());
    let svg = by_id(&doc, "s");
    doc.mutate().set_attribute(svg, width, "100");
    doc.resolve(0.0);
    assert_eq!(placed(&doc), ([1.0, 0.0, 0.0, 1.0, 0.0, 0.0], (50.0, 50.0)));
}

/// What is in the documents below, as Chrome 159 answers for the same page
const SCENE: &str = "<style>body { margin: 0 } svg { display: block }\
    text { font: 20px monospace }</style>\
    <svg id=s width=600 height=400><defs>\
    <marker id=m markerWidth=20 markerHeight=20 markerUnits=userSpaceOnUse overflow=visible>\
    <rect width=20 height=20 /></marker>\
    <rect id=indefs x=1 y=2 width=30 height=40 />\
    <clipPath id=cp><rect id=incp width=20 height=100 /></clipPath>\
    <mask id=mk><rect width=20 height=100 fill=white /></mask>\
    <g id=copied><rect id=orig x=5 y=300 width=20 height=20 /></g></defs>\
    <rect id=st x=20 y=20 width=40 height=40 stroke=red stroke-width=10 />\
    <path id=dash d='M100 20H200' stroke=red stroke-width=10 stroke-dasharray='20 20' fill=none />\
    <path id=open d='M220 10 L260 10 L260 50' fill=blue />\
    <path id=mk1 d='M300 10 h10' stroke=red marker-end='url(#m)' />\
    <rect id=clipped x=0 y=100 width=100 height=50 clip-path='url(#cp)' />\
    <rect id=masked x=0 y=160 width=100 height=50 mask='url(#mk)' />\
    <text id=t x=100 y=130>ab<tspan id=ts dy=10>cdef</tspan>gh</text>\
    <g id=rot transform='rotate(45 300 150)'>\
    <rect id=rr x=280 y=130 width=40 height=40 stroke=red stroke-width=4 /></g>\
    <use id=u href='#copied' x=20 />\
    <line id=ln x1=10 y1=250 x2=60 y2=250 stroke=black stroke-width=6 stroke-linecap=round />\
    <g id=empty></g>\
    <g id=gdn><rect display=none width=5 height=5 /><rect width=0 height=9 x=400 y=5 />\
    <rect x=410 y=20 width=5 height=5 /></g>\
    <foreignObject id=fo x=400 y=100 width=50 height=50>\
    <div id=fd style='width: 20px; height: 20px'></div></foreignObject>\
    <rect id=over x=440 y=100 width=30 height=30 fill=green />\
    <svg id=nested x=500 y=100 width=50 height=50>\
    <rect id=inn x=40 y=40 width=30 height=30 /></svg></svg>\
    <svg id=vis width=50 height=50 style='overflow: visible'>\
    <rect id=outr x=60 y=0 width=20 height=20 /></svg>\
    <svg id=pn width=50 height=50 style='pointer-events: none'>\
    <rect id=pr width=20 height=20 style='pointer-events: auto' /></svg>";

#[test]
fn hits_are_on_what_chrome_says() {
    let doc = page(SCENE);
    let at = |x: f32, y: f32| {
        let mut node = doc.hit(x, y)?.node_id;
        if doc.nodes[node].element_data()?.name.local == markup5ever::local_name!("svg") {
            let layout = *doc.nodes[node].final_layout();
            let (w, h) = (layout.size.width, layout.size.height);
            let (x, y) = (x - layout.location.x, y - layout.location.y);
            node = doc.svg_hits(node)?.hit(&doc, x / w, y / h).unwrap_or(node);
        }
        let id = doc.nodes[node].element_data()?;
        Some(id.attr(markup5ever::local_name!("id"))?.to_owned())
    };
    let expected = [
        (17.0, 40.0, "st"),
        (14.0, 40.0, "s"),
        (110.0, 20.0, "dash"),
        (130.0, 20.0, "s"),
        (255.0, 15.0, "open"),
        (225.0, 45.0, "s"),
        (242.0, 30.0, "open"),
        (315.0, 15.0, "s"),
        (50.0, 120.0, "s"),
        (50.0, 180.0, "masked"),
        (105.0, 125.0, "t"),
        (130.0, 135.0, "ts"),
        (130.0, 119.0, "s"),
        (300.0, 175.0, "rr"),
        (35.0, 310.0, "u"),
        (8.0, 250.0, "ln"),
        (60.0, 252.0, "ln"),
        (63.5, 252.8, "s"),
        (405.0, 105.0, "fd"),
        (435.0, 140.0, "fo"),
        (445.0, 110.0, "over"),
        (545.0, 145.0, "inn"),
        (505.0, 105.0, "s"),
        (555.0, 145.0, "s"),
        (65.0, 405.0, "outr"),
        (10.0, 455.0, "pr"),
    ];
    for (x, y, id) in expected {
        assert_eq!(at(x, y).as_deref(), Some(id), "at {x},{y}");
    }
    assert_eq!(at(30.0, 455.0), None);
}

#[test]
fn boxes_are_what_chrome_says() {
    let doc = page(SCENE);
    let near = |a: [f32; 4], b: [f32; 4]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 0.02);
    let check = |id: &str, bbox: [f32; 4], rect: Option<[f32; 4]>| {
        let node = by_id(&doc, id);
        let got = doc
            .svg_bbox(node)
            .unwrap_or_else(|| panic!("no box of {id}"));
        assert!(near(got, bbox), "getBBox of {id}: {got:?}");
        let got = doc
            .svg_box(node)
            .map(|(_, [x, y, w, h])| [x * 600.0, y * 400.0, w * 600.0, h * 400.0]);
        match (got, rect) {
            (Some(got), Some(rect)) => assert!(near(got, rect), "rect of {id}: {got:?}"),
            (got, rect) => assert_eq!(got, rect, "rect of {id}"),
        }
    };
    let same = |id, bbox| (id, bbox, Some(bbox));
    let expected = [
        same("st", [20.0, 20.0, 40.0, 40.0]),
        same("dash", [100.0, 20.0, 100.0, 0.0]),
        same("open", [220.0, 10.0, 40.0, 40.0]),
        same("mk1", [300.0, 10.0, 10.0, 0.0]),
        same("clipped", [0.0, 100.0, 100.0, 50.0]),
        same("u", [25.0, 300.0, 20.0, 20.0]),
        same("empty", [0.0; 4]),
        same("gdn", [410.0, 20.0, 5.0, 5.0]),
        same("fo", [400.0, 100.0, 50.0, 50.0]),
        (
            "rot",
            [280.0, 130.0, 40.0, 40.0],
            Some([271.72, 121.72, 56.57, 56.57]),
        ),
        (
            "rr",
            [280.0, 130.0, 40.0, 40.0],
            Some([271.72, 121.72, 56.57, 56.57]),
        ),
        (
            "nested",
            [40.0, 40.0, 30.0, 30.0],
            Some([540.0, 140.0, 30.0, 30.0]),
        ),
        (
            "inn",
            [40.0, 40.0, 30.0, 30.0],
            Some([540.0, 140.0, 30.0, 30.0]),
        ),
        ("orig", [5.0, 300.0, 20.0, 20.0], None),
        ("indefs", [1.0, 2.0, 30.0, 40.0], None),
        ("incp", [0.0, 0.0, 20.0, 100.0], None),
    ];
    for (id, bbox, rect) in expected {
        check(id, bbox, rect);
    }
    let [_, _, w, _] = doc.svg_bbox(by_id(&doc, "ts")).expect("a box");
    assert!(
        (f64::from(w) - EM * 0.8).abs() < 0.05,
        "a <tspan> of four: {w}"
    );
    let [x, y, w, _] = doc.svg_bbox(by_id(&doc, "s")).expect("a box");
    assert_eq!((x, y, w), (0.0, 10.0, 570.0));
}

#[test]
fn boxes_do_not_need_a_box_of_the_svg() {
    let doc = page(
        "<svg id=s width=2 height=0><g id=g transform='translate(100 0)'>\
         <rect width=4 height=4 /><rect x=6 y=6 width=4 height=4 /></g></svg><p id=p>x</p>",
    );
    let (g, p) = (by_id(&doc, "g"), by_id(&doc, "p"));
    assert_eq!(doc.svg_bbox(g), Some([0.0, 0.0, 10.0, 10.0]));
    assert_eq!(doc.svg_bbox(p), None);
    let s = by_id(&doc, "s");
    assert_eq!(doc.svg_bbox(s), Some([100.0, 0.0, 10.0, 10.0]));
}

#[test]
fn the_characters_of_a_text_are_where_they_are_drawn() {
    let doc = page(
        "<svg id=s width=200 height=200><text id=t x='10 50' y='40 60' rotate='0 90'>ab</text>\
         <text id=u x=10 y=20>ab <tspan id=v dx=5>𝐚c</tspan></text><rect id=r /></svg>",
    );
    let characters = |id: &str| doc.svg_characters(by_id(&doc, id));
    let two = characters("t").expect("a text");
    let [a, b] = two[..] else { panic!("{two:?}") };
    assert_eq!((a.start.x, a.start.y, a.angle), (10.0, 40.0, 0.0));
    assert!((a.end.x - 10.0 - a.advance).abs() < 1e-6 && a.advance > 1.0);
    assert!((b.start.x - 50.0).abs() < 1e-6 && (b.start.y - 60.0).abs() < 1e-6);
    assert!((b.end.x - 50.0).abs() < 1e-6 && (b.end.y - 60.0 - b.advance).abs() < 1e-6);
    assert!((b.angle - 90.0).abs() < 1e-6);
    let all = characters("u").expect("a text");
    let own = characters("v").expect("a tspan");
    // one outside the basic plane is two units
    assert_eq!((all.len(), own.len()), (6, 3));
    assert_eq!(own[0].start, all[3].start);
    assert_eq!(own[0].start, own[1].start);
    assert!((own[0].start.x - all[2].end.x - 5.0).abs() < 1e-3);
    // both units of it are there, but only the first is as wide as it
    assert!(own[0].advance > 1.0 && own[1].advance == 0.0);
    assert!(characters("r").is_none());
}

#[test]
fn a_character_starts_where_it_was_put_whatever_its_baseline_and_stretch() {
    let doc = page(
        "<svg width=200 height=200><text id=a x=10 y=50>ab</text>\
         <text id=m x=10 y=50 dominant-baseline=middle>ab</text>\
         <text id=w x=10 y=50 textLength=100 lengthAdjust=spacingAndGlyphs>ab</text>\
         <text id=s x=10 y=50 textLength=100>ab</text></svg>",
    );
    let characters = |id: &str| doc.svg_characters(by_id(&doc, id)).expect("a text");
    let (plain, middle) = (characters("a"), characters("m"));
    assert_eq!(plain[0].start, middle[0].start);
    assert_eq!(plain[1].end, middle[1].end);
    assert!(middle[0].extent.y0 > plain[0].extent.y0 + 1.0);
    let wide = characters("w");
    let sum: f64 = wide.iter().map(|c| c.advance).sum();
    assert!((sum - 100.0).abs() < 1e-3);
    assert!((wide[0].extent.width() - wide[0].advance).abs() < 1e-3);
    assert!((wide[1].extent.x1 - 110.0).abs() < 1e-3);
    let spaced = characters("s");
    assert_eq!(spaced[0].advance, plain[0].advance);
    assert!((spaced[1].end.x - 110.0).abs() < 1e-3);
}

#[test]
fn a_box_and_an_outline_are_those_of_the_used_geometry() {
    let doc = page(
        "<style>.r { width: 30px; height: 12px } #p { d: path('M0 0H7') }</style>\
         <svg width=200 height=100 viewBox='0 0 100 50'>\
         <rect id=pc x=10% y=10% width=50% height=50% /><rect id=css class=r x=3 y=4 /><path id=p d='M0 0H50' />\
         <rect id=flat x=10 y=5 height=20 /><rect id=neg x=10 y=5 width=-4 height=20 /><circle id=c cx=5 cy=6 />\
         <rect id=none width=5 height=5 display=none /><path id=point d='M4 5' /><defs><rect id=far width=4 height=5 /></defs>\
         <g id=g><rect x=10 y=5 height=20 /><rect x=50 y=5 width=5 height=5 /></g>\
         <ellipse id=thin cx=5 cy=6 rx=4 ry=0 /><image id=image x=5 y=6 width=20 height=10 /><polyline id=start points='1,2 3' />\
         <g id=gone transform=scale(0)><rect width=5 height=5 /></g></svg>",
    );
    let boxes = [
        ("thin", [1.0, 6.0, 8.0, 0.0]),
        ("image", [5.0, 6.0, 20.0, 10.0]),
        ("start", [1.0, 2.0, 0.0, 0.0]),
        ("gone", [0.0, 0.0, 5.0, 5.0]),
        ("pc", [10.0, 5.0, 50.0, 25.0]),
        ("css", [3.0, 4.0, 30.0, 12.0]),
        ("p", [0.0, 0.0, 7.0, 0.0]),
        ("flat", [10.0, 5.0, 0.0, 20.0]),
        ("neg", [10.0, 5.0, 0.0, 20.0]),
        ("c", [5.0, 6.0, 0.0, 0.0]),
        ("none", [0.0; 4]),
        ("point", [4.0, 5.0, 0.0, 0.0]),
        ("far", [0.0, 0.0, 4.0, 5.0]),
        ("g", [50.0, 5.0, 5.0, 5.0]),
    ];
    for (id, expected) in boxes {
        assert_eq!(doc.svg_bbox(by_id(&doc, id)), Some(expected), "{id}");
    }
    let outline = |id: &str| doc.svg_outline(by_id(&doc, id));
    let length = |id: &str| kurbo::Shape::perimeter(&outline(id).expect("an outline"), 0.01);
    for (id, expected) in [
        ("pc", 150.0),
        ("p", 7.0),
        ("flat", 40.0),
        ("none", 20.0),
        ("thin", 16.0),
    ] {
        assert!((length(id) - expected).abs() < 1e-6, "{id}");
    }
    assert!(outline("c").is_none() && outline("g").is_none());
}

#[test]
fn the_matrix_of_an_element_has_viewports_and_css_transforms() {
    use super::Space::{Content, Viewport};
    let doc = page(
        "<style>.tr { transform: translate(5px, 6px) scale(2) }\
         .to { transform: rotate(90deg); transform-origin: center; transform-box: fill-box }</style>\
         <svg id=s width=200 height=100 viewBox='0 0 100 50'><g id=g transform='translate(10 20)'>\
         <rect id=tr class=tr width=10 height=10 /><rect id=to class=to x=10 y=10 width=20 height=10 transform='translate(99)' /></g>\
         <svg id=n x=10 y=10 width=20 height=20 viewBox='0 0 100 100'><rect id=nr width=100 height=50 />\
         <svg id=n2 width=50% height=50%><rect id=n2r width=50% height=10 /></svg></svg>\
         <svg id=n3 class=tr x=1 y=2 viewBox='0 0 10 20'><rect id=n3r width=5 height=5 /></svg>\
         <symbol id=sy viewBox='0 0 10 10'><rect id=syr width=5 height=5 /></symbol></svg>\
         <svg id=e width=0 height=0 viewBox='0 0 5 5'><rect id=er width=3 height=3 /></svg>",
    );
    // as Chrome's `getCTM()` and, without the place of the `<svg>` in the page, `getScreenCTM()`
    let expected = [
        ("s", [2.0, 0.0, 0.0, 2.0, 0.0, 0.0], None),
        ("g", [2.0, 0.0, 0.0, 2.0, 20.0, 40.0], None),
        ("tr", [4.0, 0.0, 0.0, 4.0, 30.0, 52.0], None),
        ("to", [0.0, 2.0, -2.0, 0.0, 90.0, 30.0], None),
        ("n", [0.4, 0.0, 0.0, 0.4, 20.0, 20.0], None),
        (
            "nr",
            [0.2, 0.0, 0.0, 0.2, 10.0, 10.0],
            Some([0.4, 0.0, 0.0, 0.4, 20.0, 20.0]),
        ),
        (
            "n2r",
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            Some([0.4, 0.0, 0.0, 0.4, 20.0, 20.0]),
        ),
        ("n3", [10.0, 0.0, 0.0, 10.0, 164.0, 20.0], None),
        (
            "n3r",
            [5.0, 0.0, 0.0, 5.0, 82.0, 10.0],
            Some([10.0, 0.0, 0.0, 10.0, 164.0, 20.0]),
        ),
        (
            "syr",
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0],
            Some([2.0, 0.0, 0.0, 2.0, 0.0, 0.0]),
        ),
        ("er", [1.0, 0.0, 0.0, 1.0, 0.0, 0.0], None),
    ];
    for (id, viewport, content) in expected {
        for (space, expected) in [(Viewport, viewport), (Content, content.unwrap_or(viewport))] {
            let (_, matrix) = doc.svg_matrix(by_id(&doc, id), space).expect("a matrix");
            let mut near = matrix.as_coeffs().into_iter().zip(expected);
            let near = near.all(|(a, b)| (a - b).abs() < 1e-5);
            assert!(near, "{id}: {matrix:?} is not {expected:?}");
        }
    }
}
