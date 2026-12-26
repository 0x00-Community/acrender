mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

/// Where each command of one solid colour paints (device px): a fill's or stroke's bounds, a
/// glyph run's first glyph origin; glyph runs and the rest kept apart
fn painted(html: &str, scale: f32) -> Vec<(bool, [u8; 3], Rect)> {
    let mut doc = support::load(html, support::config(400, 300, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, scale as f64, 400, 300, 0, 0);
    let rgb = |paint: &Paint| match paint {
        Paint::Solid(color) => {
            let c = color.to_rgba8();
            Some([c.r, c.g, c.b])
        }
        _ => None,
    };
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(f) => Some((
                false,
                rgb(&f.brush)?,
                (f.transform * f.shape.clone()).bounding_box(),
            )),
            RenderCommand::Stroke(s) => Some((
                false,
                rgb(&s.brush)?,
                (s.transform * s.shape.clone()).bounding_box(),
            )),
            RenderCommand::GlyphRun(g) => {
                let glyph = g.glyphs.first()?;
                let at = g.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64);
                Some((true, rgb(&g.brush)?, Rect::from_points(at, at)))
            }
            _ => None,
        })
        .collect()
}

fn page(offsets: &str) -> String {
    format!(
        "<style>body {{ margin: 0; font: 16px/20px sans-serif; text-decoration-skip-ink: none }} .m {{ position: relative; {offsets} }}</style>\
         <p>aa <span class=m style='color: rgb(255, 0, 0); background: rgb(0, 255, 0); text-decoration: underline'>bbbb</span> cc</p>\
         <p>aa <span class=m style='color: rgb(0, 0, 128); border: 2px solid rgb(0, 0, 255); padding: 0 3px; background: rgb(0, 128, 128)'>bbbb</span> cc</p>\
         <p>aa <span style='color: rgb(64, 64, 64); text-decoration: underline rgb(255, 0, 255)'>xx <span class=m style='color: rgb(128, 0, 0)'>yy</span> zz</span></p>"
    )
}

/// Chrome 159 draws a relatively positioned span moved by its offsets: its text, its background
/// (with or without padding and borders, which move with it), its underline, and the piece of
/// an ancestor's underline under it, while the rest of that underline stays; acrender drew it
/// where it would be without them
#[test]
fn a_relatively_positioned_span_is_drawn_moved() {
    for scale in [1.0, 2.0] {
        let still = painted(&page(""), scale);
        let moved = painted(&page("left: 7px; top: 5px"), scale);
        let (dx, dy) = (7.0 * scale as f64, 5.0 * scale as f64);
        let find = |list: &[(bool, [u8; 3], Rect)], text: bool, rgb: [u8; 3]| -> Vec<Rect> {
            list.iter()
                .filter(|(t, c, _)| *t == text && *c == rgb)
                .map(|(.., r)| *r)
                .collect()
        };
        let moves = |text: bool, rgb: [u8; 3], what: &str| {
            let (a, b) = (find(&still, text, rgb), find(&moved, text, rgb));
            assert!(
                !a.is_empty() && a.len() == b.len(),
                "{what} at {scale}: {a:?} {b:?}"
            );
            for (a, b) in a.iter().zip(&b) {
                let (ax, ay) = (b.x0 - a.x0, b.y0 - a.y0);
                assert!(
                    (ax - dx).abs() < 0.51 && (ay - dy).abs() < 0.51,
                    "{what} at {scale}: {a:?} -> {b:?}"
                );
                assert!(
                    (b.width() - a.width()).abs() < 0.51 && (b.height() - a.height()).abs() < 0.51,
                    "{what}"
                );
            }
        };
        moves(true, [255, 0, 0], "text");
        moves(false, [0, 255, 0], "background");
        moves(false, [255, 0, 0], "underline");
        moves(true, [0, 0, 128], "text with edges");
        moves(false, [0, 128, 128], "background with edges");
        moves(false, [0, 0, 255], "border");
        moves(true, [128, 0, 0], "inner text");
        let (a, b) = (
            find(&still, false, [255, 0, 255]),
            find(&moved, false, [255, 0, 255]),
        );
        let same = |r: &Rect| {
            a.iter()
                .any(|s| (s.x0 - r.x0).abs() < 0.01 && (s.y0 - r.y0).abs() < 0.01)
        };
        assert_eq!(
            b.iter().filter(|r| !same(r)).count(),
            1,
            "one piece moved at {scale}: {a:?} {b:?}"
        );
        let piece = b.iter().find(|r| !same(r)).unwrap();
        assert!(
            (piece.y0 - a[0].y0 - dy).abs() < 0.51,
            "under the moved text at {scale}"
        );
    }
}

/// The order (in the scene) of the first command of each colour of `rgb`: fills and strokes
/// (`text` false) or glyph runs (`text` true)
fn order(html: &str, wanted: &[(bool, [u8; 3])]) -> Vec<Option<usize>> {
    let list = painted(html, 1.0);
    wanted
        .iter()
        .map(|&(text, rgb)| list.iter().position(|(t, c, _)| *t == text && *c == rgb))
        .collect()
}

