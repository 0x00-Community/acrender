//! acrender: a dotted or dashed border, table border or text decoration far longer than the
//! viewport (page CSS can make one millions of pixels long; `CssBox` saturates lengths at Blink's
//! `LayoutUnit` limit, 33554431 px) costs only what shows of it: the painter makes the dots and
//! dashes that reach into the viewport, not every one along the whole length.

mod support;

use std::collections::HashSet;
use std::sync::mpsc;
use std::time::Duration;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::BaseDocument;
use kurbo::Shape as _;

/// `work`'s result, or the process aborted after `seconds` (a painter that makes every dot of a
/// 33-million-pixel border runs for minutes and takes gigabytes: no thread may be left at it)
fn within<T: Send + 'static>(
    seconds: u64,
    what: &str,
    work: impl FnOnce() -> T + Send + 'static,
) -> T {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(work());
    });
    match result.recv_timeout(Duration::from_secs(seconds)) {
        Ok(value) => value,
        Err(_) => {
            eprintln!("{what}: still painting after {seconds}s");
            std::process::abort();
        }
    }
}

fn load(html: &str) -> BaseDocument {
    let mut doc = support::load(html, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    doc
}

/// The fills and strokes painting `html` on an 800 x 600 page: how many path elements they
/// have, and the red fills' bounding boxes that fall in the viewport
fn paint(html: &str) -> (usize, Vec<kurbo::Rect>) {
    let mut doc = load(html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let viewport = kurbo::Rect::new(0.0, 0.0, 800.0, 600.0);
    let mut elements = 0;
    let mut red = Vec::new();
    for command in &scene.commands {
        let (shape, transform, brush) = match command {
            RenderCommand::Fill(fill) => (&fill.shape, fill.transform, Some(&fill.brush)),
            RenderCommand::Stroke(stroke) => (&stroke.shape, stroke.transform, None),
            _ => continue,
        };
        elements += shape.elements().len();
        if let Some(Paint::Solid(color)) = brush
            && color.to_rgba8().r == 255
            && color.to_rgba8().g == 0
        {
            let bounds = transform.transform_rect_bbox(shape.bounding_box());
            if !bounds.intersect(viewport).is_zero_area() {
                red.push(bounds);
            }
        }
    }
    (elements, red)
}

#[test]
fn a_border_millions_of_pixels_long_makes_only_the_dots_and_dashes_that_show() {
    let cases = [
        "<div style='width: 1e9px; height: 40px; border: 9px dotted red'></div>",
        "<div style='width: 40px; height: 1e9px; border: 9px dotted red'></div>",
        "<div style='width: 1e9px; height: 40px; border: 9px dotted red; border-radius: 3e9px'></div>",
        "<div style='width: 1e9px; height: 1e9px; border: 9px dotted red; border-radius: 20px'></div>",
        "<table style='border-collapse: collapse; width: 1e9px'><tr><td style='border: 9px dotted red'>x</td></tr></table>",
        "<table style='border-collapse: collapse; width: 1e9px'><tr><td style='border: 9px dashed red'>x</td></tr></table>",
        "<table style='border-collapse: collapse; height: 1e9px'><tr><td style='border: 9px dotted red'>x</td></tr></table>",
    ];
    for case in cases {
        let html = format!("<style>body {{ margin: 0 }}</style>{case}");
        let (elements, red) = within(20, case, move || paint(&html));
        assert!(elements < 100_000, "{case}: {elements} path elements");
        assert!(!red.is_empty(), "{case}: no red dot or dash on screen");
    }
}

#[test]
fn a_text_decoration_millions_of_pixels_long_makes_only_the_dots_dashes_and_waves_that_show() {
    let cases = [
        (
            "letter-spacing: 1e8px; text-decoration: underline dotted red",
            true,
        ),
        (
            "letter-spacing: 1e8px; text-decoration: underline dashed red",
            true,
        ),
        (
            "letter-spacing: 1e8px; text-decoration: underline wavy red",
            false,
        ),
        (
            "word-spacing: 1e9px; text-decoration: overline dotted red",
            true,
        ),
    ];
    for (style, fills) in cases {
        let html = format!(
            "<style>body {{ margin: 0 }}</style><p style='white-space: nowrap; {style}'>a b c d</p>"
        );
        let (elements, red) = within(20, style, move || paint(&html));
        assert!(elements < 100_000, "{style}: {elements} path elements");
        assert!(
            !fills || !red.is_empty(),
            "{style}: no red dot or dash on screen"
        );
    }
}

/// The dots of `doc` painted at its scroll position through a fragment cache that painted it
/// before (`cache`), and painted afresh, as rounded centres
fn cached_and_fresh(
    doc: &mut BaseDocument,
    cache: &mut acrender::PaintCache,
) -> (Vec<String>, Vec<String>) {
    let none = HashSet::new();
    let size = (1.0, 800, 600);
    let mut fresh = Scene::new();
    acrender::paint_scene_reference(&mut fresh, doc, size, true, &none);
    let (mut scene, mut pieces) = (Scene::new(), Vec::new());
    acrender::paint_scene_cached(&mut scene, &mut pieces, doc, size, cache, true, &none);
    let mut cached = scene.commands.clone();
    for piece in &pieces {
        for command in &piece.commands[piece.range.clone()] {
            cached.push(acrender::placed(command.clone(), piece.transform));
        }
    }
    let dots = |commands: &[RenderCommand]| {
        let mut dots: Vec<String> = commands
            .iter()
            .filter_map(|command| match command {
                RenderCommand::Fill(fill) => Some(fill),
                _ => None,
            })
            .flat_map(|fill| {
                let transform = fill.transform;
                fill.shape
                    .elements()
                    .iter()
                    .filter_map(move |element| element.end_point().map(|p| transform * p))
                    .collect::<Vec<_>>()
            })
            .filter(|p| (0.0..800.0).contains(&p.x) && (0.0..600.0).contains(&p.y))
            .map(|p| format!("{:.1},{:.1}", p.x, p.y))
            .collect();
        dots.sort();
        dots
    };
    (dots(&cached), dots(&fresh.commands))
}

#[test]
fn a_cached_long_dotted_border_shows_its_dots_where_the_page_scrolls_to() {
    // acrender: the dots of a border taller than the viewport are made for the viewport, so the
    // fragment holding them is right only where it was painted: scrolled, it is painted again
    let html = "<style>body { margin: 0 }</style>\
        <div style='position: relative; z-index: 1; width: 100px; height: 100000px; \
        border-left: 9px dotted red'></div>";
    let mut doc = load(html);
    let mut cache = acrender::PaintCache::default();
    let (cached, fresh) = cached_and_fresh(&mut doc, &mut cache);
    assert_eq!(cached, fresh, "first frame");
    for y in [5000.0, 5003.5, 60000.0] {
        doc.scroll_viewport_by(0.0, y);
        doc.resolve(0.0);
        let (cached, fresh) = cached_and_fresh(&mut doc, &mut cache);
        assert!(!fresh.is_empty(), "scrolled by {y}: no dots");
        assert_eq!(cached, fresh, "scrolled by {y}");
    }
}

/// How many path elements painting `html` makes, and the bounding boxes on screen of what it
/// paints red (fills and strokes)
fn painted_red(html: &str) -> (usize, Vec<kurbo::Rect>) {
    let mut doc = load(html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let viewport = kurbo::Rect::new(0.0, 0.0, 800.0, 600.0);
    let (mut elements, mut red) = (0, Vec::new());
    for command in &scene.commands {
        let (shape, transform, brush, spread) = match command {
            RenderCommand::Fill(fill) => (&fill.shape, fill.transform, &fill.brush, 0.0),
            RenderCommand::Stroke(stroke) => (
                &stroke.shape,
                stroke.transform,
                &stroke.brush,
                stroke.style.width / 2.0,
            ),
            _ => continue,
        };
        elements += shape.elements().len();
        if let Paint::Solid(color) = brush
            && color.to_rgba8().r == 255
            && color.to_rgba8().g == 0
        {
            let local = shape.bounding_box().inflate(spread, spread);
            let bounds = transform.transform_rect_bbox(local).intersect(viewport);
            if bounds.width() > 0.0 && bounds.height() > 0.0 {
                red.push(bounds);
            }
        }
    }
    (elements, red)
}

#[test]
fn a_line_squeezed_to_show_millions_of_dots_or_dashes_is_drawn_as_chrome_draws_it() {
    // acrender: Chrome 159 (GPU and CPU raster) past Skia's million dashes: a straight dotted
    // line solid, a straight dashed one not at all, a rounded border solid; a wavy line has no
    // such limit in Chrome (one tiled wave), so the band its squeezed waves fill
    let squeeze = "transform: scale(1e-5, 1); transform-origin: 0 0";
    let cases = [
        (format!("<div style='width: 1e9px; height: 40px; border-top: 9px dotted red; {squeeze}'></div>"), true),
        (format!("<div style='width: 1e9px; height: 40px; border-top: 9px dashed red; {squeeze}'></div>"), false),
        (format!("<div style='width: 1e9px; height: 40px; border: 9px dotted red; border-radius: 20px; {squeeze}'></div>"), true),
        ("<div style='width: 1e9px; height: 40px; border: 9px dotted red; border-radius: 20px'></div>".to_string(), true),
        (format!("<table style='border-collapse: collapse; width: 1e9px; {squeeze}'><tr><td style='border-top: 9px dotted red'>x</td></tr></table>"), true),
        (format!("<table style='border-collapse: collapse; width: 1e9px; {squeeze}'><tr><td style='border-top: 9px dashed red'>x</td></tr></table>"), false),
        (format!("<p style='white-space: nowrap; letter-spacing: 1e8px; text-decoration: underline dotted red; {squeeze}'>a b c d</p>"), true),
        (format!("<p style='white-space: nowrap; letter-spacing: 1e8px; text-decoration: underline dashed red; {squeeze}'>a b c d</p>"), false),
        (format!("<p style='white-space: nowrap; letter-spacing: 1e8px; text-decoration: underline wavy red; {squeeze}'>a b c d</p>"), true),
    ];
    for (case, shows) in cases {
        let html = format!("<style>body {{ margin: 0 }}</style>{case}");
        let started = std::time::Instant::now();
        let (elements, red) = within(20, &case.clone(), move || painted_red(&html));
        let took = started.elapsed();
        assert!(took < Duration::from_secs(2), "{case}: took {took:?}");
        assert!(elements < 10_000, "{case}: {elements} path elements");
        let widest = red.iter().map(|r| r.width()).fold(0.0, f64::max);
        match shows {
            true => assert!(widest > 100.0, "{case}: drawn solid, {red:?}"),
            false => assert!(red.is_empty(), "{case}: not drawn, {red:?}"),
        }
    }
}
