//! acrender: what an SVG refers to in other files, as Chrome 159
//! shows it, and how the files are asked for

#![cfg(feature = "svg")]

mod support;

use std::sync::{Arc, Mutex};

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use acdom::traits::shell::{ColorScheme, Viewport};
use acdom::{BaseDocument, DocumentConfig};
use kurbo::{Rect, Shape as _};

const LIME: [u8; 3] = [0, 255, 0];
const RED: [u8; 3] = [255, 0, 0];
const BLACK: [u8; 3] = [0, 0, 0];

struct Asked {
    doc: usize,
    url: String,
    destination: &'static str,
    cors: &'static str,
    handler: Option<Box<dyn NetHandler>>,
}

/// Keeps what is asked for until it is told to answer
#[derive(Default)]
struct Net(Mutex<Vec<Asked>>);

impl NetProvider for Net {
    fn fetch(&self, doc: usize, request: Request, handler: Box<dyn NetHandler>) {
        self.0.lock().unwrap().push(Asked {
            doc,
            url: request.url.to_string(),
            destination: handler.destination(),
            cors: handler.cors(),
            handler: Some(handler),
        });
    }
}

struct Page {
    doc: BaseDocument,
    net: Arc<Net>,
}

const AT: &str = "http://page.invalid/";

impl Page {
    fn new(html: &str) -> Self {
        let net = Arc::new(Net::default());
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            net_provider: Some(net.clone()),
            base_url: Some(format!("{AT}page.html")),
            ..DocumentConfig::default()
        };
        let style = "<style>body { margin: 0 } svg { display: block }</style>";
        let mut doc = support::load(&format!("<!DOCTYPE html>{style}{html}"), config);
        doc.resolve(0.0);
        Self { doc, net }
    }

    /// Answers whatever is asked for from `files` until nothing more is
    fn with(html: &str, files: &[(&str, &str)]) -> Self {
        let mut page = Self::new(html);
        while page.answer(files, false) {}
        page
    }

    fn answer(&mut self, files: &[(&str, &str)], opaque: bool) -> bool {
        let mut waiting = Vec::new();
        for asked in self.net.0.lock().unwrap().iter_mut() {
            waiting.extend(asked.handler.take().map(|h| (asked.url.clone(), h)));
        }
        let any = !waiting.is_empty();
        for (url, mut handler) in waiting {
            let known = files.iter().find(|(name, _)| url == format!("{AT}{name}"));
            match known {
                Some((_, content)) => {
                    if opaque {
                        handler.opaque();
                    }
                    let content = match content.starts_with("<svg") {
                        true => {
                            content.replacen("<svg", "<svg xmlns='http://www.w3.org/2000/svg'", 1)
                        }
                        false => content.to_string(),
                    };
                    handler.bytes(url, Bytes::from(content.into_bytes()));
                }
                None => handler.failed(url),
            }
        }
        self.doc.resolve(0.0);
        any
    }

    fn asked(&self) -> Vec<(String, &'static str, &'static str)> {
        let asked = self.net.0.lock().unwrap();
        let of = |a: &Asked| (a.url.replace(AT, ""), a.destination, a.cors);
        asked.iter().map(of).collect()
    }

    /// Where each plain fill is and its colour, `None` for one that is not plain
    fn fills(&mut self) -> Vec<([f64; 4], Option<[u8; 3]>)> {
        let fills = self.scene().commands.into_iter().filter_map(|command| {
            let RenderCommand::Fill(fill) = command else {
                return None;
            };
            let color = match &fill.brush {
                Paint::Solid(color) => {
                    let [r, g, b, _] = color.to_rgba8().to_u8_array();
                    Some([r, g, b])
                }
                _ => None,
            };
            let Rect { x0, y0, x1, y1 } =
                (fill.transform * fill.shape.to_path(0.01)).bounding_box();
            Some(([x0, y0, x1, y1].map(|v| (v * 100.0).round() / 100.0), color))
        });
        fills.collect()
    }

    fn scene(&mut self) -> Scene {
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut self.doc, 1.0, 400, 400, 0, 0);
        scene
    }

    /// The boxes things are clipped to
    fn clips(&mut self) -> Vec<[f64; 4]> {
        let clips = self.scene().commands.into_iter().filter_map(|command| {
            let RenderCommand::PushClipLayer(layer) = command else {
                return None;
            };
            let b = (layer.transform * layer.clip.to_path(0.01)).bounding_box();
            Some([b.x0, b.y0, b.x1, b.y1])
        });
        clips.collect()
    }
}

