//! acrender: a raster `<image>` inside an SVG is drawn by its colour profile, as Chrome draws it: a Display P3 PNG
//! comes out in sRGB (P3 green clipped), keeps its P3 pixels for a wide host, and is decoded once per image.
#![cfg(feature = "svg")]

mod support;

use std::sync::Arc;

use acde_scene::{Paint, RenderCommand};
use acdom::node::ImageData;
use acdom::traits::net::{Bytes, NetHandler, NetProvider, Request};
use acdom::{BaseDocument, DocumentConfig};
use image::ImageEncoder as _;

const PIXELS: [u8; 8] = [0, 255, 0, 255, 200, 120, 80, 255];

fn png(icc: Option<Vec<u8>>) -> Vec<u8> {
    let mut out = Vec::new();
    let mut encoder = image::codecs::png::PngEncoder::new(&mut out);
    if let Some(icc) = icc {
        encoder.set_icc_profile(icc).unwrap();
    }
    encoder
        .write_image(&PIXELS, 2, 1, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

fn svg(png: &[u8]) -> BaseDocument {
    let source = format!(
        "<svg xmlns='http://www.w3.org/2000/svg' width='2' height='1'><image width='2' height='1' href='data:image/png,{}'/></svg>",
        percent_encoding::percent_encode(png, percent_encoding::NON_ALPHANUMERIC)
    );
    let source = percent_encoding::utf8_percent_encode(&source, percent_encoding::NON_ALPHANUMERIC);
    let config = DocumentConfig {
        net_provider: Some(Arc::new(Data)),
        ..DocumentConfig::default()
    };
    let html = format!("<img src='data:image/svg+xml,{source}'>");
    let mut doc = support::load(&html, config);
    doc.resolve(0.0);
    doc
}

/// Answers percent-encoded `data:` URLs
struct Data;

impl NetProvider for Data {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        let (_, data) = url.split_once(',').expect("a data: URL");
        let bytes: Vec<u8> = percent_encoding::percent_decode_str(data).collect();
        handler.bytes(url.clone(), Bytes::from(bytes));
    }
}

fn drawn(doc: &BaseDocument) -> peniko::ImageBrush {
    let img = doc.query_selector("img").unwrap().unwrap();
    let element = doc.get_node(img).unwrap().element_data().unwrap();
    let Some(ImageData::Svg(svg)) = element.image_data() else {
        panic!("the image is no SVG");
    };
    let picture = acrender::svg_picture(svg, 2.0, 1.0);
    picture
        .commands
        .iter()
        .find_map(|c| match c {
            RenderCommand::Fill(fill) => match &fill.brush {
                Paint::Image(brush) => Some(brush.clone()),
                _ => None,
            },
            _ => None,
        })
        .expect("the image is drawn")
}

fn near(got: &[u8], want: &[u8]) -> bool {
    got.len() == want.len() && got.iter().zip(want).all(|(g, w)| g.abs_diff(*w) <= 1)
}

#[test]
fn a_display_p3_image_in_an_svg_is_drawn_by_its_profile_and_keeps_its_p3_pixels() {
    let p3 = svg(&png(Some(
        moxcms::ColorProfile::new_display_p3().encode().unwrap(),
    )));
    let brush = drawn(&p3);
    assert!(
        near(
            brush.image.data.data(),
            &[0, 255, 0, 255, 213, 115, 70, 255]
        ),
        "{:?}",
        brush.image.data.data()
    );
    assert_eq!(
        drawn(&p3).image.data.id(),
        brush.image.data.id(),
        "decoded once while the image lives"
    );
    let wide = acdom::take_wide_rasters()
        .into_iter()
        .find(|w| w.data.id() == brush.image.data.id())
        .expect("noted for a wide host");
    assert!(
        near(wide.display_p3.data(), &PIXELS),
        "{:?}",
        wide.display_p3.data()
    );
}

#[test]
fn an_untagged_image_in_an_svg_keeps_its_bytes() {
    let plain = svg(&png(None));
    assert_eq!(drawn(&plain).image.data.data(), &PIXELS);
}
