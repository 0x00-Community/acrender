//! acrender: in which order the parts of text are painted, its outlines (`-webkit-text-stroke`), and
//! glyphs with colours of their own
#[path = "support/raster.rs"]
mod raster;
mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::DocumentConfig;
use parley::FontContext;
use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};
use peniko::Style;

/// `E` is a yellow box in it, as wide as the text is large and 0.8 of that high
const COLOUR_BOX: &[u8] = include_bytes!("fonts/colour-box.ttf");

fn scene(html: &str, config: DocumentConfig) -> Scene {
    let mut doc = support::load(html, config);
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 200, 100, 0, 0);
    scene
}

/// What is painted of `<p>Hi</p>` with `css`, in order: the glyphs filled (`text`) or stroked, how wide
/// and in which colour, and lines
fn painted(css: &str) -> Vec<String> {
    let html = format!("<style>p {{ font-size: 20px; color: black; {css} }}</style><p>Hi</p>");
    let scene = scene(&html, support::config(200, 100, 1.0, None));
    let color = |paint: &Paint| match paint {
        Paint::Solid(color) => {
            let [r, g, b, a] = color.to_rgba8().to_u8_array();
            format!("{r},{g},{b},{a}")
        }
        _ => "?".to_owned(),
    };
    let told = scene.commands.iter().filter_map(|command| match command {
        RenderCommand::GlyphRun(run) => Some(match &run.style {
            Style::Fill(_) => format!("text {}", color(&run.brush)),
            Style::Stroke(pen) => format!("outline {} {}", pen.width, color(&run.brush)),
        }),
        RenderCommand::Stroke(line) => Some(format!("line {}", color(&line.brush))),
        _ => None,
    });
    told.collect()
}

#[test]
fn lines_under_and_over_text_are_under_it_and_those_through_it_over_it() {
    let lines =
        "text-decoration: underline overline line-through red; text-decoration-skip-ink: none";
    assert_eq!(
        painted(lines),
        [
            "line 255,0,0,255",
            "line 255,0,0,255",
            "text 0,0,0,255",
            "line 255,0,0,255"
        ]
    );
}

#[test]
fn the_lines_of_text_have_its_shadows() {
    let css = "text-decoration: underline line-through red; text-decoration-skip-ink: none; \
               text-shadow: 2px 2px blue";
    assert_eq!(
        painted(css),
        [
            "line 0,0,255,255",
            "line 0,0,255,255",
            "text 0,0,255,255",
            "line 255,0,0,255",
            "text 0,0,0,255",
            "line 255,0,0,255"
        ]
    );
}

#[test]
fn outlines_are_drawn_over_the_text_or_under_it() {
    assert_eq!(
        painted("-webkit-text-stroke: 2px red"),
        ["text 0,0,0,255", "outline 2 255,0,0,255"]
    );
    assert_eq!(
        painted("-webkit-text-stroke: 2px red; paint-order: stroke"),
        ["outline 2 255,0,0,255", "text 0,0,0,255"]
    );
    assert_eq!(
        painted("-webkit-text-stroke-width: .1em; zoom: 2"),
        ["text 0,0,0,255", "outline 4 0,0,0,255"]
    );
    assert_eq!(
        painted("-webkit-text-stroke: 2px red; text-shadow: 1px 1px blue")[..2],
        ["text 0,0,255,255", "outline 2 0,0,255,255"]
    );
}

/// The colour in the box of `E` with `css`, and 40px to the right of it
fn in_the_box(css: &str) -> [[u8; 3]; 2] {
    let mut fonts = FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    let font = Blob::new(std::sync::Arc::new(COLOUR_BOX) as _);
    let registered = fonts.collection.register_fonts(font, None);
    let ids = registered.iter().map(|(id, _)| *id);
    (fonts.collection).set_generic_families(GenericFamily::Monospace, ids);
    let config = DocumentConfig {
        font_ctx: Some(fonts),
        ..support::config(200, 100, 1.0, None)
    };
    let html = format!(
        "<style>body {{ margin: 0 }} p {{ margin: 0; font: 20px/20px monospace; \
         color: black; {css} }}</style><p>E</p>"
    );
    let picture = raster::rasterize(&scene(&html, config), (200, 100)).on_white();
    [10, 50].map(|x| {
        let at = (10 * 200 + x) * 4;
        [0, 1, 2].map(|channel| picture.rgba[at + channel])
    })
}

#[test]
fn glyphs_with_colours_take_the_opacity_of_the_text() {
    const YELLOW: [u8; 3] = [255, 191, 0];
    const WHITE: [u8; 3] = [255; 3];
    assert_eq!(in_the_box(""), [YELLOW, WHITE]);
    assert_eq!(in_the_box("color: transparent"), [WHITE, WHITE]);
    let [half, _] = in_the_box("color: rgb(0 0 0 / 50%)");
    assert!(half[0] == 255 && half[2].abs_diff(127) <= 1, "{half:?}");
    // and their shadow is in its own colour
    let blue = [0, 0, 255];
    assert_eq!(in_the_box("text-shadow: 40px 0 blue"), [YELLOW, blue]);
    let transparent = "color: transparent; text-shadow: 40px 0 blue";
    assert_eq!(in_the_box(transparent), [WHITE, blue]);
}

