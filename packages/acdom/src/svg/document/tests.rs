//! What the document of an SVG image says of its size, and what it may load

use std::io::Write as _;
use std::sync::{Arc, Mutex};

use acde_scene::Scene;

use super::{Look, SvgDocument};
use crate::node::{ImageData, SvgImageData};
use crate::traits::net::{Bytes, NetHandler, NetProvider as _, Request};
use crate::util::{SvgImages, SvgzBudget};
use crate::{BaseDocument, NodeId};

/// How a lime `fill` prints
const LIME: &str = "c0: 0.0, c1: 1.0";

const XMLNS: &str = "xmlns='http://www.w3.org/2000/svg'";

fn open_in(images: &SvgImages, text: &str, fragment: Option<&str>) -> Result<SvgImageData, String> {
    SvgDocument::open(text.into(), fragment, images, &SvgzBudget::new())
        .map(SvgImageData::of_document)
}

fn open(root: &str, content: &str, fragment: Option<&str>) -> SvgImageData {
    let text = format!("<svg {XMLNS} {root}>{content}</svg>");
    open_in(&SvgImages::default(), &text, fragment).expect("an SVG")
}

fn look(size: (f32, f32)) -> Look {
    Look {
        size,
        dark: false,
        fitted: false,
    }
}

/// `read` from the document laid out at `size`
fn at<T>(svg: &SvgImageData, look: Look, read: impl FnOnce(&BaseDocument) -> T) -> Option<T> {
    let mut out = None;
    let document = svg.as_document().expect("a document");
    document.painted(look, usize::MAX, |doc| {
        out = Some(read(doc));
        (Scene::new(), false, 0)
    })?;
    out
}

fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
    doc.get_element_by_id(id).expect(id)
}

/// The box of `#a` where the image shows it
fn place(svg: &SvgImageData, size: (f32, f32)) -> [f32; 4] {
    box_at(svg, look(size))
}

fn box_at(svg: &SvgImageData, look: Look) -> [f32; 4] {
    let read = |doc: &BaseDocument| doc.svg_box(by_id(doc, "a")).expect("a box").1;
    let [x, y, w, h] = at(svg, look, read).expect("a picture");
    let (width, height) = look.size;
    [x * width, y * height, w * width, h * height].map(|v| (v * 100.0).round() / 100.0)
}

/// As Chrome 159's `naturalWidth` and `naturalHeight`, but with the ratio of a `viewBox` that is not to be kept, which
/// Chrome counts since
#[test]
fn a_size_is_what_the_root_says_then_its_ratio_then_300_by_150() {
    for (root, fragment, size) in [
        ("width='100' height='50'", None, (100.0, 50.0)),
        ("width='100'", None, (100.0, 150.0)),
        ("height='50'", None, (300.0, 50.0)),
        ("", None, (300.0, 150.0)),
        ("width='50%' height='50%'", None, (300.0, 150.0)),
        ("viewBox='0 0 100 100'", None, (150.0, 150.0)),
        ("width='1in' viewBox='0 0 2 1'", None, (96.0, 48.0)),
        (
            "viewBox='0 0 100 100' preserveAspectRatio='none'",
            None,
            (150.0, 150.0),
        ),
        ("viewBox='0 0 0 100'", None, (300.0, 150.0)),
        (
            "width='5em' height='2em' font-size='20'",
            None,
            (100.0, 40.0),
        ),
        (
            "width='10' height='10' style='width:50px'",
            None,
            (10.0, 10.0),
        ),
        (
            "viewBox='0 0 9 9'",
            Some("svgView(viewBox(0,0,60,40))"),
            (225.0, 150.0),
        ),
        (
            "width='7' height='7'",
            Some("svgView(viewBox(0,0,60,40))"),
            (7.0, 7.0),
        ),
    ] {
        let svg = open(root, "", fragment);
        assert_eq!(svg.intrinsic_size(), size, "{root} {fragment:?}");
    }
}

