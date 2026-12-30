//! acrender: checkboxes, radio buttons and range inputs are drawn in Chrome 159's colours and
//! shapes (acdev#122). The expected values are the ones measured from Chrome's pixels: its default
//! accent #0075ff, the #767676 edge, the disabled greys, a 2px corner, a tick 0.16 of the box wide,
//! a dot 0.6 of the radio across, an 8px track and a 15px thumb that moves in whole device pixels.
//! Pages are 800 x 600 at device scale 1.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::traits::shell::ColorScheme;
use acdom::{BaseDocument, ElementState, local_name, qual_name};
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
    painted(html, accent).1
}

/// The resolved document of `html` (with the host accent `accent`) and the marks painted for it
fn painted(html: &str, accent: Option<[u8; 3]>) -> (BaseDocument, Vec<Mark>) {
    painted_in(html, accent, ColorScheme::Light)
}

/// [`painted`] in a page that prefers `scheme`
fn painted_in(
    html: &str,
    accent: Option<[u8; 3]>,
    scheme: ColorScheme,
) -> (BaseDocument, Vec<Mark>) {
    painted_at(html, accent, scheme, 1.0)
}

/// [`painted_in`] at device scale `scale`, the marks' bounds in CSS px
fn painted_at(
    html: &str,
    accent: Option<[u8; 3]>,
    scheme: ColorScheme,
    scale: f64,
) -> (BaseDocument, Vec<Mark>) {
    let (doc, scene) = scene_at(html, accent, scheme, scale);
    (doc, marks_in(&scene, scale))
}

/// The marks of a scene painted at device scale `scale`
fn marks_in(scene: &Scene, scale: f64) -> Vec<Mark> {
    let css = kurbo::Affine::scale(1.0 / scale);
    let rgba = |paint: &Paint| match paint {
        Paint::Solid(c) => c.components.map(|v| (v * 255.0).round() as u8),
        other => panic!("a control is painted in solid colours, not {other:?}"),
    };
    let mark = |command: &RenderCommand| match command {
        RenderCommand::Fill(f) => Some(Mark {
            stroke: None,
            bounds: (css * f.transform).transform_rect_bbox(f.shape.bounding_box()),
            rgba: rgba(&f.brush),
        }),
        RenderCommand::Stroke(s) => Some(Mark {
            stroke: Some(s.style.clone()),
            bounds: (css * s.transform).transform_rect_bbox(s.shape.bounding_box()),
            rgba: rgba(&s.brush),
        }),
        RenderCommand::BoxShadow(b) => Some(Mark {
            stroke: None,
            bounds: (css * b.transform).transform_rect_bbox(b.rect),
            rgba: b.brush.to_rgba8().to_u8_array(),
        }),
        _ => None,
    };
    scene.commands.iter().filter_map(mark).collect()
}

/// The resolved document of `html` and the scene painted for it
fn scene_of(html: &str, accent: Option<[u8; 3]>, scheme: ColorScheme) -> (BaseDocument, Scene) {
    scene_at(html, accent, scheme, 1.0)
}

/// [`scene_of`] at device scale `scale`
fn scene_at(
    html: &str,
    accent: Option<[u8; 3]>,
    scheme: ColorScheme,
    scale: f64,
) -> (BaseDocument, Scene) {
    let mut config = support::config(800, 600, scale as f32, None);
    let viewport = config.viewport.as_mut().unwrap();
    viewport.accent = accent;
    viewport.color_scheme = scheme;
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
        doc.set_range_fraction(id, fraction);
    }
    // (and which options are selected)
    for option in doc.query_selector_all("option[selected]").unwrap() {
        doc.change_state(option, |node| {
            let element = node.element_data_mut().unwrap();
            element.element_state.insert(ElementState::CHECKED);
        });
    }
    doc.resolve(0.0);
    let mut scene = Scene::new();
    let (width, height) = ((800.0 * scale) as u32, (600.0 * scale) as u32);
    acrender::paint_scene(&mut scene, &mut doc, scale, width, height, 0, 0);
    (doc, scene)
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
        Rect::new(10.5, 10.5, 22.5, 22.5),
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
    // over 113px in whole device pixels (value 50 puts it at 56.5, drawn at 57)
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

/// The border box of `#id` (CSS px)
fn box_of(doc: &BaseDocument, id: &str) -> Rect {
    let r = doc
        .get_client_bounding_rect(support::by_id(doc, id))
        .unwrap();
    Rect::new(r.x, r.y, r.x + r.width, r.y + r.height)
}

const RED: [u8; 4] = [255, 0, 0, 255];
const YELLOW: [u8; 4] = [255, 255, 0, 255];
const GREEN: [u8; 4] = [0, 128, 0, 255];