/// Where the text of a page painted in 400 by 300 starts, one place for each run
fn starts(doc: &mut acdom::BaseDocument, scale: f64) -> Vec<(f64, f64)> {
    doc.resolve(0.0);
    let mut scene = Scene::new();
    let size = (400.0 * scale) as u32;
    acrender::paint_scene(&mut scene, doc, scale, size, size, 0, 0);
    let runs = scene.commands.iter().filter_map(|command| match command {
        RenderCommand::GlyphRun(run) => run.glyphs.first().map(|glyph| {
            let at = run.transform * kurbo::Point::new(glyph.x.into(), glyph.y.into());
            ((at.x * 64.0).round() / 64.0, at.y)
        }),
        _ => None,
    });
    runs.collect()
}

/// Chrome 159 paints text across where its box is before the box is moved to whole pixels, and
/// down on whole pixels
#[test]
fn text_is_painted_at_the_fraction_of_its_box() {
    let page = "<style>body { margin: 0; font: 16px/20px monospace; -webkit-font-smoothing: antialiased }\
         div { position: absolute; top: 10px }</style>\
         <div id=a style='left: 10.25px'>a</div>\
         <div style='left: 40.75px'>a</div>\
         <div style='left: 70px; top: 10.25px'>a</div>\
         <div style='left: 100px'><b style='display: inline-block; font-weight: 400; \
         margin-left: 3.5px; padding-left: 0.25px'>a</b></div>";
    let mut doc = support::load(page, support::config(400, 300, 1.0, None));
    let at = starts(&mut doc, 1.0);
    let across: Vec<f64> = at.iter().map(|at| at.0).collect();
    assert_eq!(across, [10.25, 40.75, 70.0, 103.75]);
    assert!(
        at.iter()
            .all(|one| one.1 == at[0].1 && one.1.fract() == 0.0),
        "{at:?}"
    );

    let a = support::by_id(&doc, "a");
    let style = "left: 10.5px";
    doc.mutate()
        .set_attribute(a, acdom::qual_name!("style"), style);
    assert_eq!(starts(&mut doc, 1.0)[0].0, 10.5);
}

/// At a scale of 2 the fraction is that of a device pixel
#[test]
fn text_is_painted_at_the_fraction_of_a_device_pixel() {
    let page = "<style>body { margin: 0; font: 16px/20px monospace }</style>\
         <div style='position: absolute; left: 10.125px'>a</div>";
    let mut doc = support::load(page, support::config(800, 600, 2.0, None));
    assert_eq!(starts(&mut doc, 2.0)[0].0, 20.25);
}

/// `-webkit-font-smoothing`: on macOS text is bolder than its outlines unless the page says otherwise,
/// and light text more so than dark text; elsewhere it is as its outlines
#[test]
fn text_is_as_bold_as_the_system_has_it() {
    let grown = |css: &str| {
        let page = format!("<div style='font: 20px/30px monospace; {css}'>a</div>");
        let scene = scene(&page, support::config(400, 300, 1.0, None));
        let run = scene.commands.iter().find_map(|command| match command {
            RenderCommand::GlyphRun(run) => Some((run.hint, run.embolden.x)),
            _ => None,
        });
        run.expect("a glyph run")
    };
    let is_mac = cfg!(target_os = "macos");
    let plain = "-webkit-font-smoothing: antialiased";
    assert_eq!(grown(plain), (!is_mac, 0.0));
    let (dark, light) = (grown("color: black").1, grown("color: white").1);
    assert_eq!(
        (dark > 0.0, light > dark, light < 0.5),
        (is_mac, is_mac, true)
    );
}

/// Chrome 159: the line text stands on is on a whole pixel also where a transform or a layer has it between two
#[test]
fn moved_text_stands_on_whole_pixels() {
    let page = "<style>body { margin: 0; font: 16px/20px monospace; -webkit-font-smoothing: antialiased }\
         p { position: absolute; top: 10px; margin: 0 }</style>\
         <p>a</p><p style='transform: translateY(0.25px)'>a</p>\
         <p style='transform: translateY(0.5px)'>a</p>\
         <p style='will-change: transform; transform: translateY(0.75px)'>a</p>\
         <svg width=9 height=99><text y=30.25>a</text></svg>";
    let mut doc = support::load(page, support::config(400, 300, 1.0, None));
    let mut at: Vec<f64> = starts(&mut doc, 1.0).iter().map(|at| at.1).collect();
    assert_eq!(at.len(), 5);
    assert!(at.iter().all(|y| y.fract() == 0.0), "{at:?}");
    at.retain(|y| *y < 30.0);
    let still = at[0].min(at[1]);
    at.sort_by(f64::total_cmp);
    assert_eq!(at, [0.0, 0.0, 1.0, 1.0].map(|by| still + by));
}