#[test]
fn a_root_fills_the_size_it_is_shown_at() {
    let shape = "<rect id='a' x='10' y='10' width='20' height='20'/>";
    let of = |root: &str| place(&open(root, shape, None), (200.0, 100.0));
    // its own size is stretched, side by side
    assert_eq!(of("width='100' height='100'"), [20.0, 10.0, 40.0, 20.0]);
    assert_eq!(of("width='100'"), [20.0, 10.0, 40.0, 20.0]);
    assert_eq!(of(""), [10.0, 10.0, 20.0, 20.0]);
    // a view box is fitted as it says
    assert_eq!(of("viewBox='0 0 100 100'"), [60.0, 10.0, 20.0, 20.0]);
    assert_eq!(
        of("viewBox='0 0 100 100' width='5' style='width:7px;display:none'"),
        [60.0, 10.0, 20.0, 20.0]
    );
    assert_eq!(
        of("viewBox='0 0 100 100' preserveAspectRatio='none'"),
        [20.0, 10.0, 40.0, 20.0]
    );
    let svg = open("viewBox='0 0 100 100'", shape, None);
    assert_eq!(place(&svg, (200.0, 100.0)), [60.0, 10.0, 20.0, 20.0]);
    let fitted = Look {
        fitted: true,
        ..look((200.0, 100.0))
    };
    assert_eq!(box_at(&svg, fitted), [20.0, 10.0, 40.0, 20.0]);
}

#[test]
fn a_fragment_says_what_is_shown() {
    let content = "<rect id='a' x='10' y='10' width='20' height='20'/>
        <view id='v' viewBox='10 10 20 10'/><view id='none' viewBox='0 0 0 10'/>";
    let of = |fragment: &str| open("viewBox='0 0 100 100'", content, Some(fragment));
    let all = [60.0, 10.0, 20.0, 20.0];
    for (fragment, shown) in [
        ("", all),
        ("elsewhere", all),
        ("v", [0.0, 0.0, 200.0, 200.0]),
        ("svgView(viewBox(10,10,20,10))", [0.0, 0.0, 200.0, 200.0]),
        (
            "svgView(viewBox(10%2C10%2C20%2C10))",
            [0.0, 0.0, 200.0, 200.0],
        ),
        (
            "svgView( preserveAspectRatio(none) ; viewBox(0 0 50 50) )&t=3",
            [40.0, 20.0, 80.0, 40.0],
        ),
        (
            "svgView(transform(translate(10 5)))",
            [70.0, 15.0, 20.0, 20.0],
        ),
        ("svgView(viewBox(0,0,9,9))&xywh=1,1,1,1", all),
        ("svgView(viewBox(0,0,9,9)", all),
        ("xywh=10,10,20,10", [0.0, 0.0, 200.0, 200.0]),
        (
            "xywh=1,1,1,1&xywh=percent:10,10,20,10",
            [0.0, 0.0, 200.0, 200.0],
        ),
        ("xywh=90,0,900,20", [-325.0, 50.0, 100.0, 100.0]),
        ("xywh=900,900,9,9", all),
        ("xywh=-1,0,9,9", all),
        ("xywh=1.5,0,9,9", all),
    ] {
        assert_eq!(place(&of(fragment), (200.0, 100.0)), shown, "{fragment}");
    }
    assert!(of("none").intrinsic_dimensions.degenerate_view_box);
}