/// They used to be a pixel smaller where the pixels their edges round to are fewer
#[test]
fn a_checkbox_between_two_pixels_is_as_large_as_one_on_them() {
    let of = |tops: [f64; 2]| {
        let [a, b] = tops.map(|top| format!("top: {top}px"));
        let marks = marks(
            &format!(
                "<style>input {{ position: absolute; margin: 0; left: 5px; width: 13.4px; height: 9.6px }}</style>\
                 <input type=checkbox style='{a}'><input type=radio style='{b}'>"
            ),
            None,
        );
        marks.iter().map(|mark| mark.bounds).collect::<Vec<_>>()
    };
    for (between, on) in [(0.2, 0.0), (0.4, 0.0), (0.6, 1.0), (0.8, 1.0)] {
        assert_eq!(
            of([10.0 + between, 30.0 + between]),
            of([10.0 + on, 30.0 + on]),
            "{between}"
        );
    }
}

#[test]
fn native_checkboxes_and_radios_have_no_padding_or_border() {
    // Chrome 159: its theme resets a native checkbox's or radio button's padding and border, and
    // paints the widget, not the box's background or border; `appearance: none` keeps them all
    let (doc, marks) = painted(
        "<style>body { margin: 0 } input { position: absolute; margin: 0; top: 10px }</style>\
         <input id=a type=checkbox style='left: 10px; padding: 10px'>\
         <input id=b type=checkbox checked style='left: 40px; border: 5px solid red'>\
         <input id=c type=radio checked style='left: 70px; padding: 6px; border: 4px solid green; background: yellow'>\
         <input id=d type=checkbox checked style='left: 100px; width: 30px; height: 30px; padding: 5px; border: 3px solid red'>\
         <input id=e type=checkbox checked style='left: 150px; appearance: none; padding: 5px; border: 3px solid red; background: yellow'>",
        None,
    );
    for id in ["a", "b", "c"] {
        let r = box_of(&doc, id);
        assert_eq!((r.width(), r.height()), (13.0, 13.0), "#{id}");
    }
    assert_eq!(box_of(&doc, "d"), Rect::new(100.0, 10.0, 130.0, 40.0));
    assert_eq!(
        box_of(&doc, "e"),
        Rect::new(150.0, 10.0, 166.0, 26.0),
        "16x16: its own padding and border"
    );

    let native = within(&marks, Rect::new(0.0, 0.0, 140.0, 50.0));
    let page_colours = [RED, YELLOW, GREEN];
    assert!(
        native.iter().all(|m| !page_colours.contains(&m.rgba)),
        "no background or border: {native:?}"
    );
    assert_fill(
        native[0],
        Rect::new(10.5, 10.5, 22.5, 22.5),
        WHITE,
        "#a's face fills its box",
    );
    let d = within(&marks, box_of(&doc, "d"));
    assert_fill(d[0], box_of(&doc, "d"), ACCENT, "#d is all widget");

    let styled: Vec<_> = within(&marks, box_of(&doc, "e"))
        .iter()
        .map(|m| m.rgba)
        .collect();
    assert!(
        styled.contains(&YELLOW) && styled.contains(&RED),
        "#e draws its own boxes: {styled:?}"
    );
}

#[test]
fn a_range_track_spans_its_border_box_and_its_thumb_its_content_box() {
    // Chrome 159: a 165x32 box (padding 5px 20px 5px 10px, border 3px); the track is painted on the
    // whole box, 1px in from each side, the thumb moves in the content box (23..152 across), and
    // neither the background nor the border is painted
    let (doc, marks) = painted(
        "<style>body { margin: 0 } input { position: absolute; margin: 0; left: 10px; \
         padding: 5px 20px 5px 10px; border: 3px solid red; background: yellow }</style>\
         <input id=a type=range value=0 style='top: 10px'><input id=b type=range value=100 style='top: 50px'>",
        None,
    );
    let a = box_of(&doc, "a");
    assert_eq!(a, Rect::new(10.0, 10.0, 175.0, 42.0));
    let drawn = within(&marks, a);
    assert!(
        drawn.iter().all(|m| m.rgba != RED && m.rgba != YELLOW),
        "{drawn:?}"
    );
    assert_fill(
        drawn[0],
        Rect::new(11.0, 22.0, 174.0, 30.0),
        [239, 239, 239, 255],
        "track",
    );
    let thumb = |x: f64, y: f64| Rect::new(x - 7.5, y - 7.5, x + 7.5, y + 7.5);
    assert_fill(
        drawn[3],
        thumb(31.0, 26.0),
        ACCENT,
        "at 0: the content box's start + 8",
    );
    let b = within(&marks, box_of(&doc, "b"));
    assert_fill(
        b[3],
        thumb(144.0, 66.0),
        ACCENT,
        "at 100: the content box's end - 8",
    );
}

