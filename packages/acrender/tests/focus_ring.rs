//! acrender: `outline-style: auto` draws a focus ring, as Blink's `PaintFocusRing`: a ring two
//! thirds of 3px wide (in whole device pixels) centred on the border box grown by
//! `outline-offset` (a pixel less inside a border at least that wide), in the outline colour, over
//! a ring of the same width a pixel further out in white (rgb(16, 16, 16) in a dark colour scheme),
//! on blocks and on each line's piece of an inline element. acrender drew nothing for it.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

/// A stroke of the page: its colour, its width and the bounds of its centre line, on the page
/// (device px)
#[derive(Debug, PartialEq)]
struct Ring {
    rgb: [u8; 3],
    width: f64,
    centre: [f64; 4],
    /// How many closed rings it is
    contours: usize,
}

fn rings(html: &str, scale: f32) -> Vec<Ring> {
    let mut doc = support::load(html, support::config(400, 300, scale, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, scale as f64, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Stroke(s) => {
                let Paint::Solid(color) = &s.brush else {
                    return None;
                };
                let c = color.to_rgba8();
                let Rect { x0, y0, x1, y1 } =
                    s.transform.transform_rect_bbox(s.shape.bounding_box());
                Some(Ring {
                    rgb: [c.r, c.g, c.b],
                    width: s.style.width,
                    centre: [x0, y0, x1, y1].map(|v| (v * 100.0).round() / 100.0),
                    contours: s
                        .shape
                        .elements()
                        .iter()
                        .filter(|e| matches!(e, kurbo::PathEl::MoveTo(_)))
                        .count(),
                })
            }
            _ => None,
        })
        .collect()
}

/// The white ring then the coloured one around `[x0, y0, x1, y1]` grown by `by` (device px), at
/// `scale`
fn pair(
    rgb: [u8; 3],
    outer: [u8; 3],
    [x0, y0, x1, y1]: [f64; 4],
    by: f64,
    scale: f64,
) -> [Ring; 2] {
    let grown = |by: f64| [x0 - by, y0 - by, x1 + by, y1 + by];
    [
        Ring {
            rgb: outer,
            width: 2.0 * scale,
            centre: grown(by + scale),
            contours: 1,
        },
        Ring {
            rgb,
            width: 2.0 * scale,
            centre: grown(by),
            contours: 1,
        },
    ]
}

const WHITE: [u8; 3] = [255, 255, 255];
const RED: [u8; 3] = [255, 0, 0];

/// Chrome 159 (headless) around 40 x 20 boxes at 20, 20: at scale 1 a ring on pixels 19 and 20 of
/// the edge, in the text colour when the outline has none (green text, a green ring), the same
/// with `outline-width: 5px`, on the 2px border's two pixels (a pixel in), 2px out for
/// `outline-offset: 2.7px`, 5px in for -5px; with `color-scheme: dark` a rgb(16, 16, 16) pixel
/// outside the ring (macOS Chrome; elsewhere Blink rings in white on a dark scheme). At scale 2 each is twice as wide and far: 4 device px on 38 to 41, the
/// border's ring on 200 to 203 of a box at 200, 5px out for 2.7px (2 x 2.7, whole)
#[test]
fn a_box_with_an_auto_outline_draws_a_focus_ring() {
    let boxes = [
        "color: rgb(0, 128, 0)",
        "outline-color: rgb(255, 0, 0); outline-width: 5px",
        "outline-color: rgb(255, 0, 0); border: 2px solid rgb(0, 0, 255)",
        "outline-color: rgb(255, 0, 0); outline-offset: 2.7px",
        "outline-color: rgb(255, 0, 0); outline-offset: -5px",
        "outline-color: rgb(255, 0, 0); color-scheme: dark",
    ];
    for scale in [1.0, 2.0] {
        for (i, css) in boxes.iter().enumerate() {
            let html = format!(
                "<style>body {{ margin: 0 }} div {{ position: absolute; left: 20px; top: 20px; \
                 width: 40px; height: 20px; outline: auto }}</style><div style='{css}'></div>"
            );
            let s = scale as f64;
            let edge = |w: f64| [20.0 * s, 20.0 * s, (60.0 + w) * s, (40.0 + w) * s];
            let want: [Ring; 2] = match i {
                0 => pair([0, 128, 0], WHITE, edge(0.0), 0.0, s),
                1 => pair(RED, WHITE, edge(0.0), 0.0, s),
                2 => pair(RED, WHITE, edge(4.0), -s, s),
                3 => pair(RED, WHITE, edge(0.0), (2.7 * s).trunc(), s),
                4 => pair(RED, WHITE, edge(0.0), -5.0 * s, s),
                _ => pair(RED, [16, 16, 16], edge(0.0), 0.0, s),
            };
            // (the blue border is stroked too)
            let got: Vec<Ring> = rings(&html, scale)
                .into_iter()
                .filter(|ring| ring.rgb != [0, 0, 255])
                .collect();
            assert_eq!(got, want, "{css} at {scale}x");
        }
    }
}

/// Chrome 159 (headless, Go Mono 16px, scale 1) rings a span wrapped over two lines round both its
/// pieces: at `line-height: 30px` the pieces (18px tall) are apart and each is ringed whole,
/// closed at the break too; at 16px, 18px and `normal` they touch, and one ring goes round both,
/// stepping down the left from the first line's start to the second's. acrender drew nothing;
/// a ring per piece would cross between the lines
#[test]
fn the_pieces_of_an_inline_element_with_an_auto_outline_are_ringed_together() {
    let html = |line_height: &str| {
        format!(
            "<style>body {{ margin: 20px; font: 16px/{line_height} monospace }}</style>\
             <div style='width: 120px'>aa <span style='outline: auto; outline-color: rgb(255, 0, 0)'>\
             bbbb cccc dddd</span></div>"
        )
    };
    for (line_height, contours) in [("30px", 2), ("16px", 1)] {
        let rings = rings(&html(line_height), 1.0);
        let red: Vec<&Ring> = rings.iter().filter(|r| r.rgb == RED).collect();
        let white: Vec<&Ring> = rings.iter().filter(|r| r.rgb == WHITE).collect();
        assert_eq!((red.len(), white.len()), (1, 1), "{line_height}: {rings:?}");
        let (ring, outer) = (red[0], white[0]);
        assert_eq!(
            (ring.width, ring.contours, outer.contours),
            (2.0, contours, contours),
            "{line_height}: {rings:?}"
        );
        let [x0, y0, x1, y1] = ring.centre;
        assert!(
            [x0, y0, x1, y1].iter().all(|v| v.fract() == 0.0),
            "{line_height}: {rings:?}"
        );
        assert_eq!(
            outer.centre,
            [x0 - 1.0, y0 - 1.0, x1 + 1.0, y1 + 1.0],
            "{line_height}: {rings:?}"
        );
    }
}
