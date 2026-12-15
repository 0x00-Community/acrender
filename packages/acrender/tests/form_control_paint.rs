//! acrender: checkboxes, radio buttons and range inputs are drawn in Chrome 159's colours and
//! shapes (acdev#122). The expected values are the ones measured from Chrome's pixels: its default
//! accent #0075ff, the #767676 edge, the disabled greys, a 2px corner, a tick 0.16 of the box wide,
//! a dot 0.6 of the radio across, an 8px track and a 15px thumb that moves in whole CSS pixels.
//! Pages are 800 x 600 at device scale 1.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::local_name;
use acdom::node::SpecialElementData;
use kurbo::{Cap, Join, Rect, Shape};

/// A fill or stroke the page painted: its kind, bounding box (transform applied, stroke width not
/// included), colour as 8-bit RGBA and, for a stroke, its width
#[derive(Debug)]
struct Mark {
    stroke: Option<kurbo::Stroke>,
    bounds: Rect,
    rgba: [u8; 4],
}

fn marks(html: &str, accent: Option<[u8; 3]>) -> Vec<Mark> {
    let mut config = support::config(800, 600, 1.0, None);
    config.viewport.as_mut().unwrap().accent = accent;
    let mut doc = support::load(html, config);
    // the embedder (libacde) keeps a range input's thumb position; here it is `value` of 0..100
    let ranges: Vec<_> = doc
        .tree()
        .iter()
        .filter_map(|(id, n)| {
            let e = n.element_data()?;
            (e.attr(local_name!("type")) == Some("range")).then(|| {
                let value = e
                    .attr(local_name!("value"))
                    .map_or(50.0, |v| v.parse().unwrap());
                (id, value / 100.0)
            })
        })
        .collect();
    for (id, fraction) in ranges {
        let element = doc.get_node_mut(id).unwrap().element_data_mut().unwrap();
        element.special_data = SpecialElementData::RangeInput(fraction);
    }
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let rgba = |paint: &Paint| match paint {
        Paint::Solid(c) => c.components.map(|v| (v * 255.0).round() as u8),
        other => panic!("a control is painted in solid colours, not {other:?}"),
    };
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(f) => Some(Mark {
                stroke: None,
                bounds: f.transform.transform_rect_bbox(f.shape.bounding_box()),
                rgba: rgba(&f.brush),
            }),
            RenderCommand::Stroke(s) => Some(Mark {
                stroke: Some(s.style.clone()),
                bounds: s.transform.transform_rect_bbox(s.shape.bounding_box()),
                rgba: rgba(&s.brush),
            }),
            _ => None,
        })
        .collect()
}

/// The marks inside `area` (CSS px), in paint order
fn within(marks: &[Mark], area: Rect) -> Vec<&Mark> {
    marks
        .iter()
        .filter(|m| area.inflate(0.01, 0.01).contains_rect(m.bounds))
        .collect()
}

fn near(a: Rect, b: Rect) -> bool {
    [a.x0 - b.x0, a.y0 - b.y0, a.x1 - b.x1, a.y1 - b.y1]
        .iter()
        .all(|d| d.abs() < 0.01)
}

fn assert_fill(mark: &Mark, bounds: Rect, rgba: [u8; 4], what: &str) {
    assert!(mark.stroke.is_none(), "{what}: a fill, not {mark:?}");
    assert!(
        near(mark.bounds, bounds),
        "{what}: {mark:?}, expected {bounds:?}"
    );
    assert_eq!(mark.rgba, rgba, "{what}");
}

fn assert_stroke(mark: &Mark, bounds: Rect, width: f64, rgba: [u8; 4], what: &str) {
    let stroke = mark
        .stroke
        .as_ref()
        .unwrap_or_else(|| panic!("{what}: a stroke, not {mark:?}"));
    assert!(
        (stroke.width - width).abs() < 1e-6,
        "{what}: width {}",
        stroke.width
    );
    assert!(
        near(mark.bounds, bounds),
        "{what}: {mark:?}, expected {bounds:?}"
    );
    assert_eq!(mark.rgba, rgba, "{what}");
}