#[test]
fn a_native_control_keeps_its_shadows_and_outline_with_an_inset_shadow_over_the_widget() {
    // Chrome 159 paints the widget in the background phase: an outer shadow and an outline still
    // show round it, and an inset shadow is painted over it
    let marks = marks(
        "<style>body { margin: 0 } input { position: absolute; margin: 0; top: 10px }</style>\
         <input type=checkbox style='left: 10px; box-shadow: 0 0 0 4px red; outline: 2px solid green; outline-offset: 2px'>\
         <input type=checkbox style='left: 60px; width: 30px; height: 30px; box-shadow: inset 0 0 0 6px red'>",
        None,
    );
    let around = within(&marks, Rect::new(0.0, 0.0, 40.0, 40.0));
    let outside = |m: &&&Mark| !Rect::new(10.0, 10.0, 23.0, 23.0).contains_rect(m.bounds);
    assert!(
        around.iter().filter(outside).any(|m| m.rgba == RED),
        "outer shadow: {around:?}"
    );
    assert!(
        around.iter().filter(outside).any(|m| m.rgba == GREEN),
        "outline: {around:?}"
    );

    let inset = within(&marks, Rect::new(60.0, 10.0, 90.0, 40.0));
    let face = inset
        .iter()
        .position(|m| m.rgba == WHITE)
        .expect("the widget's face");
    let shadow = inset
        .iter()
        .rposition(|m| m.rgba == RED)
        .expect("the inset shadow");
    assert!(
        face < shadow,
        "the inset shadow is over the widget: {inset:?}"
    );
}

#[test]
fn controls_in_a_dark_color_scheme_take_chrome_s_dark_colours() {
    // Chrome 159 with `color-scheme: dark` (all opaque): accent #99c8ff with the dark tick, edge
    // #858585 on a #3b3b3b face, a #3b3b3b track; disabled: #626262 edge, #757575 fill, a #363636
    // track
    let page = |scheme: &str| {
        format!(
            "<style>body {{ margin: 0 }} input {{ position: absolute; margin: 0; top: 10px; \
             color-scheme: {scheme} }}</style>\
             <input type=checkbox style='left: 10px'><input type=checkbox checked style='left: 40px'>\
             <input type=radio checked style='left: 70px'><input type=checkbox disabled style='left: 100px'>\
             <input type=checkbox disabled checked style='left: 130px'>\
             <input type=range style='left: 160px'><input type=range disabled style='left: 300px'>"
        )
    };
    let rgb = |v: u8| [v, v, v, 255];
    let (face, edge, accent) = (rgb(59), rgb(133), [153, 200, 255, 255]);
    let dark = [
        (10.0, vec![face, edge]),
        (40.0, vec![accent, rgb(59)]),
        (70.0, vec![face, accent, accent]),
        (100.0, vec![face, rgb(98)]),
        (130.0, vec![rgb(117), rgb(59)]),
    ];
    let track = |marks: &[Mark], x: f64| -> Vec<[u8; 4]> {
        within(marks, Rect::new(x, 10.0, x + 129.0, 26.0))
            .iter()
            .map(|m| m.rgba)
            .collect()
    };
    for (scheme, prefers) in [
        ("dark", ColorScheme::Light),
        ("light dark", ColorScheme::Dark),
    ] {
        let (_, marks) = painted_in(&page(scheme), None, prefers);
        for (x, colours) in &dark {
            let drawn: Vec<_> = within(&marks, square(*x)).iter().map(|m| m.rgba).collect();
            assert_eq!(&drawn, colours, "{scheme} at {x}");
        }
        assert_eq!(
            track(&marks, 160.0),
            [face, accent, edge, accent],
            "{scheme}"
        );
        let (off, off_edge, off_thumb) = (rgb(54), rgb(98), rgb(117));
        assert_eq!(
            track(&marks, 300.0),
            [off, off_thumb, off_edge, off_thumb],
            "{scheme}"
        );
    }
    // `light dark` in a page that prefers light is light
    let (_, marks) = painted_in(&page("light dark"), None, ColorScheme::Light);
    let drawn: Vec<_> = within(&marks, square(40.0))
        .iter()
        .map(|m| m.rgba)
        .collect();
    assert_eq!(drawn, [ACCENT, WHITE]);
}

#[test]
fn fields_buttons_and_gauges_in_a_dark_color_scheme_take_chrome_s_dark_colours() {
    // Chrome 159 with `color-scheme: dark`: a button is ButtonFace #6b6b6b with a frame of the same
    // colour; a text field, select and textarea are Field #3b3b3b in a #858585
    // frame; a progress bar is the dark accent on a #3b3b3b track in a #858585 edge, a meter's
    // optimum value #74b374
    let page = "<style>body { margin: 0 } div { color-scheme: dark } \
        div > * { position: absolute; margin: 0; top: 10px }</style><div>\
        <button id=b style='left: 10px'>B</button><input id=t style='left: 60px; width: 40px'>\
        <select id=s style='left: 130px'><option>S</option></select>\
        <textarea id=a rows=1 cols=2 style='left: 190px'></textarea>\
        <progress value=0.5 style='left: 260px; width: 60px'></progress>\
        <meter value=0.5 style='left: 340px; width: 60px'></meter></div>";
    let (doc, marks) = painted(page, None);
    let rgb = |v: u8| [v, v, v, 255];
    let colours = |id: &str| -> Vec<[u8; 4]> {
        within(&marks, box_of(&doc, id))
            .iter()
            .map(|m| m.rgba)
            .collect()
    };
    let has = |id: &str, wanted: &[[u8; 4]]| {
        let got = colours(id);
        assert!(
            wanted.iter().all(|c| got.contains(c)),
            "#{id}: {got:?} lacks {wanted:?}"
        );
        let faces = within(&marks, box_of(&doc, id));
        let light = faces.iter().any(|m| m.stroke.is_none() && m.rgba == WHITE);
        assert!(
            !light,
            "#{id} keeps no light face (a select's arrow is white): {got:?}"
        );
    };
    has("b", &[rgb(107)]);
    has("t", &[rgb(59), rgb(133)]);
    has("s", &[rgb(59), rgb(133)]);
    has("a", &[rgb(59), rgb(133)]);
    let gauge = |x: f64| -> Vec<[u8; 4]> {
        within(&marks, Rect::new(x, 0.0, x + 60.0, 40.0))
            .iter()
            .map(|m| m.rgba)
            .collect()
    };
    assert_eq!(gauge(260.0), [rgb(59), [153, 200, 255, 255], rgb(133)]);
    assert_eq!(gauge(340.0), [rgb(59), [116, 179, 116, 255], rgb(133)]);
    // the dark frames are still the native ones: one 1px stroke round each field's border box
    let t = box_of(&doc, "t");
    let frame = marks.iter().find(|m| {
        m.stroke.is_some() && m.rgba == rgb(133) && near(m.bounds, t.inflate(-0.5, -0.5))
    });
    assert!(
        frame.is_some_and(|m| m.stroke.as_ref().unwrap().width == 1.0),
        "{marks:?}"
    );
}