/// Chrome 159 paints a relatively positioned span as a positioned box (CSS 2.1 Appendix E
/// step 8): above the in-flow blocks after it, which it is moved over, with its background, its
/// text and an inline-block in it; a positioned span in it after it; with `z-index: -1` below
/// those blocks (step 3). Chrome's pixels show the span's red and green over the next block's
/// blue, and the blue over them with `z-index: -1`; acrender painted the span with its lines,
/// under the next block
#[test]
fn a_relatively_positioned_span_paints_above_later_blocks() {
    const BLUE: [u8; 3] = [0, 0, 200];
    const RED: [u8; 3] = [220, 0, 0];
    const GREEN: [u8; 3] = [0, 160, 0];
    const YELLOW: [u8; 3] = [250, 200, 0];
    const MAGENTA: [u8; 3] = [200, 0, 200];
    let page = |span: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }} div {{ width: 200px }} \
             .b {{ background: rgb(0, 0, 200); height: 20px }} \
             .s {{ position: relative; top: 14px; background: rgb(220, 0, 0); color: rgb(0, 160, 0) }}</style>\
             <div>aa {span} cc</div><div class=b></div>"
        )
    };
    let wanted = [(false, BLUE), (false, RED), (true, GREEN)];
    let at = order(&page("<span class=s>xxxx</span>"), &wanted);
    let [Some(blue), Some(red), Some(green)] = at[..] else {
        panic!("painted: {at:?}");
    };
    assert!(blue < red && blue < green, "above the next block: {at:?}");

    let at = order(
        &page("<span class=s style='z-index: -1'>xxxx</span>"),
        &wanted,
    );
    let [Some(blue), Some(red), Some(green)] = at[..] else {
        panic!("painted: {at:?}");
    };
    assert!(red < blue && green < blue, "z-index: -1, below it: {at:?}");

    let ib = "<span class=s>x<b style='display: inline-block; width: 20px; height: 10px; \
              background: rgb(250, 200, 0)'></b>x</span>";
    let at = order(&page(ib), &[(false, BLUE), (false, RED), (false, YELLOW)]);
    let [Some(blue), Some(red), Some(yellow)] = at[..] else {
        panic!("painted: {at:?}");
    };
    assert!(
        blue < red && red < yellow,
        "the inline-block with it, over it: {at:?}"
    );

    let nested = "<span class=s>xx<span style='position: relative; left: 4px; \
                  background: rgb(200, 0, 200)'>xx</span></span>";
    let at = order(
        &page(nested),
        &[(false, BLUE), (false, RED), (false, MAGENTA)],
    );
    let [Some(blue), Some(red), Some(magenta)] = at[..] else {
        panic!("painted: {at:?}");
    };
    assert!(
        blue < red && red < magenta,
        "the span in it after it: {at:?}"
    );
}

/// A z-indexed span with spans in it at z-index 2 and -1 and, in an inline-block in it, a box at
/// z-index 5; a box after it at its z-index
const SC_PAGE: &str = "<style>body { margin: 0; font: 16px/20px sans-serif } \
     #d { padding: 10px; width: 300px; background: rgb(230, 230, 230) } \
     #o { position: relative; z-index: 1; background: rgb(255, 0, 0) } \
     #i { position: relative; z-index: 2; background: rgb(0, 0, 255) } \
     #n { position: relative; z-index: -1; top: 10px; left: -15px; background: rgb(255, 255, 0) } \
     #c { position: absolute; z-index: 1; left: 125px; top: 5px; width: 200px; height: 10px; \
     background: rgb(0, 128, 0) }</style>\
     <div id=d>lead <span id=o>outer <span id=i>in</span> <span id=n>neg</span> end\
     <b style='display: inline-block; width: 10px; height: 10px'><i style='display: block; position: relative; \
     z-index: 5; top: -8px; height: 10px; background: rgb(200, 0, 200)'></i></b></span> tail</div>\
     <div id=c></div>";

/// Chrome 159 paints a relatively positioned span with a z-index as a stacking context: the
/// positioned spans in it paint inside it, by their own z-index, as one layer at its z-index.
/// The one with `z-index: -1` paints above the block the lines are in but below the span's
/// background, the one with `z-index: 2` above the span, the box with `z-index: 5` in an
/// inline-block in it above that, and a box after the span at its z-index above all of them. Chrome's pixels show the green box over the inner blue, and the
/// yellow over the grey block, under the red; acrender stacked the inner spans next to the outer
#[test]
fn a_z_indexed_span_paints_the_spans_in_it_inside_it() {
    const GREY: [u8; 3] = [230, 230, 230];
    const RED: [u8; 3] = [255, 0, 0];
    const BLUE: [u8; 3] = [0, 0, 255];
    const YELLOW: [u8; 3] = [255, 255, 0];
    const GREEN: [u8; 3] = [0, 128, 0];
    const MAGENTA: [u8; 3] = [200, 0, 200];
    let wanted = [
        (false, GREY),
        (false, YELLOW),
        (false, RED),
        (false, BLUE),
        (false, MAGENTA),
        (false, GREEN),
    ];
    let at = order(SC_PAGE, &wanted);
    let [
        Some(grey),
        Some(yellow),
        Some(red),
        Some(blue),
        Some(magenta),
        Some(green),
    ] = at[..]
    else {
        panic!("painted: {at:?}");
    };
    assert!(
        grey < yellow && yellow < red && red < blue && blue < magenta && magenta < green,
        "block, z -1 span, span, z 2 span, z 5 box, box after: {at:?}"
    );
}
