//! acrender: SVG images drawn from documents of their own where a
//! page shows them: the sizes, clips and color schemes are Chrome 159's

#![cfg(feature = "svg")]

#[path = "support/raster.rs"]
mod raster;
mod support;

use std::sync::Arc;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use acdom::traits::shell::{ColorScheme, Viewport};
use acdom::{BaseDocument, DocumentConfig};
use kurbo::{Affine, Rect, Shape as _};

/// Answers `data:` URLs that are text, and nothing else
struct Data;

impl NetProvider for Data {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        match url.split_once(',').filter(|_| url.starts_with("data:")) {
            Some((_, text)) => {
                let bytes: Vec<u8> = percent_encoding::percent_decode_str(text).collect();
                handler.bytes(url.clone(), Bytes::from(bytes));
            }
            None => handler.failed(url),
        }
    }
}

fn page_in(html: &str, scale: f32, scheme: ColorScheme) -> BaseDocument {
    let config = DocumentConfig {
        viewport: Some(Viewport::new(800, 800, scale, scheme)),
        net_provider: Some(Arc::new(Data)),
        base_url: Some("http://page.invalid/".into()),
        ..DocumentConfig::default()
    };
    let style = "<style>body { margin: 0 } img { display: block }</style>";
    let mut doc = support::load(&format!("<!DOCTYPE html>{style}{html}"), config);
    for _ in 0..3 {
        doc.resolve(0.0);
    }
    doc
}

fn svg(root: &str, content: &str) -> String {
    let text = format!("<svg xmlns='http://www.w3.org/2000/svg' {root}>{content}</svg>");
    let escaped = percent_encoding::utf8_percent_encode(&text, percent_encoding::NON_ALPHANUMERIC);
    format!("data:image/svg+xml,{escaped}")
}

/// What a page paints: where each fill is, in device px, its colour, and how many clips are round it
fn fills(doc: &mut BaseDocument) -> Vec<([f64; 4], [u8; 3], usize)> {
    let scale = doc.viewport().scale_f64();
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, scale, 800, 800, 0, 0);
    let (mut out, mut clips) = (Vec::new(), 0);
    for command in &scene.commands {
        match command {
            RenderCommand::PushClipLayer(_) => clips += 1,
            RenderCommand::PushLayer(_) => clips += 1,
            RenderCommand::PopLayer => clips -= 1,
            RenderCommand::Fill(fill) => {
                let Paint::Solid(color) = &fill.brush else {
                    continue;
                };
                let Rect { x0, y0, x1, y1 } =
                    (fill.transform * fill.shape.to_path(0.01)).bounding_box();
                let [r, g, b, _] = color.to_rgba8().to_u8_array();
                let place = [x0, y0, x1, y1].map(|v| (v * 100.0).round() / 100.0);
                out.push((place, [r, g, b], clips));
            }
            _ => {}
        }
    }
    assert_eq!(clips, 0);
    out
}

fn painted(html: &str) -> Vec<([f64; 4], [u8; 3], usize)> {
    fills(&mut page_in(html, 1.0, ColorScheme::Light))
}

const LIME: [u8; 3] = [0, 255, 0];
const RED: [u8; 3] = [255, 0, 0];
const SHAPE: &str = "<rect x='10' y='10' width='20' height='20' fill='lime'/>";

#[test]
fn an_image_that_stays_in_its_box_takes_no_clip() {
    let square = svg("viewBox='0 0 100 100'", SHAPE);
    let page = format!("<img src='{square}' style='width: 200px; height: 100px'>");
    assert_eq!(painted(&page), [([60.0, 10.0, 80.0, 30.0], LIME, 0)]);
    // what is past its view box shows, but not past its box
    let spilling = svg(
        "viewBox='0 0 100 100'",
        "<rect x='-999' y='10' width='9999' height='20' fill='lime'/>",
    );
    let page = format!("<img src='{spilling}' style='width: 200px; height: 100px'>");
    let fills = painted(&page);
    assert_eq!(fills.len(), 1);
    assert!(fills[0].2 > 0, "{fills:?}");
}