#[test]
fn native_fields_and_buttons_are_drawn_as_chrome_s_theme_draws_them() {
    // Chrome 159's theme draws a native button, colour well, text field, drop-down box and
    // textarea as its border box less half a pixel, with 2px corners, filled with a face and
    // stroked with a 1px frame, nothing outside the frame's rounded corners (not the CSS background
    // and 2px inset or outset border). A page's own border colour or radius gives back the CSS boxes
    let page = "<style>body { margin: 0 } body > * { position: absolute; margin: 0; top: 10px }\
        </style><button id=b style='left: 10px'>B</button>\
        <input id=t style='left: 60px; width: 40px'>\
        <select id=s style='left: 130px'><option>S</option></select>\
        <textarea id=a rows=1 cols=2 style='left: 190px'></textarea>\
        <input id=c type=color style='left: 260px'>\
        <input id=red style='left: 330px; width: 40px; border-color: red'>\
        <button id=round style='left: 400px; border-radius: 4px'>B</button>";
    let (doc, marks) = painted(page, None);
    let rgb = |v: u8| [v, v, v, 255];
    for (id, face) in [
        ("b", rgb(239)),
        ("t", WHITE),
        ("s", WHITE),
        ("a", WHITE),
        ("c", rgb(239)),
    ] {
        // acrender: painted snapped to device pixels
        let area = box_of(&doc, id).round();
        let drawn = within(&marks, area);
        assert_fill(drawn[0], area.inflate(-0.5, -0.5), face, id);
        assert_stroke(drawn[1], area.inflate(-0.5, -0.5), 1.0, EDGE, id);
    }
    let red = within(&marks, box_of(&doc, "red"));
    assert!(
        red.iter().any(|m| m.rgba == [255, 0, 0, 255]) && !red.iter().any(|m| m.rgba == EDGE),
        "a page's border colour draws the CSS border: {red:?}"
    );
    let round = box_of(&doc, "round").round();
    // (which ends in the middle of its 2px border)
    assert_fill(
        within(&marks, round)[0],
        round.inflate(-1.0, -1.0),
        rgb(239),
        "a rounded button's CSS background",
    );
}

#[test]
fn a_page_s_background_or_border_with_the_ua_sheet_s_value_gives_back_the_css_boxes() {
    // css-ui-4 "appearance-disabling properties": declaring one is enough, whatever its value;
    // `revert`, and properties that are not on the list, keep the native look
    let controls = [
        ("<input type=color style='$'>", "background-size: auto"),
        ("<button style='$'>B</button>", "background-color: #efefef"),
        ("<input style='$'>", "border-top-style: inset"),
        ("<input type=search style='$'>", "border-image-slice: 100%"),
        (
            "<textarea style='$'></textarea>",
            "background-clip: border-box",
        ),
        (
            "<select style='$'><option>S</select>",
            "border-top-left-radius: 0",
        ),
    ];
    let is_native = |control: &str, style: &str| {
        let (_, scene) = scene_of(&control.replace('$', style), None, ColorScheme::Light);
        // (only the frame the theme strokes has round corners)
        scene.commands.iter().any(|command| {
            let RenderCommand::Stroke(stroke) = command else {
                return false;
            };
            let bounds = stroke.shape.bounding_box();
            stroke.style.width == 1.0 && stroke.shape.area().abs() < bounds.area() - 1.0
        })
    };
    for (control, style) in controls {
        assert!(is_native(control, ""), "{control}");
        assert!(!is_native(control, style), "{control} {style}");
        for kept in [
            "background: revert; border: revert",
            "background-repeat: repeat",
        ] {
            assert!(is_native(control, kept), "{control} {kept}");
        }
    }
}

/// The arrow of the first drop-down box of a page (its line's bounds), when there is one
fn arrow(html: &str) -> Rect {
    let lines = marks(html, None);
    let line = lines.iter().rfind(|mark| mark.stroke.is_some());
    line.expect("an arrow").bounds
}

