use std::sync::Arc;
use std::time::{Duration, Instant};

use data_url::DataUrl;

use super::Moving;
use crate::node::RasterImageData;
use crate::traits::net::{Bytes, NetHandler, NetProvider, Request};
use crate::traits::shell::{ColorScheme, Viewport};
use crate::{BaseDocument, DocumentConfig, NodeId, test_html};

/// Two pixels that are red for 200 ms, lime for 100 and blue for 50
const GIF: &str = "data:image/gif;base64,R0lGODlhAgABAIEAAP8AAAAAAAAAAAAAACH/C05FVFNDQVBFMi4wAwEAAAAh+QQAFAAAACwAAAAAAgABAAAIBQABAAgIACH5BAEKAAEALAAAAAACAAEAgQD/AAAAAAAAAAAAAAgFAAEACAgAIfkEAQUAAQAsAAAAAAIAAQCBAAD/AAAAAAAAAAAACAUAAQAICAA7";
/// It does not say how often it plays
const GIF_ONCE: &str = "data:image/gif;base64,R0lGODlhAgABAIEAAP8AAAAAAAAAAAAAACH5BAAUAAAALAAAAAACAAEAAAgFAAEACAgAIfkEAQoAAQAsAAAAAAIAAQCBAP8AAAAAAAAAAAAACAUAAQAICAAh+QQBBQABACwAAAAAAgABAIEAAP8AAAAAAAAAAAAIBQABAAgIADs=";
/// It says that it plays once again
const GIF_AGAIN: &str = "data:image/gif;base64,R0lGODlhAgABAIEAAP8AAAAAAAAAAAAAACH/C05FVFNDQVBFMi4wAwEBAAAh+QQAFAAAACwAAAAAAgABAAAIBQABAAgIACH5BAEKAAEALAAAAAACAAEAgQD/AAAAAAAAAAAAAAgFAAEACAgAIfkEAQUAAQAsAAAAAAIAAQCBAAD/AAAAAAAAAAAACAUAAQAICAA7";
/// It plays twice
const PNG: &str = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAIAAAABCAIAAAB7QOjdAAAACGFjVEwAAAADAAAAAiDj2+wAAAAaZmNUTAAAAAAAAAACAAAAAQAAAAAAAAAAAAEABQAA8nXxRAAAAAxJREFUeJxj/M8AAgAGCAEBWs8GSAAAABpmY1RMAAAAAQAAAAIAAAABAAAAAAAAAAAAAQAKAABiWlytAAAAE2ZkQVQAAAACeJxjZPjPwMDAAAAFCQEBjSodAAAAABpmY1RMAAAAAwAAAAIAAAABAAAAAAAAAAAAAQAUAACZdAE+AAAAE2ZkQVQAAAAEeJxjZGD4z8DAAAAECgEBUgPrWQAAAABJRU5ErkJggg==";
/// It plays once
const WEBP: &str = "data:image/webp;base64,UklGRrQAAABXRUJQVlA4WAoAAAACAAAAAQAAAAAAQU5JTQYAAAAAAAAAAQBBTk1GKAAAAAAAAAAAAAEAAAAAAMgAAAJWUDhMDwAAAC8BAAAABxD9j/4HIqL/AQBBTk1GKAAAAAAAAAAAAAEAAAAAAGQAAABWUDhMDwAAAC8BAAAAB9D/iP4HIqL/AQBBTk1GKAAAAAAAAAAAAAEAAAAAADIAAABWUDhMDwAAAC8BAAAABxDR//4HIqL/AQA=";

fn bytes(url: &str) -> Bytes {
    let (body, _) = DataUrl::process(url).unwrap().decode_to_vec().unwrap();
    Bytes::from(body)
}

fn open(bytes: &Bytes) -> Option<Arc<Moving>> {
    let first = crate::image_color::decode_raster(bytes).unwrap();
    Moving::open(bytes, &first).map(Arc::new)
}

fn colour(pixels: &[u8]) -> char {
    match pixels[..4] {
        [255, 0, 0, 255] => 'r',
        [0, 255, 0, 255] => 'g',
        [0, 0, 255, 255] => 'b',
        _ => '?',
    }
}

/// Does `step` until it says that no frame is on its way that is due
fn settle(mut step: impl FnMut() -> bool) {
    let end = Instant::now() + Duration::from_secs(20);
    while !step() {
        assert!(Instant::now() < end, "no frame came");
        std::thread::sleep(Duration::from_millis(1));
    }
}