#[test]
fn an_image_is_stretched_as_its_box_is_rounded() {
    // forty frames of a sprite sheet, 20.25px each: each is a fortieth of the box as painted
    let sheet = svg(
        "viewBox='0 0 800 20'",
        "<rect x='20' width='20' height='20' fill='lime'/>",
    );
    let page = format!("<img src='{sheet}' style='width: 810px; height: 20.25px'>");
    assert_eq!(painted(&page), [([20.25, 0.0, 40.5, 20.0], LIME, 0)]);
}

#[test]
fn backgrounds_are_tiles_of_one_picture() {
    let tile = svg("width='100' height='100'", SHAPE);
    let page = |size: &str| {
        format!(
            "<div style=\"width: 200px; height: 100px; background: url({tile}); \
             background-size: {size}\"></div>"
        )
    };
    let places: Vec<_> = painted(&page("auto")).into_iter().map(|f| f.0).collect();
    assert_eq!(
        places,
        [[10.0, 10.0, 30.0, 30.0], [110.0, 10.0, 130.0, 30.0]]
    );
    let places: Vec<_> = painted(&page("200px 100px"))
        .into_iter()
        .map(|f| f.0)
        .collect();
    assert_eq!(places, [[20.0, 10.0, 60.0, 30.0]]);
}

#[test]
fn an_image_is_made_for_unzoomed_px() {
    let stroke = svg(
        "viewBox='0 0 50 50'",
        "<style>rect { fill: red } @media (max-width: 50px) { rect { fill: lime } }</style>
         <rect width='50' height='50'/>",
    );
    for style in ["width: 50px; zoom: 2", "width: 100px"] {
        let page = format!("<img src='{stroke}' style='{style}'>");
        let colour = if style.contains("zoom") { LIME } else { RED };
        assert_eq!(painted(&page), [([0.0, 0.0, 100.0, 100.0], colour, 0)]);
    }
    let page = format!("<img src='{stroke}' style='width: 50px'>");
    let fills = fills(&mut page_in(&page, 2.0, ColorScheme::Light));
    assert_eq!(fills, [([0.0, 0.0, 100.0, 100.0], LIME, 0)]);
}

#[test]
fn an_image_has_the_color_scheme_of_what_shows_it() {
    let image = svg(
        "width='9' height='9'",
        "<style>rect { fill: red } @media (prefers-color-scheme: dark) { rect { fill: lime } }</style>
         <rect width='9' height='9'/>",
    );
    let of = |style: &str, page: ColorScheme| {
        let html = format!("<img src='{image}' style='{style}'>");
        fills(&mut page_in(&html, 1.0, page))[0].1 == LIME
    };
    use ColorScheme::{Dark, Light};
    assert!(!of("", Light));
    assert!(of("", Dark));
    assert!(of("color-scheme: dark", Light));
    assert!(!of("color-scheme: light", Dark));
    assert!(of("color-scheme: light dark", Dark));
}

#[test]
fn html_in_an_image_is_painted() {
    let image = svg(
        "width='100' height='50'",
        "<foreignObject x='10' y='5' width='50' height='20'>
         <div xmlns='http://www.w3.org/1999/xhtml' style='height: 20px; background: lime'></div>
         </foreignObject>",
    );
    let page = format!("<img src='{image}' style='width: 200px; height: 100px'>");
    let fills = painted(&page);
    assert_eq!(fills.len(), 1, "{fills:?}");
    assert_eq!((fills[0].0, fills[0].1), ([20.0, 10.0, 120.0, 50.0], LIME));
}

#[test]
fn a_canvas_gets_the_picture_at_its_size() {
    let doc = page_in(
        &format!("<img src='{}'>", svg("width='100' height='100'", SHAPE)),
        1.0,
        ColorScheme::Light,
    );
    let img = doc.query_selector("img").ok().flatten().expect("an <img>");
    let element = doc.get_node(img).and_then(|n| n.element_data());
    let Some(acdom::node::ImageData::Svg(svg)) = element.and_then(|e| e.image_data()) else {
        panic!("no SVG");
    };
    let picture = acrender::svg_picture(svg, 50.0, 200.0);
    let [RenderCommand::Fill(fill)] = &picture.commands[..] else {
        panic!("{picture:?}");
    };
    let place = fill
        .transform
        .transform_rect_bbox(fill.shape.to_path(0.01).bounding_box());
    assert_eq!(place, Rect::new(5.0, 20.0, 15.0, 60.0));
    assert_ne!(fill.transform, Affine::IDENTITY);
}