#[test]
fn a_drop_down_box_s_arrow_is_chrome_s_whatever_the_font_and_the_padding() {
    // Chrome 159: 8 by 4 px, half of what the theme's room has left from the border in whole pixels, as
    // high up as the middle of the box, on the other side in right-to-left text; it grows with the zoom only
    let room = if cfg!(target_os = "macos") {
        11.0
    } else {
        15.0
    };
    let gap = |zoom: f64| ((room - 8.0) / 2.0 * zoom).ceil() / zoom;
    let css = "body { margin: 0 } select { display: block; margin: 0; box-sizing: border-box; \
               width: 100px; height: 40px; border: 5px solid; font-size: 13px }";
    let at = |style: &str| {
        arrow(&format!(
            "<style>{css}</style><select style='{style}'><option>S</select>"
        ))
    };
    let right_at = |zoom| Rect::new(87.0 - gap(zoom), 18.0, 95.0 - gap(zoom), 22.0);
    let right = right_at(1.0);
    for style in ["", "padding: 7px", "font-size: 30px"] {
        assert!(near(at(style), right), "{style} {:?}", at(style));
    }
    let left = Rect::new(5.0 + gap(1.0), 18.0, 13.0 + gap(1.0), 22.0);
    assert!(near(at("direction: rtl"), left));
    let zoomed = right_at(2.0).scale_from_origin(2.0);
    assert!(near(at("zoom: 2"), zoomed), "{:?}", at("zoom: 2"));
}

#[test]
fn a_drop_down_box_s_label_and_the_rows_of_a_list_box_are_aligned_as_text() {
    let place = |attributes: &str| {
        let page = format!(
            "<style>body {{ margin: 0 }} select {{ appearance: none; display: block; margin: 0; \
             padding: 0; border: 0; width: 200px }}</style>\
             <select {attributes}><option selected>abc</select>"
        );
        let (_, scene) = scene_of(&page, None, ColorScheme::Light);
        let mut runs = scene.commands.iter().filter_map(|command| match command {
            RenderCommand::GlyphRun(run) => {
                Some(run.transform.translation().x + f64::from(run.glyphs[0].x))
            }
            _ => None,
        });
        runs.next().expect("a label")
    };
    let right = place("style='text-align: right'");
    let width = 200.0 - right;
    assert!((15.0..60.0).contains(&width), "{width}");
    for (style, x) in [
        ("", 0.0),
        ("text-align: center", right / 2.0),
        ("text-align-last: end", right),
        ("text-indent: 10%", 20.0),
        ("direction: rtl", right),
        ("direction: rtl; text-align: left", 0.0),
        ("direction: rtl; text-indent: 20px", right - 20.0),
        ("text-align: center; width: 10px", 0.0),
        ("direction: rtl; width: 10px", 10.0 - width),
    ] {
        let at = place(&format!("style='{style}'"));
        assert!((at - x).abs() < 0.02, "{style}: {at}, not {x}");
    }
    // (an option of a list box is padded by 2px)
    for (style, x) in [
        ("", 2.0),
        ("text-align: center", right / 2.0),
        ("direction: rtl", right - 2.0),
    ] {
        let at = place(&format!("size=3 style='{style}'"));
        assert!((at - x).abs() < 0.02, "{style}: {at}, not {x}");
    }
}

#[test]
fn a_progress_bar_the_page_gave_a_background_shows_its_css_boxes() {
    let page =
        "<style>body { margin: 0 } * { width: 100px; height: 10px }</style><progress value=.5>";
    let (mut doc, native) = painted(page, None);
    let colours = |marks: &[Mark]| -> Vec<[u8; 4]> { marks.iter().map(|mark| mark.rgba).collect() };
    let native = colours(&native);
    assert!(native.contains(&ACCENT));
    let progress = doc.query_selector("progress").unwrap().unwrap();
    let mut painted_with = |style: &str| {
        doc.mutate()
            .set_attribute(progress, qual_name!("style"), style);
        doc.resolve(0.0);
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
        colours(&marks_in(&scene, 1.0))
    };
    let styled = [[128, 128, 128, 255], [0, 128, 0, 255]];
    assert_eq!(painted_with("background-color: transparent"), styled);
    assert_eq!(painted_with(""), native);
    assert_eq!(painted_with("border-top-width: 0"), styled);
    assert_eq!(painted_with("background: revert"), native);
}