/// What it shows every 50 ms from 0 on, `many` times
fn film(moving: &Arc<Moving>, many: u32) -> String {
    let frame = |i: u32| {
        let now = 10.0 + f64::from(i) * 0.05 + 0.001;
        settle(|| moving.advance(now).1.is_none_or(|next| next > now));
        colour(moving.shown().0.data())
    };
    (0..many).map(frame).collect()
}

#[test]
fn frames_last_as_the_file_says_and_play_as_often() {
    let play = "rrrrggb";
    for (url, plays) in [(GIF_ONCE, 1), (GIF_AGAIN, 2), (PNG, 2), (WEBP, 1)] {
        let rest = "b".repeat(5);
        let moving = open(&bytes(url)).expect("frames");
        assert_eq!(
            film(&moving, plays * 7 + 5),
            play.repeat(plays as usize) + &rest,
            "{url}"
        );
        assert_eq!(moving.advance(99.0), (false, None));
    }
    let moving = open(&bytes(GIF)).expect("frames");
    assert_eq!(film(&moving, 70), play.repeat(10));
}

#[test]
fn frames_that_are_not_kept_are_decoded_again() {
    let moving = open(&bytes(GIF)).expect("frames");
    moving.state().let_go();
    assert_eq!(film(&moving, 21), "rrrrggb".repeat(3));
    assert!(moving.state().kept.is_empty());
}

#[test]
fn an_image_that_is_far_behind_goes_on_from_where_it_is() {
    let moving = open(&bytes(GIF)).expect("frames");
    assert_eq!(film(&moving, 1), "r");
    settle(|| moving.advance(60.0).0);
    assert_eq!(colour(moving.shown().0.data()), 'g');
    assert_eq!(moving.advance(60.05), (false, Some(60.1)));
}

#[test]
fn a_file_that_breaks_off_stays_at_its_last_whole_frame() {
    let whole = bytes(GIF_ONCE);
    let moving = open(&whole.slice(..whole.len() - 20)).expect("frames");
    assert_eq!(film(&moving, 9), "rrrrggggg");
    let one = [&whole[..51], b";"].concat();
    assert!(open(&Bytes::from(one)).is_none(), "it has but one");
}

pub(crate) struct Data;

impl NetProvider for Data {
    fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
        let url = request.url.to_string();
        let body = bytes(&url);
        handler.bytes(url, body);
    }
}

fn page(html: &str) -> BaseDocument {
    test_html::load(
        html,
        DocumentConfig {
            viewport: Some(Viewport::new(200, 100, 1.0, ColorScheme::Light)),
            net_provider: Some(Arc::new(Data)),
            base_url: Some("https://page.example/".into()),
            ..DocumentConfig::default()
        },
    )
}

fn at(doc: &mut BaseDocument, now: f64) {
    settle(|| {
        doc.resolve(now);
        doc.wakes_at().is_none_or(|at| at > now)
    });
}

fn epoch(doc: &BaseDocument, id: &str) -> (NodeId, u64) {
    let node = doc.get_element_by_id(id).unwrap();
    let element = doc.nodes[node].element_data().unwrap();
    (node, element.paint_epoch)
}

fn shown(raster: Option<&RasterImageData>) -> char {
    colour(raster.expect("a picture").pixels().data())
}

