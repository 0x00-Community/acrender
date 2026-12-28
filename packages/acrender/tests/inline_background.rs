mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape as _};

/// The bounds (device px) of the fills of `rgb` in the scene of `html`, in scene order
fn fills(html: &str, rgb: [u8; 3]) -> Vec<Rect> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(f) => match &f.brush {
                Paint::Solid(color) => {
                    let c = color.to_rgba8();
                    ([c.r, c.g, c.b] == rgb).then(|| (f.transform * f.shape.clone()).bounding_box())
                }
                _ => None,
            },
            _ => None,
        })
        .collect()
}

/// The stretches of x the rects cover, merged where they touch (within half a pixel)
fn covered(rects: &[Rect]) -> Vec<(f64, f64)> {
    let mut spans: Vec<(f64, f64)> = rects.iter().map(|r| (r.x0, r.x1)).collect();
    spans.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut merged: Vec<(f64, f64)> = Vec::new();
    for (x0, x1) in spans {
        match merged.last_mut() {
            Some(last) if x0 <= last.1 + 0.5 => last.1 = last.1.max(x1),
            _ => merged.push((x0, x1)),
        }
    }
    merged
}

const RED: [u8; 3] = [255, 0, 0];

/// Chrome 159 paints an inline element's background across the whole of its piece of a line,
/// under the elements in it too, and grown by its vertical padding: `aa<b>bb</b>cc` in a span
/// with a background is red from its first glyph to its last (pixel row 12 of the page in Go
/// Mono: red from x 0 to 57, none missing), and with `padding: 4px 0` 4px taller above and below
/// (bounding rect 26px tall, not 18). acrender filled the background under the span's own runs
/// only, leaving it out under the `b`, and without the padding, when the span had no inline
/// edges (no horizontal padding, margin, border or rounded corners)
#[test]
fn an_inline_background_covers_the_elements_in_it_and_its_vertical_padding() {
    let page = |style: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }} p {{ margin: 10px 0 }}</style>\
             <p><span style='background: rgb(255, 0, 0); {style}'>aa<b>bb</b>cc</span></p>"
        )
    };
    let plain = fills(&page(""), RED);
    let across = covered(&plain);
    assert_eq!(across.len(), 1, "no gap under the b: {plain:?}");
    let padded = fills(&page("padding: 4px 0"), RED);
    let top = |rects: &[Rect]| rects.iter().map(|r| r.y0).fold(f64::INFINITY, f64::min);
    let bottom = |rects: &[Rect]| rects.iter().map(|r| r.y1).fold(f64::NEG_INFINITY, f64::max);
    assert!(
        (top(&plain) - top(&padded) - 4.0).abs() < 0.6
            && (bottom(&padded) - bottom(&plain) - 4.0).abs() < 0.6,
        "4px more above and below: {plain:?} {padded:?}"
    );
    assert_eq!(covered(&padded), across, "{padded:?}");
}

/// Chrome 159 paints a positioned span's background under the positioned spans in it too, where
/// their text would be without their offsets (pixel at x 150, y 25 of the same page as the
/// stacking test of `inline_relative`: red over the moved span's yellow); acrender left it out
/// there
#[test]
fn a_positioned_span_background_covers_the_positioned_spans_in_it() {
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif } \
         #o { position: relative; background: rgb(255, 0, 0) } \
         #n { position: relative; top: 10px; background: rgb(255, 255, 0) }</style>\
         <div>lead <span id=o>outer <span id=n>neg</span> end</span> tail</div>";
    let red = fills(html, RED);
    assert_eq!(
        covered(&red).len(),
        1,
        "no gap under the moved span: {red:?}"
    );
}

/// Chrome 159 paints a positioned span's background under a positioned span in it on a line the
/// outer span has nothing else on; acrender's layer of the outer span skipped that line
#[test]
fn a_positioned_span_background_follows_a_positioned_span_in_it_to_its_line() {
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif } div { width: 60px } \
         #o { position: relative; background: rgb(255, 0, 0) } \
         #n { position: relative; top: 10px }</style>\
         <div><span id=o>aaaa <span id=n>bbbb</span></span></div>";
    let red = fills(html, RED);
    let first = red.iter().map(|r| r.y0).fold(f64::INFINITY, f64::min);
    assert!(
        red.iter().any(|r| r.y0 >= first + 19.0),
        "red on the second line too: {red:?}"
    );
}