#[test]
fn disabled_controls_take_chrome_s_disabled_colours() {
    // Chrome 159's disabled controls, measured over white and black: a button's face is
    // rgba(217,217,217,113) in a rgba(118,118,118,77) frame, a text field's or textarea's
    // rgba(245,245,245,174); in the dark scheme #363636 in #363636 and #3b3b3b in #626262. A
    // drop-down box draws a disabled field's face at 70% opacity
    let page = "<style>body { margin: 0 } div > * { position: absolute; margin: 0 }</style>\
        <div><button id=b disabled style='left: 10px; top: 10px'>B</button>\
        <input id=t disabled style='left: 60px; top: 10px; width: 40px'>\
        <textarea id=a disabled rows=1 cols=2 style='left: 130px; top: 10px'></textarea>\
        <select id=s disabled style='left: 200px; top: 10px'><option>S</option></select></div>\
        <div style='color-scheme: dark'>\
        <button id=db disabled style='left: 10px; top: 50px'>B</button>\
        <input id=dt disabled style='left: 60px; top: 50px; width: 40px'>\
        <select id=ds disabled style='left: 200px; top: 50px'><option>S</option></select></div>";
    let (doc, scene) = scene_of(page, None, ColorScheme::Light);
    let (_, marks) = painted(page, None);
    let frame = [118, 118, 118, 77];
    for (id, face, edge) in [
        ("b", [217, 217, 217, 113], frame),
        ("t", [245, 245, 245, 174], frame),
        ("a", [245, 245, 245, 174], frame),
        ("s", [245, 245, 245, 174], frame),
        ("db", [54, 54, 54, 255], [54, 54, 54, 255]),
        ("dt", [59, 59, 59, 255], [98, 98, 98, 255]),
        ("ds", [59, 59, 59, 255], [98, 98, 98, 255]),
    ] {
        // acrender: painted snapped to device pixels
        let area = box_of(&doc, id).round();
        let drawn = within(&marks, area);
        assert_fill(drawn[0], area.inflate(-0.5, -0.5), face, id);
        assert_stroke(drawn[1], area.inflate(-0.5, -0.5), 1.0, edge, id);
    }
    for id in ["s", "ds"] {
        let area = box_of(&doc, id).round();
        let faded = scene.commands.iter().any(|command| {
            matches!(command, RenderCommand::PushLayer(l)
                if (l.alpha - 0.7).abs() < 1e-6
                    && area.inflate(2.01, 2.01).contains_rect(l.transform.transform_rect_bbox(l.clip.bounding_box())))
        });
        assert!(faded, "#{id} is drawn at 70% opacity");
    }
}

#[test]
fn a_meter_s_bar_and_value_end_fall_on_whole_device_pixels() {
    // Chrome 159 rounds a meter's bar, half its content box high and centred, to whole device
    // pixels, half up (at scale 1 a 13px box's bar, 3.25px in and 6.5px high, is drawn 3px in and
    // 7px high; an 11px one's 5px high) and ends its value on one too: 1px in, plus 90% of the 59px
    // inside the edge, is 54px in, not 54.1 or the 54.9 of 90% of the whole bar. A progress bar
    // stays where it falls
    let page = "<style>body { margin: 0 } body > * { position: absolute; margin: 0; width: 61px }\
        </style><meter value=0.9 style='left: 10px; top: 10px; height: 13px'></meter>\
        <meter value=0.5 style='left: 10px; top: 40px; height: 11px'></meter>\
        <progress value=0.5 style='left: 100px; top: 10px; height: 13px'></progress>";
    let marks = marks(page, None);
    let at = |area: Rect| within(&marks, area);
    let meter = at(Rect::new(10.0, 10.0, 71.0, 23.0));
    let value = [16, 124, 16, 255];
    assert_fill(
        meter[0],
        Rect::new(10.0, 13.0, 71.0, 20.0),
        [239, 239, 239, 255],
        "track",
    );
    assert_fill(meter[1], Rect::new(10.0, 13.0, 64.0, 20.0), value, "value");
    let small = at(Rect::new(10.0, 40.0, 71.0, 51.0));
    assert_fill(
        small[0],
        Rect::new(10.0, 43.0, 71.0, 48.0),
        [239, 239, 239, 255],
        "track",
    );
    assert_fill(small[1], Rect::new(10.0, 43.0, 41.0, 48.0), value, "value");
    let progress = at(Rect::new(100.0, 10.0, 161.0, 23.0));
    assert_fill(
        progress[0],
        Rect::new(100.0, 13.25, 161.0, 19.75),
        [239, 239, 239, 255],
        "progress track",
    );
}

#[test]
fn a_range_thumb_and_a_meter_snap_to_device_pixels_at_scale_2() {
    // Chrome 159 at device scale 2: a quarter-way thumb box is 28.25px in, drawn 28.5px in (not 28),
    // its disc one device pixel (0.5px) narrower than the box, and the track one device pixel in from
    // each side; a 13px meter's bar, 3.25px in and 6.5px high, is drawn 3.5px in and 6.5px high
    let page = "<style>body { margin: 0 } body > * { position: absolute; margin: 0 }</style>\
        <input type=range value=25 style='left: 10px; top: 10px'>\
        <meter value=0.5 style='left: 10px; top: 40px; width: 61px; height: 13px'></meter>";
    let (_, marks) = painted_at(page, None, ColorScheme::Light, 2.0);
    let range = within(&marks, Rect::new(10.0, 10.0, 139.0, 26.0));
    let x = 10.0 + 28.5 + 8.0;
    let track = Rect::new(10.5, 14.0, 138.5, 22.0);
    assert_fill(range[0], track, [239, 239, 239, 255], "track");
    assert_fill(
        range[3],
        Rect::new(x - 7.75, 10.25, x + 7.75, 25.75),
        ACCENT,
        "thumb",
    );
    let meter = within(&marks, Rect::new(10.0, 40.0, 71.0, 53.0));
    assert_fill(
        meter[0],
        Rect::new(10.0, 43.5, 71.0, 50.0),
        [239, 239, 239, 255],
        "track",
    );
}

