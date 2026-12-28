//! Text that is cut off: `text-overflow` at both ends of a line and with a string, `line-clamp`, and the
//! floats in a box that is cut off.
#[path = "support/raster.rs"]
mod raster;
mod support;

use raster::Picture;

fn drawn(html: &str) -> Picture {
    let html = format!("<style>body {{ margin: 0; font: 20px/40px monospace }}</style>{html}");
    let mut doc = support::load(&html, support::config(400, 200, 1.0, None));
    doc.resolve(0.0);
    let mut scene = acde_scene::Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 200, 0, 0);
    raster::rasterize(&scene, (400, 200)).on_white()
}

/// From where to where something dark is in the rows `rows`, if anything is
fn dark(picture: &Picture, rows: std::ops::Range<usize>) -> Option<(usize, usize)> {
    let width = picture.width as usize;
    let is_dark = |x: usize| {
        (rows.clone()).any(|y| {
            picture.rgba[(y * width + x) * 4..][..3]
                .iter()
                .all(|c| *c < 128)
        })
    };
    let first = (0..width).find(|x| is_dark(*x))?;
    let last = (0..width).rev().find(|x| is_dark(*x))?;
    Some((first, last))
}

fn close(a: Option<(usize, usize)>, b: Option<(usize, usize)>) {
    let near = |a: usize, b: usize| a.abs_diff(b) <= 1;
    let same = match (a, b) {
        (Some(a), Some(b)) => near(a.0, b.0) && near(a.1, b.1),
        (a, b) => a == b,
    };
    assert!(same, "{a:?} {b:?}");
}

const CLIPS: &str = "width: 124px; white-space: nowrap; overflow: hidden";

#[test]
fn a_line_ends_with_a_string_where_it_is_cut() {
    // ten characters fit, of which the string takes three
    let cut = drawn(&format!(
        "<div style='{CLIPS}; text-overflow: \"end\"'>lllllllllllllllll</div>"
    ));
    let plain = drawn("<div>lllllllend</div>");
    assert_eq!(cut.rgba, plain.rgba);
}

#[test]
fn a_line_from_right_to_left_is_cut_at_its_left_end() {
    let mark = "&#x2026;";
    let cut = drawn(&format!(
        "<div dir=rtl style='{CLIPS}; text-overflow: ellipsis'>&#x5d0;&#x5d1;&#x5d2;&#x5d3;&#x5d4;\
         &#x5d5;&#x5d6;&#x5d7;&#x5d8;&#x5d9;&#x5da;&#x5db;&#x5dc;&#x5dd;&#x5de;&#x5df;&#x5e0;</div>"
    ));
    let whole = drawn(&format!(
        "<div dir=rtl style='{CLIPS}'>&#x5d0;&#x5d1;&#x5d2;&#x5d3;&#x5d4;\
         &#x5d5;&#x5d6;&#x5d7;&#x5d8;&#x5d9;&#x5da;&#x5db;&#x5dc;&#x5dd;&#x5de;&#x5df;&#x5e0;</div>"
    ));
    // the right end is as it was, the left one is the mark
    let width = cut.width as usize;
    let differs = (0..width).rev().find(|x| {
        (0..40)
            .any(|y| cut.rgba[(y * width + x) * 4..][..4] != whole.rgba[(y * width + x) * 4..][..4])
    });
    assert!(differs.is_some_and(|x| x < 45), "{differs:?}");
    let alone = dark(&drawn(&format!("<div>{mark}</div>")), 0..40).unwrap();
    let (first, _) = dark(&cut, 0..40).unwrap();
    assert!(first < 24 + alone.0, "{first} {alone:?}");
}

/// A field from right to left has the start of its text at its right end, and the mark at the left one
#[test]
fn a_field_ends_with_its_mark_where_its_text_is_cut() {
    let field = |rest: &str| {
        drawn(&format!(
            "<style>input {{ font: 20px/40px monospace; width: 124px; height: 40px; padding: 0; border: 0 }}</style>\
             <input {rest}>"
        ))
    };
    let line = |rest: &str| drawn(&format!("<div style='{CLIPS}'>{rest}</div>"));
    let long = "value=llllllllllllllllllll";
    let cut = field(&format!("{long} style='text-overflow: \"end\"'"));
    close(dark(&cut, 0..40), dark(&line("lllllllend"), 0..40));
    let hint = field("placeholder=llllllllllllllllllll style='text-overflow: \"end\"'");
    assert_ne!(hint.rgba, field("placeholder=llllllllllllllllllll").rgba);
    let back = field(&format!("{long} dir=rtl style='text-overflow: \"end\"'"));
    let plain = field(&format!("{long} dir=rtl"));
    let width = back.width as usize;
    let differs = |x: usize| {
        (0..40).any(|y| {
            back.rgba[(y * width + x) * 4..][..4] != plain.rgba[(y * width + x) * 4..][..4]
        })
    };
    assert!((0..40).any(differs));
    assert!(!(45..124).any(differs));
}

#[test]
fn two_values_are_for_the_left_and_the_right_side() {
    let of = |sides: &str, dir: &str| {
        let style = format!("{CLIPS}; text-overflow: {sides}");
        drawn(&format!(
            "<div dir={dir} style='{style}'>llllllllllllllllllll</div>"
        ))
        .rgba
    };
    assert_eq!(of("clip \"end\"", "ltr"), of("\"end\"", "ltr"));
    assert_eq!(of("\"end\" clip", "ltr"), of("clip", "ltr"));
    assert_ne!(of("clip", "ltr"), of("\"end\"", "ltr"));
}

#[test]
fn text_that_is_cut_off_ends_with_a_mark() {
    let cut = drawn("<div style='line-clamp: 1; width: 124px'>llll llll llll</div>");
    let plain = drawn("<div>llll llll&#x2026;</div>");
    close(dark(&cut, 0..40), dark(&plain, 0..40));
    assert_eq!(dark(&cut, 40..200), None);
    let own = drawn("<div style='line-clamp: 1 \"end\"; width: 124px'>llll llll llll</div>");
    assert_eq!(own.rgba, drawn("<div>llllend</div>").rgba);
    let hidden =
        drawn("<div style='line-clamp: 1; width: 124px; visibility: hidden'>ll<br>ll</div>");
    assert_eq!(dark(&hidden, 0..200), None);
}

#[test]
fn a_float_is_cut_where_the_content_ends() {
    // (without acdom's feature `floats` a float is a box in the line)
    let beside = drawn("<b style='float: left; width: 30px; height: 60px'></b>l<br>l");
    if dark(&beside, 40..80).is_none_or(|(first, _)| first < 30) {
        return;
    }
    let float = "float: left; width: 30px; height: 150px; background: #000";
    for (more, content) in [
        ("", "&nbsp;<br>&nbsp;<br>&nbsp;"),
        (
            "",
            "<p style='margin: 0'>&nbsp;<p style='margin: 0'>&nbsp;<p>&nbsp;",
        ),
        ("; position: relative", "&nbsp;<br>&nbsp;<br>&nbsp;"),
    ] {
        let picture = drawn(&format!(
            "<div style='line-clamp: 2 no-ellipsis; padding: 10px'><b style='{float}{more}'></b>{content}</div>"
        ));
        assert_eq!(dark(&picture, 10..90), Some((10, 39)), "{content}");
        assert_eq!(dark(&picture, 90..200), None, "{content}");
    }
}