#[test]
fn the_pictures_on_the_screen_move_and_the_document_says_when() {
    let mut doc = page(&format!(
        "<style>body {{ margin: 0 }} img, div {{ display: block; width: 20px; height: 20px }}
         #b {{ background: url({PNG}) }} #far {{ margin-top: 1000px }}</style>
         <img id=a src='{GIF}'><div id=b></div><img id=still src='{GIF_ONCE}' style='display: none'>
         <img id=far src='{WEBP}'>"
    ));
    at(&mut doc, 5.0);
    at(&mut doc, 5.0);
    assert!(doc.has_moving_images());
    assert_eq!(doc.wakes_at(), Some(5.2));
    let before = ["a", "b", "far"].map(|id| epoch(&doc, id));
    let look = |doc: &BaseDocument, id| {
        let (node, _) = epoch(doc, id);
        let element = doc.nodes[node].element_data().unwrap();
        let layer = element.background_images.first().and_then(Option::as_ref);
        match layer.map(|layer| &layer.image) {
            Some(crate::node::ImageData::Raster(raster)) => shown(Some(raster)),
            _ => shown(element.raster_image_data()),
        }
    };
    at(&mut doc, 5.1);
    assert_eq!(before, ["a", "b", "far"].map(|id| epoch(&doc, id)));
    at(&mut doc, 5.21);
    let after = ["a", "b", "far"].map(|id| epoch(&doc, id));
    let painted: Vec<bool> = (0..3).map(|i| after[i] != before[i]).collect();
    assert_eq!(painted, [true, true, false]);
    let looks = ["a", "b", "far", "still"].map(|id| look(&doc, id));
    assert_eq!(looks, ['g', 'g', 'r', 'r']);
    doc.scroll_viewport_by(0.0, -1000.0);
    at(&mut doc, 6.0);
    at(&mut doc, 6.21);
    assert_eq!(look(&doc, "far"), 'g');
    for id in ["a", "b", "far"] {
        let (node, _) = epoch(&doc, id);
        doc.mutate().remove_node(node);
    }
    at(&mut doc, 6.22);
    assert_eq!(doc.wakes_at(), None);
}

#[cfg(feature = "svg")]
#[test]
fn an_svg_image_moves_from_when_it_is_first_shown() {
    use crate::node::ImageData;
    let svg = "data:image/svg+xml,<svg xmlns='http://www.w3.org/2000/svg' width='20' height='20'>\
        <rect id='r' width='10' height='5'><set attributeName='width' to='20' begin='1s' dur='1s'/></rect></svg>";
    let mut doc = page(&format!("<img id=a src=\"{svg}\">"));
    at(&mut doc, 3.0);
    let width = |doc: &BaseDocument| {
        let (node, _) = epoch(doc, "a");
        let Some(ImageData::Svg(image)) = doc.nodes[node].element_data().unwrap().image_data()
        else {
            panic!("an SVG")
        };
        let look = crate::svg::Look {
            size: (20.0, 20.0),
            dark: false,
            fitted: false,
        };
        let mut width = None;
        image
            .as_document()
            .unwrap()
            .painted(look, usize::MAX, |doc| {
                let rect = doc.get_element_by_id("r").unwrap();
                width = doc.svg_box(rect).map(|(_, [_, _, width, _])| width);
                (acde_scene::Scene::new(), false, 0)
            });
        width
    };
    assert_eq!(width(&doc), Some(0.5));
    assert_eq!(doc.wakes_at(), Some(4.0));
    let before = epoch(&doc, "a");
    at(&mut doc, 3.5);
    assert_eq!((epoch(&doc, "a"), width(&doc)), (before, None));
    at(&mut doc, 4.0);
    assert_ne!(epoch(&doc, "a"), before);
    assert_eq!(width(&doc), Some(1.0));
    assert_eq!(doc.wakes_at(), Some(5.0));
    at(&mut doc, 5.0);
    assert_eq!((width(&doc), doc.wakes_at()), (Some(0.5), None));
}

#[test]
fn a_progress_bar_without_a_value_moves() {
    let mut doc = page(
        "<progress id=a></progress><progress id=b value=1></progress>
         <progress id=c style='appearance: none'></progress>",
    );
    at(&mut doc, 5.0);
    let next = doc.wakes_at().unwrap();
    assert!((5.0..5.1).contains(&next), "{next}");
    assert!(doc.moving_bar_position() < 0.001);
    let before = ["a", "b", "c"].map(|id| epoch(&doc, id));
    doc.resolve(5.625);
    assert!((doc.moving_bar_position() - 0.5).abs() < 0.001);
    let after = ["a", "b", "c"].map(|id| epoch(&doc, id));
    let painted: Vec<bool> = (0..3).map(|i| after[i] != before[i]).collect();
    assert_eq!(painted, [true, false, false]);

    let value = |doc: &mut BaseDocument, id: &str, value: Option<&str>| {
        let node = doc.get_element_by_id(id).unwrap();
        let name = crate::qual_name!("value");
        match value {
            Some(value) => doc.mutate().set_attribute(node, name, value),
            None => doc.mutate().clear_attribute(node, name),
        }
    };
    value(&mut doc, "a", Some("0.5"));
    at(&mut doc, 6.0);
    assert_eq!(doc.wakes_at(), None);
    value(&mut doc, "b", None);
    doc.resolve(7.0);
    assert!(doc.wakes_at().is_some());
}