/// Fonts have no glyph for a tab, and the box for a missing one is not to be seen in text or a field
#[test]
fn tabs_draw_no_glyph() {
    let html = "<style>pre, textarea { font: 20px monospace }</style><pre>\ta\tb</pre><textarea>\ta\tb</textarea>";
    let (_, scene) = scene_of(html, None, ColorScheme::Light);
    let runs: Vec<_> = scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::GlyphRun(run) => Some(run.glyphs.iter().map(|glyph| glyph.id)),
            _ => None,
        })
        .collect();
    assert!(runs.len() >= 2);
    assert!(runs.into_iter().flatten().all(|id| id != 0));
}

#[test]
fn accent_color_colours_what_is_on_and_picks_a_scheme_it_is_seen_in() {
    const DARK: [u8; 4] = [59, 59, 59, 255];
    const TRACK: [u8; 4] = [239, 239, 239, 255];
    // the accent as it is drawn, the tick, the track beside it: of Chrome 159
    let cases = [
        ("light", "red", RED, WHITE, TRACK),
        ("light", "yellow", [255, 255, 0, 255], DARK, DARK),
        (
            "light",
            "rgb(0 128 0 / .5)",
            [128, 192, 128, 255],
            DARK,
            DARK,
        ),
        ("dark", "red", RED, WHITE, TRACK),
        ("dark", "yellow", [255, 255, 0, 255], DARK, DARK),
        ("dark", "rgb(0 128 0 / .5)", [9, 73, 9, 255], WHITE, TRACK),
    ];
    for (scheme, accent, drawn, tick, track) in cases {
        let marks = marks(
            &format!(
                "<style>body {{ margin: 0 }} body * {{ position: absolute; top: 10px; margin: 0; \
                 color-scheme: {scheme}; accent-color: {accent} }}</style>\
                 <input type=checkbox checked style='left: 10px'>\
                 <input type=checkbox style='left: 40px'>\
                 <progress value=0.5 style='left: 100px; width: 60px; height: 20px'></progress>\
                 <input type=checkbox checked disabled style='left: 200px'>"
            ),
            None,
        );
        let near = |a: [u8; 4], b: [u8; 4]| a.iter().zip(b).all(|(a, b)| a.abs_diff(b) <= 1);
        let of = |x| within(&marks, Rect::new(x - 1.0, 9.0, x + 62.0, 31.0));
        let on = within(&marks, square(10.0));
        assert!(near(on[0].rgba, drawn), "{scheme} {accent}: {:?}", on[0]);
        assert_eq!(on[1].rgba, tick, "{scheme} {accent}");
        let bar = of(100.0);
        assert_eq!(bar[0].rgba, track, "{scheme} {accent}");
        assert!(near(bar[1].rgba, drawn), "{scheme} {accent}: {:?}", bar[1]);
        let face = if scheme == "dark" { DARK } else { WHITE };
        let off = within(&marks, Rect::new(39.0, 9.0, 54.0, 24.0));
        assert_eq!(off[0].rgba, face, "one that is off keeps its scheme");
        let disabled = within(&marks, Rect::new(199.0, 9.0, 214.0, 24.0));
        assert!(!near(disabled[0].rgba, drawn), "{:?}", disabled[0]);
    }
}

#[test]
fn a_styled_slider_shows_the_boxes_of_its_parts() {
    let css = "body { margin: 0 } input { position: absolute; left: 10px; margin: 0; width: 100px } \
         ::-webkit-slider-thumb { width: 20px; height: 20px; background: red } \
         .own::-webkit-slider-thumb { appearance: none } \
         .bare { appearance: none } \
         .bare::-webkit-slider-runnable-track { height: 20px; background: yellow }";
    let (doc, marks) = painted(
        &format!(
            "<style>{css}</style>\
             <input class='own bare' id=a type=range value=25 style='top: 10px'>\
             <input class='own' id=b type=range value=25 style='top: 50px'>\
             <input class='own bare' id=c dir=rtl type=range value=25 style='top: 90px'>\
             <input class='bare' id=d type=range value=25 style='top: 130px'>"
        ),
        None,
    );
    let drawn = |id| within(&marks, box_of(&doc, id));
    let a = drawn("a");
    assert_eq!(a.len(), 3, "{a:?}");
    let track = Rect::new(10.0, 10.0, 110.0, 30.0);
    assert_fill(a[0], track, WHITE, "a field's background");
    assert_fill(a[1], track, YELLOW, "track");
    assert_fill(a[2], Rect::new(30.0, 10.0, 50.0, 30.0), RED, "thumb");
    let c = drawn("c");
    assert_fill(
        c[2],
        Rect::new(70.0, 90.0, 90.0, 110.0),
        RED,
        "from the right",
    );
    // a native slider has the thumb of the theme, as one whose thumb is native has
    let b = drawn("b");
    assert!(b.iter().all(|mark| mark.rgba != RED), "{b:?}");
    assert_eq!(b.last().unwrap().rgba, ACCENT);
    assert_eq!(b.last().unwrap().bounds.width(), 15.0);
    let d = drawn("d");
    assert_eq!(d.last().unwrap().rgba, ACCENT);
    assert!(d.iter().all(|mark| mark.rgba != RED), "{d:?}");
}