#[test]
fn an_image_is_the_same_when_it_is_shown_otherwise() {
    // its document is let go once it is painted, and made again when that is not enough
    let image = svg(
        "viewBox='0 0 10 10' preserveAspectRatio='xMinYMin'",
        "<rect width='10' height='10' fill='lime'/>",
    );
    let page = |style: &str| format!("<img src='{image}' style='{style}'>");
    let mut doc = page_in(
        &page("width: 100px; height: 100px"),
        1.0,
        ColorScheme::Light,
    );
    let img = doc.query_selector("img").ok().flatten().expect("an <img>");
    for (width, height, side) in [
        (100, 100, 100.0),
        (50, 50, 50.0),
        (200, 100, 100.0),
        (300, 40, 40.0),
        (100, 100, 100.0),
    ] {
        let style = format!("width: {width}px; height: {height}px");
        let name = acdom::QualName::new(None, acdom::ns!(), acdom::local_name!("style"));
        doc.mutate().set_attribute(img, name, &style);
        doc.resolve(0.0);
        assert_eq!(fills(&mut doc), [([0.0, 0.0, side, side], LIME, 0)]);
    }
}

fn commands(html: &str) -> usize {
    let mut doc = page_in(html, 1.0, ColorScheme::Light);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 800, 0, 0);
    scene.commands.len()
}

/// Pictures in pictures, thirty of each in the next: they are paid for together, or this would be
/// 24 million rectangles
#[test]
fn pictures_in_pictures_come_to_an_end() {
    let mut picture = svg("width='9' height='9'", "<rect width='9' height='9'/>");
    for _ in 0..4 {
        let copies = "<use href='#i'/>".repeat(29);
        picture = svg(
            "width='9' height='9'",
            &format!("<image id='i' width='9' height='9' href='{picture}'/>{copies}"),
        );
    }
    let count = commands(&format!("<img src=\"{picture}\">").repeat(30));
    assert!((10_000..4_000_000).contains(&count), "{count}");
}

/// Large pictures, each shown once, are all shown: together they are more than what is shown again may be
#[test]
fn a_page_shows_each_of_its_pictures_whatever_they_take() {
    let line = "h1v1".repeat(15_000);
    let pictures: String = (0..80)
        .map(|n| {
            let path = format!("<path d='M{n} 0{line}'/>");
            let picture = svg("width='9' height='9' viewBox='0 0 15000 15000'", &path);
            format!("<img src=\"{picture}\">")
        })
        .collect();
    let fills = commands(&pictures);
    assert!(fills >= 80, "{fills}");
}

/// The colour in the middle of what a page of 60 x 60 on orange shows
fn on_orange(html: &str) -> [u8; 3] {
    let html = format!("<style>html {{ background: rgb(255 128 0) }}</style>{html}");
    let mut doc = page_in(&html, 1.0, ColorScheme::Light);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 60, 60, 0, 0);
    let shot = raster::rasterize(&scene, (60, 60)).on_white();
    let at = (30 * 60 + 30) * 4;
    [shot.rgba[at], shot.rgba[at + 1], shot.rgba[at + 2]]
}

#[test]
fn an_image_blends_with_itself_and_not_with_the_page() {
    let blend =
        "<rect width='60' height='60' fill='rgb(64 128 192)' style='mix-blend-mode:multiply'/>";
    let (own, with_page) = ([64, 128, 192], [64, 64, 0]);
    let alone = svg("width='60' height='60'", blend);
    assert_eq!(on_orange(&format!("<img src='{alone}'>")), own);
    let background = format!("<div style=\"height: 60px; background: url('{alone}')\"></div>");
    assert_eq!(on_orange(&background), own);
    // in a group, which blends with what is behind it as its parent does
    let grouped = svg(
        "width='60' height='60'",
        &format!("<g transform='scale(2)'>{blend}</g>"),
    );
    assert_eq!(on_orange(&format!("<img src='{grouped}'>")), own);
    // what is in the image is still behind it
    let two = svg(
        "width='60' height='60'",
        &format!("<rect width='60' height='60' fill='rgb(255 128 0)'/>{blend}"),
    );
    assert_eq!(on_orange(&format!("<img src='{two}'>")), with_page);
    // an image in an image, and an `<svg>` in the page, which does blend with it
    let nested = svg(
        "width='60' height='60'",
        &format!("<image width='60' height='60' href='{alone}'/>"),
    );
    assert_eq!(on_orange(&format!("<img src='{nested}'>")), own);
    assert_eq!(
        on_orange(&format!("<svg width='60' height='60'>{blend}</svg>")),
        with_page
    );
}