/// What the only thing a page shows is filled with
fn colour(html: &str, files: &[(&str, &str)]) -> Option<[u8; 3]> {
    let mut page = Page::with(html, files);
    let fills = page.fills();
    assert_eq!(fills.len(), 1, "{html}: {fills:?}");
    fills[0].1
}

#[test]
fn a_used_element_shows_once_its_file_came() {
    let icons =
        "<svg><rect id='a' width='10' height='10'/><rect id='b' width='30' height='5'/></svg>";
    let mut page = Page::new(
        "<svg fill='lime'><use href='icons.svg#a'/></svg><svg fill='red'><use href='icons.svg#b'/></svg>",
    );
    assert_eq!(page.fills(), []);
    assert_eq!(
        page.asked(),
        [("icons.svg".into(), "image", "anonymous")],
        "one request for both, which the page could read"
    );
    page.answer(&[("icons.svg", icons)], false);
    assert_eq!(
        page.fills(),
        [
            ([0.0, 0.0, 10.0, 10.0], Some(LIME)),
            ([0.0, 150.0, 30.0, 155.0], Some(RED))
        ]
    );
    assert_eq!(page.asked().len(), 1);
}

/// The page can read what an inline `<svg>` shows (`getBBox()`), so nothing it may not read gets in
#[test]
fn a_file_the_page_may_not_read_is_not_shown() {
    for opaque in [true, false] {
        let mut page = Page::new("<svg id='s'><use href='f.svg#a'/></svg>");
        let file = "<svg><rect id='a' width='10' height='10'/></svg>";
        let files: &[_] = if opaque { &[("f.svg", file)] } else { &[] };
        page.answer(files, opaque);
        assert_eq!(page.fills(), []);
        let svg = page.doc.get_element_by_id("s").unwrap();
        let name = acdom::qual_name!("width");
        page.doc.mutate().set_attribute(svg, name, "50");
        page.doc.resolve(0.0);
        assert_eq!(page.fills(), []);
        assert_eq!(page.asked().len(), 1, "it is not asked for again");
    }
}

#[test]
fn what_is_used_has_the_styles_of_its_file_and_inherits_from_the_use() {
    let file = "<svg fill='red'><style>.c { fill: lime } g > #in, svg > #in { fill: red } :root { --c: red }
        #t:target { fill: lime } @media (width: 0) { #w { fill: lime } } @media (prefers-color-scheme: dark) { #d { fill: red } }
        </style><rect id='c' class='c' width='9' height='9'/><rect id='p' width='9' height='9'/>
        <g><rect id='in' width='9' height='9'/></g><rect id='v' style='fill: var(--c)' width='9' height='9'/>
        <g fill='red'><g id='t'><rect width='9' height='9'/></g></g><rect id='w' width='9' height='9'/>
        <rect id='d' width='9' height='9'/></svg>";
    let show = |id: &str| {
        let html = format!(
            "<style>#p, rect {{ fill: red }}</style><svg fill='black' style='--c: lime'><use href='f.svg#{id}'/></svg>"
        );
        colour(&html, &[("f.svg", file)])
    };
    for id in ["c", "v", "t", "w"] {
        assert_eq!(show(id), Some(LIME), "{id}");
    }
    for id in ["p", "in", "d"] {
        assert_eq!(show(id), Some(BLACK), "{id}");
    }
}

#[test]
fn a_use_without_a_fragment_shows_the_root() {
    let file = "<svg viewBox='0 0 5 5' width='10' height='10'><style>:root { fill: red } svg:not(:root) { fill: lime }</style>
        <rect width='20' height='20'/></svg>";
    let mut page = Page::with("<svg><use href='f.svg'/></svg>", &[("f.svg", file)]);
    assert_eq!(page.fills(), [([0.0, 0.0, 40.0, 40.0], Some(LIME))]);
    assert!(
        page.clips().contains(&[0.0, 0.0, 10.0, 10.0]),
        "{:?}",
        page.clips()
    );
}