#[test]
fn styled_progress_bars_and_meters_show_the_boxes_of_their_parts() {
    let (_, marks) = painted(
        "<style>body { margin: 0 } body * { position: absolute; left: 0; width: 100px; height: 10px; \
         appearance: none; background: none } \
         ::-webkit-progress-bar, ::-webkit-meter-bar { background: yellow } \
         ::-webkit-progress-value, ::-webkit-meter-optimum-value { background: red }</style>\
         <progress value=.3 style='top: 0'></progress><meter value=.4 style='top: 20px'></meter>\
         <progress value=.3 dir=rtl style='top: 40px'></progress>",
        None,
    );
    // (the bar of a meter is half as high as the meter)
    let bars = [
        (Rect::new(0.0, 0.0, 30.0, 10.0), 0.0),
        (Rect::new(0.0, 23.0, 40.0, 28.0), 20.0),
        (Rect::new(70.0, 40.0, 100.0, 50.0), 40.0),
    ];
    for (value, y) in bars {
        let drawn = within(&marks, Rect::new(0.0, y, 100.0, y + 10.0));
        assert_eq!(drawn.len(), 2, "{drawn:?}");
        assert_eq!(drawn[0].rgba, YELLOW);
        assert_fill(drawn[1], value, RED, "value");
    }
}

#[test]
fn native_gauges_fill_from_the_right_in_right_to_left_text() {
    let (_, marks) = painted(
        "<style>body { margin: 0 } body * { position: absolute; left: 0; width: 102px; height: 20px }\
         </style><progress dir=rtl value=.25 style='top: 0'></progress>\
         <meter dir=rtl value=.25 style='top: 40px'></meter>",
        None,
    );
    let row = |y: f64| within(&marks, Rect::new(0.0, y, 102.0, y + 20.0));
    assert_eq!(row(0.0)[1].bounds, Rect::new(76.5, 5.0, 102.0, 15.0));
    assert_eq!(row(40.0)[1].bounds, Rect::new(76.0, 45.0, 102.0, 55.0));
}

#[test]
fn a_page_cannot_turn_or_hide_the_placeholder_of_a_field() {
    let html = "<style>::placeholder { direction: rtl; display: none; writing-mode: vertical-rl; \
                text-orientation: upright; text-overflow: ellipsis; line-height: 50px; \
                color: rgb(1, 2, 3) }</style>\
                <input id=a placeholder=x><textarea id=b placeholder=x></textarea>";
    let mut doc = support::load(html, support::config(800, 600, 1.0, None));
    doc.resolve(0.0);
    let of = |id: &str| {
        let id = doc.query_selector(id).unwrap().unwrap();
        let style = doc.placeholder_style(id).unwrap();
        let g = &style.groups;
        let turned = format!("{:?} {:?}", g.direction(), g.writing_mode());
        let shown = format!("{:?} {:?}", g.text_orientation(), g.display());
        [turned, shown, format!("{:?}", g.line_height())]
    };
    let kept = [
        "Ltr HorizontalTb",
        "Mixed Pair { outside: Block, inside: Flow, list_item: false }",
    ];
    let (field, area) = (of("#a"), of("#b"));
    assert_eq!(field[..2], kept);
    assert_eq!(area[..2], kept);
    assert_eq!(field[2], "Normal");
    assert_ne!(area[2], "Normal");
}

#[test]
fn scroll_buttons_look_like_buttons_until_the_page_gives_them_a_box() {
    let looks = |css: &str, content: &str| -> Vec<(bool, i64, [u8; 4])> {
        let html = format!(
            "<!doctype html><style>body {{ margin: 0 }} button, #s::scroll-button(*) {{ width: 60px; height: 20px; padding: 0; {css} }}
            #s {{ height: 50px; overflow: auto }} #s div {{ height: 200px }}</style>{content}"
        );
        let mut marks: Vec<_> = marks(&html, None)
            .iter()
            .filter(|mark| (15.0..=22.0).contains(&mark.bounds.height()))
            .map(|mark| {
                let height = (mark.bounds.height() * 10.0).round() as i64;
                (mark.stroke.is_some(), height, mark.rgba)
            })
            .collect();
        marks.sort();
        marks
    };
    // at the start only the one down scrolls
    let parts = "<style>#s::scroll-button(up), #s::scroll-button(down) { content: '' }</style><div id=s><div></div></div>";
    let buttons = "<button disabled></button><button></button>";
    for css in ["", "background: lime", "border: 1px solid red"] {
        let drawn = looks(css, parts);
        assert!(!drawn.is_empty(), "{css}");
        assert_eq!(drawn, looks(css, buttons), "{css}");
    }
}