const PAGE: &str = "<style>body { margin: 0 } input { position: absolute; margin: 0 }</style>\
    <input type=checkbox style='left: 10px; top: 10px'>\
    <input type=checkbox checked style='left: 40px; top: 10px'>\
    <input type=radio style='left: 70px; top: 10px'>\
    <input type=radio checked style='left: 100px; top: 10px'>\
    <input type=checkbox disabled style='left: 130px; top: 10px'>\
    <input type=checkbox disabled checked style='left: 160px; top: 10px'>\
    <input type=radio disabled checked style='left: 190px; top: 10px'>\
    <input type=range style='left: 10px; top: 40px'>\
    <input type=range value=25 style='left: 10px; top: 70px'>\
    <input type=range value=0 disabled style='left: 10px; top: 100px'>";

const ACCENT: [u8; 4] = [0, 117, 255, 255];
const EDGE: [u8; 4] = [118, 118, 118, 255];
const WHITE: [u8; 4] = [255, 255, 255, 255];

/// The 13 x 13 widget square of the control at (`x`, 10)
fn square(x: f64) -> Rect {
    Rect::new(x, 10.0, x + 13.0, 23.0)
}

#[test]
fn checkboxes_are_drawn_as_chrome_draws_them() {
    let marks = marks(PAGE, None);

    let unchecked = within(&marks, square(10.0));
    assert_eq!(unchecked.len(), 2, "a face and an edge: {unchecked:?}");
    assert_fill(
        unchecked[0],
        Rect::new(11.0, 11.0, 22.0, 22.0),
        WHITE,
        "unchecked face",
    );
    assert_stroke(
        unchecked[1],
        Rect::new(10.5, 10.5, 22.5, 22.5),
        1.0,
        EDGE,
        "unchecked edge",
    );

    let checked = within(&marks, square(40.0));
    assert_eq!(checked.len(), 2, "the accent box and the tick: {checked:?}");
    assert_fill(checked[0], square(40.0), ACCENT, "checked box, no edge");
    // the tick: from (0.2, 0.5) of the box down to (0.4, 0.7) and up to (0.8, 0.2)
    let tick = Rect::new(40.0 + 2.6, 10.0 + 2.6, 40.0 + 10.4, 10.0 + 9.1);
    assert_stroke(checked[1], tick, 0.16 * 13.0, WHITE, "tick");
    let style = checked[1].stroke.as_ref().unwrap();
    assert_eq!(
        (style.start_cap, style.end_cap, style.join),
        (Cap::Butt, Cap::Butt, Join::Miter)
    );

    let disabled = within(&marks, square(130.0));
    assert_eq!(disabled[0].rgba, [245, 245, 245, 174], "disabled face");
    assert_eq!(disabled[1].rgba, [196, 196, 196, 198], "disabled edge");
    let disabled_checked = within(&marks, square(160.0));
    assert_eq!(
        disabled_checked[0].rgba,
        [196, 196, 196, 198],
        "disabled checked box"
    );
    assert_eq!(
        disabled_checked[1].rgba,
        [235, 235, 235, 232],
        "disabled tick"
    );
}

#[test]
fn radio_buttons_are_drawn_as_chrome_draws_them() {
    let marks = marks(PAGE, None);
    let ring = |x: f64| Rect::new(x + 0.5, 10.5, x + 12.5, 22.5);

    let unchecked = within(&marks, square(70.0));
    assert_eq!(unchecked.len(), 2, "a face and an edge: {unchecked:?}");
    assert_fill(unchecked[0], ring(70.0), WHITE, "unchecked face");
    assert_stroke(unchecked[1], ring(70.0), 1.0, EDGE, "unchecked edge");

    let checked = within(&marks, square(100.0));
    assert_eq!(checked.len(), 3, "face, accent edge and dot: {checked:?}");
    assert_fill(checked[0], ring(100.0), WHITE, "checked face");
    assert_stroke(checked[1], ring(100.0), 1.0, ACCENT, "checked edge");
    let dot = Rect::new(100.0 + 2.6, 10.0 + 2.6, 100.0 + 10.4, 10.0 + 10.4);
    assert_fill(checked[2], dot, ACCENT, "dot 0.6 of the button across");

    let disabled = within(&marks, square(190.0));
    let colours: Vec<_> = disabled.iter().map(|m| m.rgba).collect();
    let (face, edge) = ([245, 245, 245, 174], [196, 196, 196, 198]);
    assert_eq!(colours, [face, edge, edge], "disabled face, edge and dot");
}

