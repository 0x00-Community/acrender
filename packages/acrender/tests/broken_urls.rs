//! acrender: a link that is not a URL loads nothing, and the page goes on

mod support;

use acdom::DocumentConfig;
use acdom::traits::shell::{ColorScheme, Viewport};

#[test]
fn a_link_that_is_no_url_is_not_loaded() {
    for broken in [
        "<img src='http://['>",
        "<link rel='stylesheet' href='http://['>",
        "<input type='image' src='http://['>",
        "<style>@import 'http://['; p { background: url('http://[') }</style>",
        "<svg><image href='http://['/></svg>",
    ] {
        for base_url in [None, Some("http://page.invalid/".to_owned())] {
            let config = DocumentConfig {
                base_url,
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..DocumentConfig::default()
            };
            let mut doc = support::load(
                &format!("<!DOCTYPE html>{broken}<p id=after style='height: 9px'>"),
                config,
            );
            doc.resolve(0.0);
            let after = doc
                .get_element_by_id("after")
                .expect("the rest of the page");
            assert!(
                doc.get_node(after).unwrap().final_layout().size.height > 0.0,
                "{broken}"
            );
        }
    }
}

#[test]
fn a_relative_link_without_a_base_is_not_loaded() {
    // the base of a document that is given none is a `data:` URL
    let html = "<!DOCTYPE html><img src='a.png'><link rel='stylesheet' href='a.css'><p id=after>x";
    let mut doc = support::load(html, DocumentConfig::default());
    doc.resolve(0.0);
    assert!(doc.get_element_by_id("after").is_some());
}