#[test]
fn only_an_image_that_blends_takes_a_layer_for_it() {
    let layers = |content: &str| {
        let image = svg("width='60' height='60'", content);
        let mut doc = page_in(&format!("<img src='{image}'>"), 1.0, ColorScheme::Light);
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 60, 60, 0, 0);
        let count = |c: &&RenderCommand| matches!(c, RenderCommand::PushLayer(_));
        scene.commands.iter().filter(count).count()
    };
    let rect = |style: &str| format!("<rect width='60' height='60' style='{style}'/>");
    assert_eq!(layers(&rect("")), 0);
    assert_eq!(layers(&rect("opacity:.5")), 1);
    assert_eq!(layers(&rect("mix-blend-mode:screen")), 2);
    // it is apart as it is
    let faded = format!("<g opacity='.5'>{}</g>", rect("mix-blend-mode:screen"));
    assert_eq!(layers(&faded), 2);
}

/// A page can be so long that all tiles of its background are more than are painted; those that show are not
#[test]
fn a_page_long_background_is_painted_where_it_shows() {
    let dot = svg("width='10' height='10'", "<path d='M0 0h5v5h-5z'/>");
    let html = format!("<div style='height: 500000px; background: url({dot})'></div>");
    let mut doc = page_in(&html, 1.0, ColorScheme::Light);
    for scroll in [0.0, 100000.0] {
        doc.scroll_viewport_by(0.0, -scroll);
        doc.resolve(0.0);
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 800, 0, 0);
        assert!(scene.commands.len() < 100_000, "{}", scene.commands.len());
        let picture = raster::rasterize(&scene, (800, 800)).on_white();
        let red = |x: u32, y: u32| picture.rgba[((y * 800 + x) * 4) as usize];
        for (x, y) in [(0, 0), (790, 0), (4, 794)] {
            assert_eq!(red(x, y), 0, "{x}, {y} at {scroll}");
            assert_eq!(red(x + 5, y), 255, "{x}, {y} at {scroll}");
        }
    }
}

/// The colors of a page 100 px large at these places
fn colors(html: &str, places: &[(u32, u32)]) -> Vec<[u8; 3]> {
    let mut doc = page_in(html, 1.0, ColorScheme::Light);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 800, 0, 0);
    let picture = raster::rasterize(&scene, (100, 100)).on_white();
    (places.iter())
        .map(|(x, y)| {
            let at = (y * 100 + x) as usize * 4;
            [0, 1, 2].map(|c| picture.rgba[at + c])
        })
        .collect()
}

fn near(a: &[[u8; 3]], b: &[[u8; 3]]) -> bool {
    let pairs = a.iter().flatten().zip(b.iter().flatten());
    a.len() == b.len() && pairs.into_iter().all(|(a, b)| a.abs_diff(*b) <= 2)
}