#[test]
fn styles_see_the_size_the_scheme_and_the_target() {
    let content = "<style>
        rect { fill: red } @media (min-width: 150px) { #a { fill: lime } }
        @media (prefers-color-scheme: dark) { #b { fill: lime } } :target { fill: lime }
        </style><rect id='a'/><rect id='b'/><rect id='c'/>";
    let svg = open("viewBox='0 0 100 100'", content, Some("c"));
    let limes = |size: (f32, f32), dark: bool| {
        let shown = Look { dark, ..look(size) };
        at(&svg, shown, |doc| {
            ["a", "b", "c"].map(|id| {
                let style = doc.nodes[by_id(doc, id)].style().expect("a style");
                format!("{:?}", style.groups.fill()).contains(LIME)
            })
        })
        .expect("a picture")
    };
    assert_eq!(limes((100.0, 100.0), false), [false, false, true]);
    assert_eq!(limes((200.0, 200.0), false), [true, false, true]);
    assert_eq!(limes((100.0, 100.0), true), [false, true, true]);
}

#[test]
fn a_picture_is_kept_and_serves_every_size_of_its_ratio_when_it_only_grows() {
    let painted = |root: &str, content: &str, sizes: &[(f32, f32)]| {
        let svg = open(root, content, None);
        let document = svg.as_document().expect("a document");
        let mut count = 0;
        for size in sizes {
            document.painted(look(*size), usize::MAX, |_| {
                count += 1;
                (Scene::new(), false, 0)
            });
        }
        count
    };
    let sizes = [(10.0, 10.0), (20.0, 20.0), (10.0, 10.0), (20.0, 10.0)];
    let shape = "<rect width='5' height='5'/>";
    assert_eq!(painted("viewBox='0 0 9 9'", shape, &sizes), 2);
    assert_eq!(painted("width='9' height='9'", shape, &sizes), 2);
    // user units are px
    assert_eq!(painted("", shape, &sizes), 3);
    for content in [
        "<rect width='1vw' height='5'/>",
        "<style>@media (width) {}</style>",
        "<path vector-effect='non-scaling-stroke'/>",
        "<foreignObject/>",
    ] {
        assert_eq!(
            painted("viewBox='0 0 9 9'", content, &sizes),
            3,
            "{content}"
        );
    }
    let padded = "viewBox='0 0 9 9' style='padding: 1px'";
    assert_eq!(painted(padded, shape, &sizes), 3);
    assert_eq!(painted("viewBox='0 0 9 9'", shape, &[(0.0, 5.0)]), 0);
    // not all of them are kept
    let many: Vec<(f32, f32)> = (1..=6)
        .map(|n| (n as f32, 1.0))
        .chain([(1.0, 1.0)])
        .collect();
    assert_eq!(painted("", shape, &many), 7);
}

#[test]
fn only_an_svg_document_is_one() {
    let images = SvgImages::default();
    for text in [
        "",
        "not XML",
        "<svg/>",
        "<html xmlns='http://www.w3.org/1999/xhtml'/>",
        "<svg xmlns='http://www.w3.org/2000/svg'>",
        "<!DOCTYPE a [<!ENTITY a '&b;&b;'><!ENTITY b '&a;&a;'>]><svg xmlns='http://www.w3.org/2000/svg'>&a;</svg>",
    ] {
        assert!(open_in(&images, text, None).is_err(), "{text}");
    }
}

/// The picture the `<image>` `#a` shows
fn picture(svg: &SvgImageData) -> Option<ImageData> {
    at(svg, look((100.0, 100.0)), |doc| {
        let element = doc.nodes[by_id(doc, "a")].element_data()?;
        element.image_data().cloned()
    })
    .flatten()
    .filter(|image| !matches!(image, ImageData::None))
}

#[test]
fn an_image_loads_what_is_in_it_and_nothing_else() {
    let inner = format!("<svg {XMLNS} width=\"7\" height=\"7\"/>").replace('<', "&lt;");
    let of = |href: &str| {
        let shown = ["image", "feImage"].map(|tag| {
            let content = format!("<{tag} id='a' href='{href}'/>");
            picture(&open("width='100' height='100'", &content, None))
        });
        assert_eq!(shown[0].is_some(), shown[1].is_some(), "{href}");
        shown.into_iter().next().flatten()
    };
    let inner = inner.replace(['\'', '"'], "&quot;");
    let known = of(&format!("data:image/svg+xml,{inner}"));
    let Some(ImageData::Svg(known)) = known else {
        panic!("{known:?} is no SVG");
    };
    assert_eq!(known.intrinsic_size(), (7.0, 7.0));

    let file = std::env::temp_dir().join(format!("acdom-svg-image-{}.svg", std::process::id()));
    std::fs::write(&file, format!("<svg {XMLNS}/>")).expect("a file");
    let path = file.to_str().expect("a path");
    let name = file.file_name().and_then(|n| n.to_str()).expect("a name");
    for href in [
        path.to_owned(),
        format!("file://{path}"),
        name.to_owned(),
        format!("../{name}"),
        "http://127.0.0.1/a.svg".to_owned(),
        "//127.0.0.1/a.svg".to_owned(),
        "http://[".to_owned(),
    ] {
        assert!(of(&href).is_none(), "{href}");
    }
    std::fs::remove_file(&file).expect("the file");
}

/// Whether what `url` embeds is handed on
fn served(url: &str) -> bool {
    struct Seen(Arc<Mutex<bool>>);
    impl NetHandler for Seen {
        fn bytes(self: Box<Self>, _: String, _: Bytes) {
            *self.0.lock().expect("no panic") = true;
        }

        fn failed(self: Box<Self>, _: String) {}
    }
    let seen = Arc::default();
    let request = Request::get(url::Url::parse(url).expect("a URL"));
    super::Embedded.fetch(0, request, Box::new(Seen(Arc::clone(&seen))));
    *seen.lock().expect("no panic")
}

#[test]
fn what_an_image_embeds_has_a_limit() {
    let of = |size: usize| format!("data:image/png,{}", "a".repeat(size));
    assert!(served(&of(crate::util::SVG_DATA_IMAGE_LIMIT)));
    assert!(!served(&of(crate::util::SVG_DATA_IMAGE_LIMIT + 1)));
    assert!(!served("https://page.example/a.png"));
    assert!(!served("file:///etc/hosts"));
}

#[test]
fn nested_images_share_what_may_be_inflated() {
    let gzip = |bytes: &[u8]| {
        let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        out.write_all(bytes).expect("written");
        out.finish().expect("compressed")
    };
    let nested = |spaces: usize| {
        use base64::Engine as _;
        let text = format!("<svg {XMLNS}>{}</svg>", crate::util::filler(spaces));
        let data = base64::engine::general_purpose::STANDARD.encode(gzip(text.as_bytes()));
        format!("data:image/svg+xml;base64,{data}")
    };
    let half = nested(crate::util::SVGZ_INFLATED_LIMIT / 2 + 100);
    let of = |first: &str, second: &str| {
        let content = format!("<image href='{first}'/><image id='a' href='{second}'/>");
        picture(&open("width='100' height='100'", &content, None)).is_some()
    };
    assert!(of("", &half));
    assert!(of(&half, &nested(10).replace("base64,", "base64, ")));
    assert!(!of(&half, &half.replace("base64,", "base64, ")));
    // gzip in gzip is not inflated again
    let text = format!("<svg {XMLNS}/>");
    let url = |bytes: &[u8]| {
        use base64::Engine as _;
        let data = base64::engine::general_purpose::STANDARD.encode(bytes);
        format!("data:image/svg+xml;base64,{data}")
    };
    assert!(of("", &url(&gzip(text.as_bytes()))));
    assert!(!of("", &url(&gzip(&gzip(text.as_bytes())))));
}

#[test]
fn images_nest_to_a_limit() {
    let mut text = format!("<svg {XMLNS} width='9' height='9'/>");
    for _ in 0..14 {
        let escaped: String =
            percent_encoding::utf8_percent_encode(&text, percent_encoding::NON_ALPHANUMERIC)
                .collect();
        text = format!("<svg {XMLNS}><image id='a' href='data:image/svg+xml,{escaped}'/></svg>");
        if text.len() > 1 << 20 {
            break;
        }
    }
    assert!(open_in(&SvgImages::default(), &text, None).is_ok());
    let deep = SvgImages {
        depth: crate::iframe::MAX_SUBDOCUMENT_DEPTH,
        ..SvgImages::default()
    };
    assert!(open_in(&deep, &format!("<svg {XMLNS}/>"), None).is_err());
}

#[test]
fn elements_nest_to_a_limit() {
    let deep = |n: usize| {
        format!(
            "{}<rect id='a' width='9'/>{}",
            "<g>".repeat(n),
            "</g>".repeat(n)
        )
    };
    let has = |n: usize| {
        let svg = open("width='9' height='9'", &deep(n), None);
        at(&svg, look((9.0, 9.0)), |doc| {
            doc.get_element_by_id("a").is_some()
        })
    };
    assert_eq!(has(super::DEEPEST - 2), Some(true));
    assert_eq!(has(super::DEEPEST), Some(false));
    assert_eq!(has(20_000), Some(false));
}
