#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::{Paint, RenderCommand, Scene};

/// The y (device px) of the first glyph of each glyph run of `rgb` text, with the element `id`
/// scrolled down by `scroll`
fn runs(html: &str, id: &str, scroll: f64, rgb: [u8; 3]) -> Vec<f64> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let node = doc.get_element_by_id(id).unwrap();
    doc.scroll_to(node, 0.0, scroll, acdom::ScrollBehavior::Instant);
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(g) => {
                let Paint::Solid(color) = &g.brush else {
                    return None;
                };
                let c = color.to_rgba8();
                let glyph = g.glyphs.first()?;
                ([c.r, c.g, c.b] == rgb)
                    .then(|| (g.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64)).y)
            }
            _ => None,
        })
        .collect()
}

/// Chrome 159 moves the text of a scroll container (its own lines, and a relatively positioned
/// span in them) up by what it is scrolled: scrolled down 20px, the second of its 20px lines is
/// where the first was. acrender moved its own lines by twice that, and the positioned span not
/// at all
#[test]
fn a_scrolled_box_moves_its_lines_by_its_scroll() {
    const TEXT: [u8; 3] = [0, 0, 0];
    const SPAN: [u8; 3] = [200, 0, 0];
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
         <div id=s style='overflow: hidden; height: 40px; width: 200px'>aa<br>bb<br>\
         <span style='position: relative; left: 2px; color: rgb(200, 0, 0)'>cc</span><br>dd<br>ee</div>";
    let still = runs(html, "s", 0.0, TEXT);
    let moved = runs(html, "s", 20.0, TEXT);
    assert_eq!(still.len(), moved.len(), "{still:?} {moved:?}");
    for (a, b) in still.iter().zip(&moved) {
        assert!(
            (a - b - 20.0).abs() < 0.01,
            "moved up 20px: {still:?} {moved:?}"
        );
    }
    let (still, moved) = (runs(html, "s", 0.0, SPAN), runs(html, "s", 20.0, SPAN));
    assert!(
        !still.is_empty() && (still[0] - moved[0] - 20.0).abs() < 0.01,
        "the positioned span too: {still:?} {moved:?}"
    );
}

/// Chrome 159 shows the text of a sticky inline element whose own line is scrolled away
#[test]
fn a_sticky_inline_element_shows_its_text() {
    const LINK: [u8; 3] = [0, 0, 200];
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
         <div id=s style='overflow: hidden; height: 100px'><a style='position: sticky; top: 0; \
         color: rgb(0, 0, 200)'>link</a><div style='height: 900px'></div></div>";
    let still = runs(html, "s", 0.0, LINK);
    assert_eq!(still.len(), 1);
    assert_eq!(runs(html, "s", 400.0, LINK), still);
}

const LONG: &str = "<style>body { margin: 0 } #s { font: 16px/20px sans-serif; height: 200px; overflow: hidden }
    b { text-shadow: 0 90px red } i { position: relative; top: -110px; color: green } u { text-underline-offset: 70px }
    s { text-decoration: 3px overline blue } em { padding: 45px 0; background: rgb(0 0 255 / 30%) } big { font-size: 90px; line-height: 20px }
    div::selection { background: yellow; text-shadow: 0 -60px blue }</style>";

/// 100 lines, some of which are drawn far from where they are
fn long(tag: &str) -> String {
    let line = |at: usize| match at % 23 {
        3 => format!("{at} <b>shadow</b>"),
        7 => format!("{at} <i>moved</i>"),
        11 => format!("{at} <u>under</u> <s>over</s>"),
        15 => format!("{at} <em>padded</em>"),
        19 => format!("{at} <big>big</big>"),
        _ => format!("line {at}"),
    };
    let lines: Vec<String> = (0..100).map(line).collect();
    format!("{LONG}<{tag} id=s>{}</{tag}>", lines.join("<br>"))
}

/// The picture of `html` with `#s` scrolled down by `scroll`, `height` px of it, and how many glyph runs it takes
fn seen(html: &str, (scroll, height): (f64, u32)) -> (raster::Picture, usize) {
    let mut doc = support::load(html, support::config(400, height, 1.0, None));
    doc.resolve(0.0);
    let node = doc.get_element_by_id("s").unwrap();
    doc.set_text_selection(node, 100, node, 600);
    doc.scroll_to(node, 0.0, scroll, acdom::ScrollBehavior::Instant);
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, height, 0, 0);
    let is_text = |command: &&RenderCommand| matches!(command, RenderCommand::GlyphRun(_));
    let runs = scene.commands.iter().filter(is_text).count();
    (raster::rasterize(&scene, (400, height)).on_white(), runs)
}

/// Only the lines that show are painted, with all that shows of the others
#[test]
fn a_long_text_is_painted_where_it_shows() {
    let html = long("div");
    let whole = html.replace("height: 200px", "height: 2400px");
    let (whole, all) = seen(&whole, (0.0, 2400));
    for scroll in [0_u32, 130, 415, 777, 1300, 1800] {
        let (part, runs) = seen(&html, (scroll.into(), 200));
        assert!(runs * 3 < all, "{runs} of {all} runs at {scroll}");
        let from = scroll as usize * 400 * 4;
        let was = &whole.rgba[from..from + part.rgba.len()];
        let differs = |at: &usize| part.rgba[*at].abs_diff(was[*at]) > 1;
        let first = (0..was.len()).find(differs);
        let place = first.map(|at| (at / 4 % 400, at / 1600));
        assert_eq!(
            place, None,
            "the first other pixel, scrolled down by {scroll}"
        );
    }
}