#[test]
fn range_inputs_are_drawn_as_chrome_draws_them() {
    let marks = marks(PAGE, None);
    // a 129 x 16 range at (10, top): an 8px track 1px in from each side, filled in the accent up to
    // the thumb's centre, a half-transparent edge over it, and a 15px thumb whose 16px box moves
    // over 113px in whole CSS pixels (value 50 puts it at 56.5, drawn at 57)
    let range = |top: f64| Rect::new(10.0, top, 139.0, top + 16.0);
    let track = |top: f64| Rect::new(11.0, top + 4.0, 138.0, top + 12.0);
    let outline = |top: f64| track(top).inflate(-0.5, -0.5);
    let thumb = |x: f64, top: f64| Rect::new(x - 7.5, top + 0.5, x + 7.5, top + 15.5);

    let half = within(&marks, range(40.0));
    assert_eq!(half.len(), 4, "track, value, edge, thumb: {half:?}");
    assert_fill(half[0], track(40.0), [239, 239, 239, 255], "track");
    assert_fill(
        half[1],
        Rect::new(11.0, 44.0, 75.0, 52.0),
        ACCENT,
        "value up to the thumb",
    );
    assert_stroke(
        half[2],
        outline(40.0),
        1.0,
        [118, 118, 118, 128],
        "track edge",
    );
    assert_fill(half[3], thumb(75.0, 40.0), ACCENT, "thumb at 10 + 8 + 57");

    let quarter = within(&marks, range(70.0));
    assert_fill(
        quarter[3],
        thumb(46.0, 70.0),
        ACCENT,
        "28.25px rounds to 28",
    );

    let disabled = within(&marks, range(100.0));
    let colours: Vec<_> = disabled.iter().map(|m| m.rgba).collect();
    let (track, edge, thumb_colour) = (
        [239, 239, 239, 77],
        [118, 118, 118, 77],
        [203, 203, 203, 255],
    );
    assert_eq!(
        colours,
        [track, thumb_colour, edge, thumb_colour],
        "disabled greys; at 0 the value part ends under the thumb"
    );
    assert_fill(
        disabled[1],
        Rect::new(11.0, 104.0, 18.0, 112.0),
        thumb_colour,
        "value part",
    );
    assert_fill(
        disabled[3],
        thumb(18.0, 100.0),
        thumb_colour,
        "disabled thumb at the start",
    );
}

#[test]
fn controls_follow_the_host_accent_with_a_tick_that_contrasts() {
    let checkbox = "<style>body { margin: 0 } input { position: absolute; margin: 0 }</style>\
        <input type=checkbox checked style='left: 10px; top: 10px'>";
    // Chrome draws a white tick when it has 3:1 contrast with the accent, and #3b3b3b otherwise:
    // grey 145 still takes a white one, grey 150 a dark one
    for (accent, tick) in [
        ([255, 255, 0], [59, 59, 59, 255]),
        ([150, 150, 150], [59, 59, 59, 255]),
        ([145, 145, 145], WHITE),
        ([0, 0, 128], WHITE),
    ] {
        let marks = marks(checkbox, Some(accent));
        let drawn = within(&marks, square(10.0));
        let [r, g, b] = accent;
        assert_eq!(drawn[0].rgba, [r, g, b, 255], "box in the host accent");
        assert_eq!(drawn[1].rgba, tick, "tick on {accent:?}");
    }
}