/// `url(#g)` is to an element of the document it is written in, wherever it is inherited to
#[test]
fn links_are_to_the_document_they_are_in() {
    let gradient = |color: &str| {
        format!("<linearGradient id='g'><stop stop-color='{color}'/></linearGradient>")
    };
    let file = format!(
        "<svg>{}<rect id='own' width='9' height='9' fill='url(#g)'/><rect id='not' width='9' height='9'/>
         <rect id='none' width='9' height='9' fill='url(#page) lime'/><use id='two' href='h.svg#r'/></svg>",
        gradient("lime")
    );
    let page = format!(
        "{}<linearGradient id='page'><stop stop-color='red'/></linearGradient>",
        gradient("red")
    );
    let files = [
        ("f.svg", &*file),
        ("h.svg", "<svg><rect id='r' width='9' height='9'/></svg>"),
    ];
    let show = |id: &str| {
        let html = format!("<svg fill='url(#g)'>{page}<use href='f.svg#{id}'/></svg>");
        colour(&html, &files)
    };
    assert_eq!(show("own"), Some(LIME));
    assert_eq!(show("not"), Some(RED));
    assert_eq!(show("none"), Some(LIME));
    assert_eq!(show("two"), Some(RED));
}

#[test]
fn paints_clips_masks_and_markers_may_be_in_files() {
    let file = "<svg><linearGradient id='g'><stop stop-color='lime'/></linearGradient>
        <clipPath id='c'><rect width='7' height='7'/></clipPath>
        <marker id='k' markerWidth='4' markerHeight='4' markerUnits='userSpaceOnUse'><rect width='4' height='4' fill='lime'/></marker>
        <mask id='m'><rect width='6' height='6' fill='white'/></mask></svg>";
    let files = [("f.svg", file)];
    let filled = |fill: &str| {
        colour(
            &format!("<svg><rect width='9' height='9' fill='{fill}'/></svg>"),
            &files,
        )
    };
    assert_eq!(filled("url(f.svg#g)"), Some(LIME));
    assert_eq!(filled("url(f.svg#none) red"), Some(RED));
    assert_eq!(filled("url(missing.svg#g) red"), Some(RED));
    let mut page = Page::with(
        "<svg><path fill='none' d='M20 0h1' marker-start='url(f.svg#k)'/></svg>",
        &files,
    );
    assert_eq!(page.fills(), [([20.0, 0.0, 24.0, 4.0], Some(LIME))]);
    for html in [
        "<svg><rect width='9' height='9' clip-path='url(f.svg#c)'/></svg>",
        "<svg><clipPath id='u'><use href='g.svg#r'/></clipPath><rect width='9' height='9' clip-path='url(#u)'/></svg>",
        "<div style='clip-path: url(f.svg#c); background: lime; width: 9px; height: 9px'></div>",
    ] {
        let more = [
            files[0],
            ("g.svg", "<svg><rect id='r' width='7' height='7'/></svg>"),
        ];
        let mut page = Page::with(html, &more);
        assert!(
            page.clips().contains(&[0.0, 0.0, 7.0, 7.0]),
            "{html}: {:?}",
            page.clips()
        );
    }
    for html in [
        "<svg><rect width='9' height='9' mask='url(f.svg#m)'/></svg>",
        "<div style='mask: url(f.svg#m); background: lime; width: 9px; height: 9px'></div>",
    ] {
        let mut page = Page::with(html, &files);
        let fills = page.fills();
        let white = ([0.0, 0.0, 6.0, 6.0], Some([255; 3]));
        assert!(fills.contains(&white), "{html}: {fills:?}");
    }
}

#[test]
fn files_that_refer_to_one_another_end() {
    let a = "<svg><g id='x'><rect width='9' height='9'/><use href='b.svg#x'/></g></svg>";
    let b = "<svg><g id='x'><use href='a.svg#x'/></g></svg>";
    let mut page = Page::with(
        "<svg><use href='a.svg#x'/></svg>",
        &[("a.svg", a), ("b.svg", b)],
    );
    assert!(page.fills().len() <= 1, "{:?}", page.fills());
    assert_eq!(page.asked().len(), 2);
}