/// The background of an inline element is under the images and inline blocks in it too, whether or
/// not there is text beside them (Chrome 159); acrender drew it under text only
#[test]
fn an_inline_background_is_under_the_boxes_in_it() {
    let page = |content: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }} \
             b {{ display: inline-block; width: 50px; height: 30px; vertical-align: middle }} \
             i {{ position: absolute; width: 80px; height: 5px }} u {{ background: rgb(255, 0, 0) }}\
             </style><div>{content}</div>"
        )
    };
    let text = fills(&page("<u>x</u>"), RED);
    let [text] = &text[..] else {
        panic!("{text:?}");
    };
    for (content, width) in [
        ("<u><b></b></u>", 50.0),
        ("<u><b></b><i></i></u>", 50.0),
        ("<u><b></b>x</u>", 50.0 + text.width()),
        ("<u>x<b></b></u>", 50.0 + text.width()),
        ("<u><s><b></b></s></u>", 50.0),
    ] {
        let red = fills(&page(content), RED);
        assert_eq!(covered(&red), [(0.0, width)], "{content}: {red:?}");
        // as tall as its text would be
        let tall = red
            .iter()
            .all(|r| (r.height() - text.height()).abs() < 0.01);
        assert!(tall, "{content}: {red:?}");
    }
}

/// The first glyph run's baseline (device px) in the scene of `html`
fn baseline(html: &str) -> f64 {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene
        .commands
        .iter()
        .find_map(|command| match command {
            RenderCommand::GlyphRun(g) => {
                let glyph = g.glyphs.first()?;
                Some((g.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64)).y)
            }
            _ => None,
        })
        .unwrap()
}

/// Chrome 159 paints an inline element's background as tall as its own content area (its first
/// available font's ascent and descent about its baseline, as its client rect is), not as tall as
/// what it holds: a span at 16px with a 32px `b` in it, with or without padding at its sides, and
/// one holding only that `b`, are all 18px tall in Go Mono, 15px above the baseline and 3 below, as a
/// span of 16px text alone does (their lines' baselines differ). acrender grew the background to
/// the 32px text
#[test]
fn an_inline_background_is_as_tall_as_its_own_font() {
    let page = |span: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }} p {{ line-height: 60px }} \
             b {{ font-size: 32px; font-weight: normal }}</style><p>{span}</p>"
        )
    };
    // (above the baseline, below it)
    let extent = |span: &str| {
        let html = page(span);
        let red = fills(&html, RED);
        let top = red.iter().map(|r| r.y0).fold(f64::INFINITY, f64::min);
        let bottom = red.iter().map(|r| r.y1).fold(f64::NEG_INFINITY, f64::max);
        let at = baseline(&html);
        (at - top, bottom - at)
    };
    let (above, below) = extent("<span style='background: rgb(255, 0, 0)'>aaaa</span>");
    for span in [
        "<span style='background: rgb(255, 0, 0)'>aa<b>aa</b>aa</span>",
        "<span style='background: rgb(255, 0, 0); padding: 0 4px'>aa<b>aa</b>aa</span>",
        "<span style='background: rgb(255, 0, 0)'><b>aa</b></span>",
    ] {
        let (a, b) = extent(span);
        assert!(
            (a - above).abs() < 0.6 && (b - below).abs() < 0.6,
            "{span}: {a} above the baseline and {b} below, not {above} and {below}"
        );
    }
}

/// A box at the top or the bottom of its line tells nothing of the baseline of the element round it:
/// with nothing else on the line the element's background is where it is with text there. It was as
/// far up as if the box stood on the baseline
#[test]
fn a_box_at_the_top_of_a_line_does_not_move_the_background() {
    let background = |align: &str, text: &str| {
        let html = format!(
            "<style>body {{ margin: 0; font: 16px/40px sans-serif }} i {{ display: inline-block; \
             width: 9px; height: 1px; vertical-align: {align} }}</style>\
             <p><span style='background: rgb(255, 0, 0)'><i></i></span>{text}</p>"
        );
        let red = fills(&html, RED);
        assert_eq!(red.len(), 1, "{align}");
        (red[0].y0, red[0].y1)
    };
    let expected = background("baseline", "a");
    for align in ["top", "bottom", "middle", "baseline"] {
        for text in ["", "a"] {
            assert_eq!(background(align, text), expected, "{align} {text}");
        }
    }
}

