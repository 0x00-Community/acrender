//! acrender: the paint order inside a stacking context (CSS 2.1 Appendix E steps 4 to 7): the
//! backgrounds and borders of all its in-flow blocks first, then its floats, then its inline
//! content, then outlines, so a block's text is above the background of a later block that
//! overlaps it. Each case is a row of Chrome 159's matrix (a block, then a blue block pulled up
//! over it with `margin-top: -40px`); what Chrome shows over the overlap is asserted here as which
//! command comes after the blue fill.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};

fn commands(html: &str) -> Vec<RenderCommand> {
    let mut doc = support::load(html, support::config(400, 600, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 600, 0, 0);
    scene.commands
}

fn rgb(paint: &Paint) -> Option<[u8; 3]> {
    match paint {
        Paint::Solid(color) => {
            let c = color.to_rgba8();
            Some([c.r, c.g, c.b])
        }
        _ => None,
    }
}

/// Where the first fill (or stroke) of `color` is in the scene
fn fill_of(list: &[RenderCommand], color: [u8; 3]) -> Option<usize> {
    list.iter().position(|command| match command {
        RenderCommand::Fill(f) => rgb(&f.brush) == Some(color),
        RenderCommand::Stroke(s) => rgb(&s.brush) == Some(color),
        _ => false,
    })
}

/// Where the first glyph run in `color` is in the scene
fn text_of(list: &[RenderCommand], color: [u8; 3]) -> Option<usize> {
    list.iter().position(|command| match command {
        RenderCommand::GlyphRun(g) => rgb(&g.brush) == Some(color),
        _ => false,
    })
}

const BLUE: [u8; 3] = [0, 128, 255];
const RED: [u8; 3] = [255, 0, 0];
const GREEN: [u8; 3] = [0, 160, 0];
const INK: [u8; 3] = [10, 20, 30];

/// `first` (one case of the matrix), then the blue block pulled up over it
fn case(first: &str) -> Vec<RenderCommand> {
    commands(&format!(
        "<style>body {{ margin: 0; font: 32px/40px sans-serif; color: rgb(10, 20, 30) }} \
         p {{ margin: 0 }} \
         .o {{ margin-top: -40px; height: 40px; width: 200px; background: rgb(0, 128, 255) }}\
         </style><section>{first}<div class=o></div></section>"
    ))
}

fn blue(list: &[RenderCommand]) -> usize {
    fill_of(list, BLUE).unwrap_or_else(|| panic!("no blue block: {list:?}"))
}

/// Chrome shows the text of a block over the background of the later block that overlaps it,
/// with or without an overflow clip on the first block, and in a table cell (whose background
/// stays under the later block)
#[test]
fn a_blocks_text_paints_above_a_later_blocks_background() {
    for first in [
        "<p>MMMM</p>",
        "<div style='overflow: hidden; height: 40px'>MMMM</div>",
        "<div><div><p>MMMM</p></div></div>",
    ] {
        let list = case(first);
        let text = text_of(&list, INK).expect("text");
        assert!(
            blue(&list) < text,
            "{first}: the text is under the blue block"
        );
    }
    let list = case(
        "<table style='border-spacing: 0'><tr><td style='padding: 0; \
         background: rgb(0, 160, 0)'>MMMM</td></tr></table>",
    );
    let (green, text) = (fill_of(&list, GREEN).unwrap(), text_of(&list, INK).unwrap());
    assert!(
        green < blue(&list),
        "the cell's background is above the blue block"
    );
    assert!(
        blue(&list) < text,
        "the cell's text is under the blue block"
    );
}

/// Borders are block backgrounds: Chrome's later blue block covers an earlier block's border
#[test]
fn a_blocks_border_stays_under_a_later_blocks_background() {
    let list = case("<div style='border-left: 30px solid rgb(255, 0, 0); height: 40px'></div>");
    assert!(fill_of(&list, RED).unwrap() < blue(&list));
}

/// Outlines come after the inline content: Chrome shows an earlier block's outline over the later
/// blue block
#[test]
fn a_blocks_outline_paints_above_a_later_blocks_background() {
    let list = case(
        "<div style='outline: 6px solid rgb(255, 0, 0); outline-offset: -20px; height: 40px; \
         width: 200px'></div>",
    );
    assert!(blue(&list) < fill_of(&list, RED).unwrap());
}

/// Floats (step 5), inline blocks and flex items (painted whole, in the inline content step) put
/// their background and text over the later blue block, as Chrome shows them
#[test]
fn floats_inline_blocks_and_flex_items_paint_whole_above_later_blocks() {
    for first in [
        "<div style='height: 40px'><div style='float: left; background: rgb(0, 160, 0)'>MM</div></div>",
        "<span style='display: inline-block; background: rgb(0, 160, 0)'>MMMM</span>",
        "<div style='display: flex'><div style='background: rgb(0, 160, 0)'>MMMM</div></div>",
    ] {
        let list = case(first);
        let blue = blue(&list);
        let (green, text) = (fill_of(&list, GREEN).unwrap(), text_of(&list, INK).unwrap());
        assert!(
            blue < green && green < text,
            "{first}: blue {blue}, green {green}, text {text}"
        );
    }
}

/// A box's outline is drawn over the outlines of the boxes in it: Chrome shows a red outline of a
/// block over the blue outline of its first child where they overlap along its top edge
#[test]
fn a_blocks_outline_paints_over_its_childrens_outlines() {
    let list = commands(
        "<style>body { margin: 20px } div { height: 40px }</style>\
         <div style='outline: 4px solid rgb(255, 0, 0); width: 200px'>\
         <div style='outline: 4px solid rgb(0, 0, 255); width: 100px; height: 20px'></div></div>",
    );
    let (red, blue) = (
        fill_of(&list, RED).unwrap(),
        fill_of(&list, [0, 0, 255]).unwrap(),
    );
    assert!(
        blue < red,
        "the child's outline {blue} is over the block's {red}"
    );
}

/// The controls of a video are layers in it, whatever box it is
#[test]
fn the_controls_of_a_video_are_painted_over_its_picture() {
    for display in ["inline", "block"] {
        let html = format!("<video id=v style='display: {display}; width: 90px; height: 90px'>");
        let mut doc = support::load(&html, support::config(400, 600, 1.0, None));
        let video = support::by_id(&doc, "v");
        let mut mutate = doc.mutate();
        let root = mutate.attach_shadow(video, false);
        let bar = mutate.create_element(acdom::qual_name!("div", html), vec![]);
        let style = "position: relative; height: 20px; background: rgb(255, 0, 0)";
        mutate.set_attribute(bar, acdom::qual_name!("style"), style);
        mutate.append_children(root, &[bar]);
        drop(mutate);
        doc.resolve(0.0);
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 600, 0, 0);
        assert!(fill_of(&scene.commands, RED).is_some(), "{display}");
    }
}

/// Chrome 159: the outline of a stacking context is under what is positioned in it, unless that has a
/// negative `z-index`
#[test]
fn what_is_positioned_in_a_stacking_context_is_over_its_outline() {
    let order = |outer: &str, inner: &str| {
        let list = commands(&format!(
            "<div style='position: absolute; width: 50px; height: 50px; outline: 5px solid rgb(255, 0, 0); {outer}'>\
             <p style='margin: 0; width: 80px; height: 80px; background: rgb(0, 128, 255); {inner}'></p></div>"
        ));
        let outline = fill_of(&list, RED).expect("the outline is painted");
        outline < blue(&list)
    };
    for outer in [
        "z-index: 1",
        "opacity: 0.9",
        "z-index: 1; overflow: hidden",
        "",
    ] {
        assert!(order(outer, "position: absolute"), "{outer}");
        assert!(order(outer, "position: relative; z-index: 2"), "{outer}");
        assert!(!order(outer, ""), "{outer}");
    }
    assert!(!order("z-index: 1", "position: absolute; z-index: -1"));
}