/// Nothing but its pictures and what it refers to is loaded for a file, all of it for the page
#[test]
fn a_file_loads_its_pictures_for_the_page() {
    let file = "<svg><style>@import 'no.css'; @font-face { font-family: X; src: url(no.ttf) }</style>
        <g id='x'><image href='i.svg' width='8' height='8'/><text font-family='X'>a</text></g></svg>";
    let picture = "<svg width='8' height='8'><rect width='8' height='8' fill='lime'/></svg>";
    let mut page = Page::with(
        "<svg><use href='f.svg#x'/></svg>",
        &[("f.svg", file), ("i.svg", picture)],
    );
    let names: Vec<_> = page.asked().into_iter().map(|(url, ..)| url).collect();
    assert_eq!(names, ["f.svg", "i.svg"]);
    let id = page.doc.id();
    assert!(
        page.net
            .0
            .lock()
            .unwrap()
            .iter()
            .all(|asked| asked.doc == id)
    );
    let fills = page.fills();
    assert!(
        fills.contains(&([0.0, 0.0, 8.0, 8.0], Some(LIME))),
        "{fills:?}"
    );
}

#[test]
fn a_use_shows_no_data_url_and_an_image_has_no_files() {
    let mut page = Page::with(
        "<svg><use href=\"data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'><rect id='x' width='9' height='9'/></svg>#x\"/></svg>",
        &[],
    );
    assert_eq!((page.fills(), page.asked()), (vec![], vec![]));
    // what `url()` is to may be in one
    let gradient =
        "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg'><linearGradient id='g'/></svg>";
    let page = Page::with(
        &format!(
            "<svg><rect width='9' height='9' style=\"fill: url(&quot;{gradient}#g&quot;)\"/></svg>"
        ),
        &[],
    );
    assert_eq!(page.asked().len(), 1);
    let image = "<svg width='9' height='9'><use href='f.svg#x'/></svg>";
    let page = Page::with(
        "<img src='i.svg'>",
        &[
            ("i.svg", image),
            ("f.svg", "<svg><rect id='x' width='9' height='9'/></svg>"),
        ],
    );
    assert_eq!(page.asked().len(), 1);
}

#[test]
fn a_file_has_a_target_for_so_many_fragments() {
    const MANY: usize = 40;
    let rects: String = (0..MANY)
        .map(|n| format!("<rect id='r{n}' width='{}' height='1'/>", n + 1))
        .collect();
    let file = format!("<svg><style>:target {{ fill: lime }}</style>{rects}</svg>");
    let uses: String = (0..MANY)
        .map(|n| format!("<use href='f.svg#r{n}'/>"))
        .collect();
    let mut page = Page::with(
        &format!("<svg height='1'>{uses}</svg>"),
        &[("f.svg", &file)],
    );
    let fills = page.fills();
    assert_eq!(fills.len(), MANY, "all are shown");
    let targets = fills.iter().filter(|(_, color)| *color == Some(LIME));
    let targets = targets.count();
    assert!((20..MANY).contains(&targets), "{targets}");
    assert_eq!(page.asked().len(), 1);
}

#[test]
fn files_nothing_uses_any_more_are_not_kept_for_ever() {
    let mut page = Page::new("<svg><use id='u' href='0.svg#a'/><use href='kept.svg#a'/></svg>");
    let file = "<svg><rect id='a' width='9' height='9'/></svg>";
    let node = page.doc.get_element_by_id("u").expect("the <use>");
    let names: Vec<String> = (0..100).chain([0]).map(|n| format!("{n}.svg")).collect();
    for name in &names {
        let href = acdom::QualName::new(None, acdom::ns!(), "href".into());
        page.doc
            .mutate()
            .set_attribute(node, href, &format!("{name}#a"));
        page.doc.resolve(0.0);
        while page.answer(&[(name, file), ("kept.svg", file)], false) {}
        assert_eq!(page.fills().len(), 2, "{name}");
    }
    let asked = page.asked();
    let times = |name: &str| asked.iter().filter(|(url, ..)| url == name).count();
    assert_eq!(times("0.svg"), 2, "it was dropped and came again");
    assert_eq!(times("kept.svg"), 1, "one that is used is kept");
}