/// The scene of `html`
fn scene(html: &str) -> Vec<RenderCommand> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene.commands
}

fn solid(paint: &Paint, rgb: [u8; 3]) -> bool {
    match paint {
        Paint::Solid(c) => {
            let c = c.to_rgba8();
            [c.r, c.g, c.b] == rgb
        }
        _ => false,
    }
}

/// Chrome 159 draws an inline element's outset box shadow under its background, on each piece of
/// the lines: `box-shadow: 0 0 0 4px` red around a yellow span at y 35..53, x 20..96 is red at y
/// 31..57, x 16..100. acrender drew no box shadow on an inline element
#[test]
fn an_inline_box_shadow_is_drawn_under_its_background() {
    let list = scene(
        "<style>body { margin: 0; padding: 35px 20px; font: 16px/20px monospace }</style>\
         <div><span style='box-shadow: 0 0 0 4px rgb(255, 0, 0); \
         background: rgb(255, 255, 0)'>MMMMMMMM</span></div>",
    );
    let at = |rgb| {
        list.iter()
            .enumerate()
            .find_map(|(i, c)| match c {
                RenderCommand::Fill(f) if solid(&f.brush, rgb) => {
                    Some((i, (f.transform * f.shape.clone()).bounding_box()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("no fill of {rgb:?}: {list:?}"))
    };
    let ((red, shadow), (yellow, background)) = (at([255, 0, 0]), at([255, 255, 0]));
    assert!(
        red < yellow,
        "the shadow {red} is under the background {yellow}"
    );
    assert_eq!(shadow, background.inflate(4.0, 4.0));
}

/// Chrome 159 draws an inline element's outline in the outline phase, over the inline content of
/// the blocks after it: a 6px red outline of a span is whole over the green text of the next
/// block pulled up over it (its 1296 pixels are all red). acrender drew no outline on an inline
/// element
#[test]
fn an_inline_outline_is_drawn_over_later_inline_content() {
    let list = scene(
        "<style>body { margin: 0; padding: 35px 20px; font: 16px/20px monospace }\
         .over { margin-top: -14px; height: 30px; color: rgb(0, 200, 0) }</style>\
         <div><span style='outline: 6px solid rgb(255, 0, 0)'>MMMMMMMM</span></div>\
         <div class=over>MMMM</div>",
    );
    let green = list
        .iter()
        .position(|c| matches!(c, RenderCommand::GlyphRun(g) if solid(&g.brush, [0, 200, 0])));
    let red = list.iter().enumerate().find_map(|(i, c)| match c {
        RenderCommand::Stroke(s) if solid(&s.brush, [255, 0, 0]) => {
            Some((i, (s.transform * s.shape.clone()).bounding_box()))
        }
        _ => None,
    });
    let (Some(green), Some((red, outline))) = (green, red) else {
        panic!("no green text or red outline: {list:?}");
    };
    assert!(
        green < red,
        "the outline {red} is over the text after it {green}"
    );
    let text = fills(
        "<style>body { margin: 0; padding: 35px 20px; font: 16px/20px monospace }</style>\
         <div><span style='background: rgb(0, 0, 255)'>MMMMMMMM</span></div>",
        [0, 0, 255],
    )[0];
    // the stroke's centre line, 3px out from the span's box
    assert_eq!(outline, text.inflate(3.0, 3.0));
}

/// Where the fills of `rgb` in `list` show: each one's bounds cut to the clips it is drawn in
fn shown(list: &[RenderCommand], rgb: [u8; 3]) -> Vec<Rect> {
    let mut clips: Vec<Rect> = vec![Rect::new(f64::MIN, f64::MIN, f64::MAX, f64::MAX)];
    let mut out = Vec::new();
    for command in list {
        match command {
            RenderCommand::PushLayer(l) => {
                let clip = (l.transform * l.clip.clone()).bounding_box();
                clips.push(clips.last().unwrap().intersect(clip));
            }
            RenderCommand::PushClipLayer(c) => {
                let clip = (c.transform * c.clip.clone()).bounding_box();
                clips.push(clips.last().unwrap().intersect(clip));
            }
            RenderCommand::PopLayer => {
                clips.pop();
            }
            RenderCommand::Fill(f) if solid(&f.brush, rgb) => {
                let at = clips
                    .last()
                    .unwrap()
                    .intersect((f.transform * f.shape.clone()).bounding_box());
                if at.width() > 0.0 && at.height() > 0.0 {
                    out.push(at);
                }
            }
            _ => {}
        }
    }
    out
}

/// Chrome 159 cuts an inline element's box shadow where the element wraps, as the whole box's
/// shadow sliced there (`box-decoration-break: slice`): none along the cut, and an offset shadow
/// running on to it. In a 200px column of Go Mono 16px/30px, a span without edges with
/// `box-shadow: 0 0 0 4px` after `aa ` is red at x 45..183 on line 1 (its background ends at
/// 183) and 20..158 on line 2 (it starts at 20); a span with `padding: 0 4px` and `6px 6px` is
/// red at x 55..187 then 20..164 (its box 49..187, then 20..158). acrender drew each piece's shadow
/// whole, around the cut sides too, and cut no piece of an element without edges at all
#[test]
fn an_inline_box_shadow_is_cut_where_the_element_wraps() {
    let page = |style: &str| {
        scene(&format!(
            "<style>body {{ margin: 0; padding: 35px 20px; font: 16px/20px monospace }} \
             div {{ width: 60px }}</style><div><span style='background: rgb(255, 255, 0); \
             {style}'>MMMM MMMM</span></div>"
        ))
    };
    let lines = |list: &[RenderCommand], rgb| {
        let mut lines: Vec<Rect> = Vec::new();
        for r in shown(list, rgb) {
            match lines.iter_mut().find(|l| (l.y0 - r.y0).abs() < 10.0) {
                Some(l) => *l = l.union(r),
                None => lines.push(r),
            }
        }
        lines.sort_by(|a, b| a.y0.total_cmp(&b.y0));
        lines
    };
    let spread = page("box-shadow: 0 0 0 4px rgb(255, 0, 0)");
    let (red, yellow) = (lines(&spread, RED), lines(&spread, [255, 255, 0]));
    assert_eq!(yellow.len(), 2, "the span is on two lines: {yellow:?}");
    let (a, b) = (yellow[0], yellow[1]);
    assert_eq!(
        red,
        vec![
            Rect::new(a.x0 - 4.0, a.y0 - 4.0, a.x1, a.y1 + 4.0),
            Rect::new(b.x0, b.y0 - 4.0, b.x1 + 4.0, b.y1 + 4.0),
        ],
        "a spread shadow is cut where the span wraps"
    );
    let offset = page("padding: 0 4px; box-shadow: 6px 6px rgb(255, 0, 0)");
    let (red, yellow) = (lines(&offset, RED), lines(&offset, [255, 255, 0]));
    assert_eq!(yellow.len(), 2, "the span is on two lines: {yellow:?}");
    let (a, b) = (yellow[0], yellow[1]);
    assert_eq!(
        red,
        vec![
            Rect::new(a.x0 + 6.0, a.y0 + 6.0, a.x1, a.y1 + 6.0),
            Rect::new(b.x0, b.y0 + 6.0, b.x1 + 6.0, b.y1 + 6.0),
        ],
        "an offset shadow runs on to the cut, and none comes out past it"
    );
}

/// Chrome 159 sizes an inline element's background on a line holding only a box raised or
/// lowered in it (`<sup>`, `vertical-align: 10px`) about the element's own baseline, the line's
/// when it is on its inline root's: as tall as on its other lines, as far from the line's
/// baseline (16px/30px Go Mono: rows y 51..68 with a `<sup>`, 176..193 with `10px`, 406..423
/// with `-8px` 30px text, 40 and 30px below the first line's piece for the last two). acrender
/// took the raised box's baseline, and the line box with a `<sup>` in a `<span>`
#[test]
fn an_inline_background_sits_about_its_own_baseline_over_a_raised_box() {
    let rows = [
        "<sup>cc</sup>",
        "<span style='vertical-align: 10px'>cc</span>",
        "<sub>cc</sub>",
        "<span style='vertical-align: -8px; font-size: 30px'>cc</span>",
        "<span><sup>cc</sup></span>",
    ];
    for (i, middle) in rows.iter().enumerate() {
        let html = format!(
            "<style>body {{ margin: 0; font: 16px/30px monospace }} \
             div {{ height: 120px; padding: 10px 20px 0; box-sizing: border-box }}</style>\
             <div id=r><span style='background: rgb(255, 255, 0)'>bbbb<br>{middle}<br>dddd</span></div>"
        );
        let pieces = fills(&html, [255, 255, 0]);
        assert_eq!(pieces.len(), 3, "{i}: {pieces:?}");
        assert_eq!(pieces[1].height(), pieces[0].height(), "{i}: {pieces:?}");
        let mut doc = support::load(&html, support::config(400, 300, 1.0, None));
        doc.resolve(0.0);
        let root = doc.get_node(support::by_id(&doc, "r")).unwrap();
        let text = root
            .element_data()
            .unwrap()
            .inline_layout_data
            .as_ref()
            .unwrap();
        let baseline = |line: usize| {
            10.0 + (text.block_offset + text.layout.get(line).unwrap().metrics().baseline) as f64
        };
        assert_eq!(
            pieces[1].y0 - baseline(1),
            pieces[0].y0 - baseline(0),
            "{i}: as far from its line's baseline as on the first line: {pieces:?}"
        );
        match i {
            1 => assert_eq!(pieces[1].y0 - pieces[0].y0, 40.0, "vertical-align: 10px"),
            3 => assert_eq!(pieces[1].y0 - pieces[0].y0, 30.0, "vertical-align: -8px"),
            _ => {}
        }
    }
}

/// An element in a line that is `display: contents` has no box to paint: neither its background nor
/// its outline or padding shows, and its text is in its own colour, as in Chrome 159
#[test]
fn an_element_without_a_box_paints_only_its_text() {
    let page = "<style>body { margin: 0; font: 16px/20px sans-serif }</style>\
         <p>a<span style='display: contents; background: rgb(255, 0, 0); padding: 4px; \
         outline: 2px solid rgb(255, 0, 0); color: rgb(0, 0, 255)'>b<b>c</b></span>d</p>";
    assert_eq!(fills(page, RED), []);
    let mut doc = support::load(page, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    let blue = |command: &&RenderCommand| match command {
        RenderCommand::GlyphRun(run) => {
            matches!(&run.brush, Paint::Solid(c) if c.to_rgba8().b == 255)
        }
        _ => false,
    };
    assert_eq!(scene.commands.iter().filter(blue).count(), 2);
}

/// Chrome 159 paints the background, borders and shadows of an inline on its pieces of lines: one
/// around a block, which has none, shows nothing of them beside or behind the block
#[test]
fn an_inline_around_a_block_paints_no_box() {
    let page = |inside: &str| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px sans-serif }}</style>\
             <a style='background: rgb(255, 0, 0); border-bottom: 2px solid rgb(255, 0, 0); \
             box-shadow: 0 3px rgb(255, 0, 0)'>{inside}</a>"
        )
    };
    let around = fills(&page("<div style='height: 20px; width: 50px'></div>"), RED);
    assert_eq!(around, []);
    assert!(!fills(&page("text"), RED).is_empty());
}

/// Chrome 159 gives an inline element that goes from right to left in a line from left to right the
/// left and right sides that its style says, each where that side of it is: on one line both, and of
/// one that wraps the right side on the first line, where it starts, and the left on the last. The
/// white space the first line ends with is no part of it
#[test]
fn an_inline_element_from_right_to_left_has_its_own_sides() {
    let page = |width: f64| {
        format!(
            "<style>body {{ margin: 0; font: 16px/20px monospace }} div {{ width: {width}px }} \
             bdo {{ background: rgb(255, 255, 0); border: solid; border-width: 0 5px 0 3px; \
             border-color: rgb(255, 0, 0) rgb(0, 0, 255) rgb(255, 0, 0) rgb(0, 128, 0); \
             padding: 0 14px 0 4px }}</style><div>a <bdo dir=rtl>MMMM MMMM</bdo></div>"
        )
    };
    let bounds = |html: &str, rgb| {
        let all = fills(html, rgb);
        let Some(first) = all.first().copied() else {
            panic!("nothing is filled with {rgb:?}");
        };
        all.iter().fold(first, |all, one| all.union(*one))
    };
    let (blue, green) = ([0, 0, 255], [0, 128, 0]);

    let one = page(380.0);
    let (left, right, back) = (
        bounds(&one, green),
        bounds(&one, blue),
        covered(&fills(&one, [255, 255, 0])),
    );
    assert_eq!(back.len(), 1, "one piece: {back:?}");
    let near = |a: f64, b: f64| (a - b).abs() <= 1.0;
    assert!(
        near(left.x0, back[0].0) && near(left.width(), 3.0),
        "the left side is on the left: {left:?} {back:?}"
    );
    assert!(
        near(right.x1, back[0].1) && near(right.width(), 5.0),
        "the right side is on the right: {right:?} {back:?}"
    );

    let two = page(100.0);
    let (left, right) = (bounds(&two, green), bounds(&two, blue));
    assert!(
        near(left.x0, 0.0) && left.y0 > right.y1 - 6.0,
        "the left side is on the second line only: {left:?} {right:?}"
    );
    assert!(
        near(right.width(), 5.0) && right.x0 > 30.0 && right.y1 < 26.0,
        "the right side is on the first line only: {right:?}"
    );
}

/// Chrome 159: an inline element with nothing in it but padding or a border is painted (a dot, a
/// badge), as high as its font and as wide as those are
#[test]
fn an_inline_with_nothing_but_padding_is_painted() {
    for (html, across) in [
        ("<i></i>", vec![(0.0, 10.0)]),
        (
            "<i></i><i style='margin-left: 20px'></i>",
            vec![(0.0, 10.0), (30.0, 40.0)],
        ),
        ("<i><b></b></i>", vec![(0.0, 10.0)]),
    ] {
        let found = fills(
            &format!(
                "<style>body {{ margin: 0; font: 16px/20px sans-serif }} \
                 i {{ background: rgb(255, 0, 0); padding: 0 5px }}</style>{html}"
            ),
            RED,
        );
        assert_eq!(covered(&found), across, "{html}");
        assert!(found.iter().all(|rect| rect.height() > 10.0), "{found:?}");
    }
}

/// Chrome 159: what a block splits an inline element into is painted as its pieces on lines are, with
/// each side where the element starts or ends, and nothing of it is beside the block
#[test]
fn the_parts_of_an_inline_around_a_block_are_painted() {
    let found = fills(
        "<style>body { margin: 0; font: 20px/30px sans-serif } \
         i { background: rgb(255, 0, 0); padding: 0 5px; border-radius: 4px } \
         img { width: 20px; height: 10px } div { height: 40px }</style>\
         <i><img><div></div><img><div></div><img></i>",
        RED,
    );
    let places: Vec<_> = (found.iter())
        .map(|rect| (rect.x0, rect.x1, (rect.center().y / 35.0) as i32))
        .collect();
    assert_eq!(
        places,
        [(0.0, 25.0, 0), (0.0, 20.0, 2), (0.0, 25.0, 4)],
        "{found:?}"
    );
}

/// Lines are painted one after the other (CSS2 appendix E; Chrome 159): a background that reaches up
/// to the line before goes over the text there
#[test]
fn a_background_goes_over_the_text_of_the_line_before() {
    let order = |line_height: u32, selected: bool| {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/{line_height}px sans-serif }} \
             i {{ background: rgb(255, 0, 0); padding: 10px 0 }}</style><p id=p style='margin: 0'><i>aa<br>bb</i></p>"
        );
        let mut doc = support::load(&html, support::config(400, 300, 1.0, None));
        doc.resolve(0.0);
        if selected {
            let root = doc.get_element_by_id("p").unwrap();
            doc.set_text_selection(root, 0, root, 5);
        }
        let mut scene = Scene::new();
        acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
        let kinds = scene.commands.iter().filter_map(|command| match command {
            RenderCommand::GlyphRun(_) => Some('t'),
            RenderCommand::Fill(fill) => match &fill.brush {
                Paint::Solid(color) => {
                    let c = color.to_rgba8();
                    match [c.r, c.g, c.b] {
                        RED => Some('b'),
                        [255, 255, 255] => None,
                        _ => Some('s'),
                    }
                }
                _ => None,
            },
            _ => None,
        });
        kinds.collect::<String>()
    };
    assert_eq!(order(60, false), "bbtt");
    assert_eq!(order(20, false), "btbt");
    assert_eq!(order(20, true), "bstbst");
}
