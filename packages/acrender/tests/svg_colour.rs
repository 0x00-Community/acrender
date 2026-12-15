//! acrender: a raster `<image>` inside an SVG is drawn by its colour profile, as Chrome draws it: a Display P3 PNG
//! comes out in sRGB (P3 green clipped), keeps its P3 pixels for a wide host, and is decoded once per tree.
#![cfg(feature = "svg")]

use acde_scene::{Paint, RenderCommand};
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

fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            out.push(if i <= chunk.len() {
                ABC[(n >> (18 - 6 * i) & 63) as usize] as char
            } else {
                '='
            });
        }
    }
    out
}

fn svg(png: &[u8]) -> acdom::node::SvgImageData {
    let source = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="1"><image width="2" height="1" href="data:image/png;base64,{}"/></svg>"#,
        base64(png)
    );
    acdom::node::SvgImageData::from_data(source.as_bytes(), &usvg::Options::default())
        .expect("an SVG")
}

fn drawn(svg: &acdom::node::SvgImageData) -> peniko::ImageBrush {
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
        "decoded once while the tree lives"
    );
    assert!(acrender::svg_is_wide(&p3.tree));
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
    assert!(!acrender::svg_is_wide(&plain.tree));
}