#[test]
fn images_fade_into_each_other() {
    let red = svg(
        "width='40' height='20'",
        "<rect width='40' height='20' fill='red'/>",
    );
    let half = svg(
        "width='20' height='40'",
        "<rect width='10' height='40' fill='blue'/>",
    );
    let page = |image: &str| {
        format!("<div style=\"width: 100px; height: 100px; background: {image} no-repeat\"></div>")
    };
    // 30 x 30, the mean of their sizes
    let both = format!("cross-fade(url(\"{red}\") 50%, url(\"{half}\"))").replace('"', "'");
    let seen = colors(&page(&both), &[(5, 25), (25, 25), (35, 5), (5, 35)]);
    let (white, pink) = ([255; 3], [255, 127, 127]);
    assert!(
        near(&seen, &[[128, 0, 128], pink, white, white]),
        "{seen:?}"
    );
    let old =
        format!("-webkit-cross-fade(url(\"{red}\"), url(\"{half}\"), 0.25)").replace('"', "'");
    let seen = colors(&page(&old), &[(5, 24), (34, 24), (36, 24), (34, 26)]);
    assert!(
        near(&seen, &[[191, 0, 64], [255, 64, 64], white, white]),
        "{seen:?}"
    );
    // colors and gradients are as large as there is room; what is missing of a whole is clear
    for (image, color) in [
        ("cross-fade(red, blue)", [128, 0, 128]),
        ("cross-fade(20% red, 30% blue)", [178, 128, 204]),
        ("cross-fade(100% red, 100% blue)", [128, 0, 128]),
        (
            "cross-fade(linear-gradient(red, red), image(blue) 75%)",
            [64, 0, 191],
        ),
        ("cross-fade(cross-fade(red, blue), lime)", [64, 128, 64]),
        ("image(green)", [0, 128, 0]),
        ("image-set(image(green) 1x)", [0, 128, 0]),
    ] {
        let seen = colors(&page(image), &[(50, 50), (99, 99)]);
        assert!(near(&seen, &[color; 2]), "{image}: {seen:?}");
    }
}

#[test]
fn a_faded_image_is_a_mask_and_a_border() {
    let html = "<div style='width: 60px; height: 60px; background: red; \
                mask-image: cross-fade(image(black), transparent)'></div>\
                <div style='width: 20px; height: 0; border: 10px solid; \
                border-image: cross-fade(red, blue) 1'></div>";
    let seen = colors(html, &[(30, 30), (5, 65), (45, 65)]);
    let half = [128, 0, 128];
    assert!(near(&seen, &[[255, 127, 127], half, [255; 3]]), "{seen:?}");
}

#[test]
fn an_element_shows_a_part_of_its_picture() {
    let quarters = "<rect width='20' height='20' fill='red'/>\
                    <rect x='20' width='20' height='20' fill='lime'/>\
                    <rect y='20' width='20' height='20' fill='blue'/>\
                    <rect x='20' y='20' width='20' height='20'/>";
    let picture = svg("width='40' height='40'", quarters);
    let page = |css: &str| {
        format!("<style>body {{ font-size: 0 }}</style><img style='{css}' src=\"{picture}\">")
    };
    let (red, lime, blue, white) = ([255, 0, 0], [0, 255, 0], [0, 0, 255], [255; 3]);
    let own = page("object-view-box: inset(0 0 50% 25%)");
    assert_eq!(
        colors(&own, &[(1, 1), (11, 1), (29, 19), (31, 1), (1, 21)]),
        [red, lime, lime, white, white]
    );
    let zoomed = page("zoom: 2; object-view-box: rect(20px 20px 40px 0)");
    assert_eq!(
        colors(&zoomed, &[(1, 1), (39, 39), (41, 41)]),
        [blue, blue, white]
    );
    let fitted = page(
        "width: 40px; height: 80px; object-fit: contain; object-view-box: xywh(0 0 20px 20px)",
    );
    // what is around the part shows where there is room
    assert_eq!(
        colors(&fitted, &[(1, 10), (39, 50), (1, 65), (41, 50)]),
        [white, red, blue, white]
    );
    let nothing = page("object-view-box: inset(50%)");
    assert_eq!(colors(&nothing, &[(1, 1), (39, 1)]), [red, lime]);
}

#[test]
fn a_zoomed_picture_is_larger() {
    let picture = svg(
        "width='20' height='10'",
        "<rect width='20' height='10' fill='red'/>",
    );
    let page = |css: &str| format!("<img style='{css}' src=\"{picture}\">");
    let (red, white) = ([255, 0, 0], [255; 3]);
    let places = [(1, 1), (39, 19), (41, 1), (1, 21)];
    assert_eq!(colors(&page("zoom: 2"), &places), [red, red, white, white]);
    let layer = format!(
        "<div style=\"width: 40px; height: 40px; zoom: 2; background: url('{picture}') no-repeat\"></div>"
    );
    assert_eq!(colors(&layer, &places), [red, red, white, white]);
}
