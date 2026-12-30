//! acrender: focused checks of what blitz-paint paints from acss values (stage 6, consumer E),
//! with literal expected values: `background-clip: text`, `-webkit-text-fill-color`, clip-path
//! shapes, the CSS 2 `clip` and gradients. Pages are 800 x 600 at device scale 1.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use kurbo::{Rect, Shape};
use peniko::{Compose, Gradient, GradientKind};

fn paint(html: &str) -> Vec<RenderCommand> {
    let mut doc = support::resolved(html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene.commands
}

fn solid(paint: &Paint) -> Option<[f32; 4]> {
    match paint {
        Paint::Solid(c) => Some(c.components),
        _ => None,
    }
}

fn gradient(paint: &Paint) -> Option<&Gradient> {
    match paint {
        Paint::Gradient(g) => Some(g),
        _ => None,
    }
}

/// The bounding box of a clip layer's path in the scene (its transform applied)
fn clip_box(command: &RenderCommand) -> Option<Rect> {
    match command {
        RenderCommand::PushClipLayer(c) => {
            Some(c.transform.transform_rect_bbox(c.clip.bounding_box()))
        }
        RenderCommand::PushLayer(l) => Some(l.transform.transform_rect_bbox(l.clip.bounding_box())),
        _ => None,
    }
}

fn near(a: Rect, b: Rect) -> bool {
    (a.x0 - b.x0).abs() < 0.01
        && (a.y0 - b.y0).abs() < 0.01
        && (a.x1 - b.x1).abs() < 0.01
        && (a.y1 - b.y1).abs() < 0.01
}

fn glyph_runs(commands: &[RenderCommand]) -> Vec<&acde_scene::GlyphRunCommand> {
    commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::GlyphRun(g) => Some(g),
            _ => None,
        })
        .collect()
}

/// The commands of the first `background-clip: text` group: from its isolation layer to its pop
/// (isolation layer, the background, the DestIn layer with the glyph mask, two pops)
fn text_clip_group(commands: &[RenderCommand]) -> &[RenderCommand] {
    let dest_in = commands
        .iter()
        .position(
            |c| matches!(c, RenderCommand::PushLayer(l) if l.blend.compose == Compose::DestIn),
        )
        .expect("a DestIn layer");
    let start = commands[..dest_in]
        .iter()
        .rposition(|c| matches!(c, RenderCommand::PushLayer(l) if l.blend.compose == Compose::SrcOver && l.alpha < 1.0))
        .expect("an isolation layer before it");
    let mut depth = 0;
    let end = commands[start..]
        .iter()
        .position(|c| {
            match c {
                RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) => depth += 1,
                RenderCommand::PopLayer => depth -= 1,
                _ => {}
            }
            depth == 0
        })
        .expect("the group's pop");
    &commands[start..=start + end]
}

#[test]
fn background_clip_text_masks_the_background_with_the_glyphs() {
    let commands = paint(
        "<style>body { margin: 0; font: 20px sans-serif }
         #t { width: 200px; background: linear-gradient(90deg, rgb(255, 0, 0), rgb(0, 0, 255));
              background-clip: text; color: transparent }</style>
         <div id=t>Hi</div>",
    );
    let group = text_clip_group(&commands);
    // the isolation layer and the DestIn layer are the border box
    let border_box = clip_box(&group[0]).unwrap();
    assert!(
        near(border_box, Rect::new(0.0, 0.0, 200.0, border_box.y1)),
        "{border_box:?}"
    );
    let dest_in = group
        .iter()
        .position(
            |c| matches!(c, RenderCommand::PushLayer(l) if l.blend.compose == Compose::DestIn),
        )
        .unwrap();
    assert!(near(clip_box(&group[dest_in]).unwrap(), border_box));
    // the gradient is painted inside, before the mask
    let fill = group[..dest_in]
        .iter()
        .find_map(|c| match c {
            RenderCommand::Fill(f) => gradient(&f.brush),
            _ => None,
        })
        .expect("the gradient inside the group");
    let GradientKind::Linear(line) = fill.kind else {
        panic!("linear: {:?}", fill.kind)
    };
    assert_eq!((line.start.x, line.end.x), (0.0, 200.0));
    // the mask: the two glyphs, opaque
    let mask = glyph_runs(&group[dest_in..]);
    assert_eq!(mask.len(), 1);
    assert_eq!(mask[0].glyphs.len(), 2);
    assert_eq!(solid(&mask[0].brush), Some([0.0, 0.0, 0.0, 1.0]));
    // no gradient outside the group (the box is not filled), and the text itself is transparent
    let outside = commands
        .iter()
        .filter(|c| matches!(c, RenderCommand::Fill(f) if gradient(&f.brush).is_some()))
        .count();
    assert_eq!(outside, 1);
    let runs = glyph_runs(&commands);
    let text = runs.last().unwrap();
    assert_eq!(solid(&text.brush).map(|c| c[3]), Some(0.0));
}

#[test]
fn background_clip_text_takes_descendants_text() {
    // a flex container's items' text (the acdemo countdown shape) and an inline-block child's
    let commands = paint(
        "<style>body { margin: 0; font: 20px sans-serif }
         #t { display: flex; flex-direction: column; background: linear-gradient(#fff, #f80);
              background-clip: text; color: transparent }
         i { display: inline-block; padding: 4px }</style>
         <div id=t><span>AB</span><span>CDE <i>FG</i></span></div>",
    );
    let group = text_clip_group(&commands);
    let mask: usize = glyph_runs(group).iter().map(|g| g.glyphs.len()).sum();
    // A B, C D E and the space, F G
    assert_eq!(mask, 2 + 4 + 2);
    // each line where it is painted: the mask's runs sit at the text's own transforms
    let text: Vec<_> = glyph_runs(&commands)
        .into_iter()
        .filter(|g| solid(&g.brush).is_some_and(|c| c[3] == 0.0))
        .map(|g| g.transform)
        .collect();
    for run in glyph_runs(group) {
        assert!(
            text.contains(&run.transform),
            "{:?} not among {text:?}",
            run.transform
        );
    }
}

#[test]
fn background_clip_text_on_an_inline_element_takes_its_runs() {
    // an edge-less span (no padding / border / margin): its piece of the line is its runs' extent
    let commands = paint(
        "<style>body { margin: 0; font: 20px sans-serif }
         span { background: linear-gradient(rgb(255, 0, 0), rgb(0, 0, 255)); background-clip: text; color: transparent }</style>
         <div>ab <span>cd<b>e</b></span> fg</div>",
    );
    let group = text_clip_group(&commands);
    let mask: usize = glyph_runs(group).iter().map(|g| g.glyphs.len()).sum();
    assert_eq!(mask, 3, "c d and the bold e");
    // the background is the span's piece of the line, not the line
    let bg = clip_box(&group[0]).unwrap();
    assert!(bg.x0 > 10.0 && bg.width() < 60.0, "{bg:?}");
}

#[test]
fn text_fill_color_fills_glyphs_and_currentcolor_decorations() {
    let commands = paint(
        "<style>body { margin: 0; font: 20px sans-serif }</style>
         <div style='-webkit-text-fill-color: rgb(255, 165, 0); color: rgb(0, 0, 128); text-decoration: underline'>Hi</div>",
    );
    let runs = glyph_runs(&commands);
    assert_eq!(runs.len(), 1);
    let orange = [1.0, 165.0 / 255.0, 0.0, 1.0];
    let fill = solid(&runs[0].brush).unwrap();
    assert!(
        fill.iter().zip(orange).all(|(a, b)| (a - b).abs() < 1e-6),
        "{fill:?}"
    );
    let underline = commands
        .iter()
        .find_map(|c| match c {
            RenderCommand::Stroke(s) => solid(&s.brush),
            _ => None,
        })
        .expect("the underline");
    // text-decoration-color: currentcolor is the fill colour (Chrome 158); the border is `color`
    assert!(
        underline
            .iter()
            .zip(orange)
            .all(|(a, b)| (a - b).abs() < 1e-6),
        "{underline:?}"
    );
}

/// The clip of the first clip layer after the body's (the box's clip-path)
fn first_clip(html: &str) -> Rect {
    let commands = paint(html);
    commands.iter().find_map(clip_box).expect("a clip")
}

#[test]
fn clip_path_shapes() {
    let page = |clip: &str, zoom: f32| {
        format!(
            "<style>body {{ margin: 0 }} div {{ width: 100px; height: 100px; background: red; clip-path: {clip}; zoom: {zoom} }}</style><div></div>"
        )
    };
    // closest-side of the centre by default; lengths zoomed
    assert!(near(
        first_clip(&page("circle(30px)", 1.0)),
        Rect::new(20.0, 20.0, 80.0, 80.0)
    ));
    assert!(near(
        first_clip(&page("circle(30px)", 2.0)),
        Rect::new(40.0, 40.0, 160.0, 160.0)
    ));
    assert!(near(
        first_clip(&page("circle()", 1.0)),
        Rect::new(0.0, 0.0, 100.0, 100.0)
    ));
    assert!(near(
        first_clip(&page("ellipse(40% 30% at 50% 50%)", 1.0)),
        Rect::new(10.0, 20.0, 90.0, 80.0)
    ));
    // inset() is top right bottom left; xywh() and rect() compute to it
    assert!(near(
        first_clip(&page("inset(10px 20% 5px 15px)", 1.0)),
        Rect::new(15.0, 10.0, 80.0, 95.0)
    ));
    assert!(near(
        first_clip(&page("xywh(5px 6px 50% 40px)", 1.0)),
        Rect::new(5.0, 6.0, 55.0, 46.0)
    ));
    assert!(near(
        first_clip(&page("rect(5px 80% 50px 10px)", 1.0)),
        Rect::new(10.0, 5.0, 80.0, 50.0)
    ));
    assert!(near(
        first_clip(&page("polygon(50% 0, 100% 100%, 0 100%)", 1.0)),
        Rect::new(0.0, 0.0, 100.0, 100.0)
    ));
    assert!(near(
        first_clip(&page("polygon(10px 20px, 30px 20px, 30px 70px)", 2.0)),
        Rect::new(20.0, 40.0, 60.0, 140.0)
    ));
    // shape(): `from` is the first point; hline / vline to a percentage of the reference box
    assert!(near(
        first_clip(&page(
            "shape(from 10px 10px, hline to 50%, vline by 30px, close)",
            1.0
        )),
        Rect::new(10.0, 10.0, 50.0, 40.0)
    ));
    // the reference box
    assert!(near(
        first_clip(
            "<style>body { margin: 0 } div { width: 100px; height: 100px; padding: 10px; border: 5px solid; clip-path: content-box }</style><div></div>"
        ),
        Rect::new(15.0, 15.0, 115.0, 115.0)
    ));
}

#[test]
fn css2_clip_rect() {
    let clip = first_clip(
        "<style>body { margin: 0 } div { position: absolute; left: 0; top: 0; width: 100px; height: 100px; background: red;
         clip: rect(5px, 60px, auto, 10px) }</style><div></div>",
    );
    assert!(near(clip, Rect::new(10.0, 5.0, 60.0, 100.0)), "{clip:?}");
}

#[test]
fn text_fields_show_text_in_their_padding() {
    let of = |field: &str, css: &str| {
        first_clip(&format!(
            "<style>body {{ margin: 0 }} input, textarea {{ display: block; margin: 0; width: 50px; height: 5px; \
             padding: 10px; border: 2px solid; {css} }}</style>{field}"
        ))
    };
    // one line is cut along it
    let line = of("<input value=a>", "");
    assert!(near(line, Rect::new(12.0, 2.0, 62.0, 27.0)), "{line:?}");
    let round = of("<input value=a>", "border-radius: 8px");
    assert!(near(round, Rect::new(12.0, 2.0, 62.0, 27.0)), "{round:?}");
    let lines = of("<textarea>a</textarea>", "overflow: hidden");
    assert!(near(lines, Rect::new(2.0, 2.0, 72.0, 27.0)), "{lines:?}");
}

#[test]
fn linear_gradient_geometry_and_stops() {
    let commands = paint(
        "<style>body { margin: 0 } div { width: 100px; height: 50px;
         background: linear-gradient(90deg, rgb(255, 0, 0) 20%, rgb(0, 0, 255) 80px) }</style><div></div>",
    );
    let g = commands
        .iter()
        .find_map(|c| match c {
            RenderCommand::Fill(f) => gradient(&f.brush),
            _ => None,
        })
        .expect("a gradient");
    let GradientKind::Linear(line) = g.kind else {
        panic!("linear: {:?}", g.kind)
    };
    let got = [line.start.x, line.start.y, line.end.x, line.end.y];
    assert!(
        got.iter()
            .zip([0.0, 25.0, 100.0, 25.0])
            .all(|(a, b)| (a - b).abs() < 1e-9),
        "{got:?}"
    );
    let stops: Vec<(f32, [f32; 4])> = g
        .stops
        .iter()
        .map(|s| (s.offset, s.color.components))
        .collect();
    // the painter pads the line's ends with the first / last colour
    let (red, blue) = ([1.0, 0.0, 0.0, 1.0], [0.0, 0.0, 1.0, 1.0]);
    assert_eq!(
        stops,
        vec![(0.0, red), (0.2, red), (0.8, blue), (1.0, blue)]
    );
}

#[test]
fn background_clip_text_takes_text_decorations() {
    // Chrome 158 clips the background to the underline too (it is part of the text's painting)
    let commands = paint(
        "<style>body { margin: 0; font: 20px sans-serif }
         #t { background-color: rgb(0, 128, 0); background-clip: text; color: transparent; text-decoration: underline }</style>
         <div id=t>Hi</div>",
    );
    let group = text_clip_group(&commands);
    let dest_in = group
        .iter()
        .position(
            |c| matches!(c, RenderCommand::PushLayer(l) if l.blend.compose == Compose::DestIn),
        )
        .unwrap();
    let underline = group[dest_in..].iter().find_map(|c| match c {
        RenderCommand::Stroke(s) => solid(&s.brush),
        _ => None,
    });
    assert_eq!(underline, Some([0.0, 0.0, 0.0, 1.0]));
    // the colour is painted inside the group only
    let green = commands.iter().filter(|c| matches!(c, RenderCommand::Fill(f) if solid(&f.brush) == Some([0.0, 128.0 / 255.0, 0.0, 1.0]))).count();
    let inside = group.iter().filter(|c| matches!(c, RenderCommand::Fill(f) if solid(&f.brush) == Some([0.0, 128.0 / 255.0, 0.0, 1.0]))).count();
    assert_eq!((green, inside), (1, 1));
}

/// Whether the first clip layer's path contains `point` (scene px)
fn clip_contains(html: &str, point: (f64, f64)) -> bool {
    let commands = paint(html);
    let clip = commands
        .iter()
        .find_map(|c| match c {
            RenderCommand::PushClipLayer(c) => Some(c.transform * c.clip.clone()),
            RenderCommand::PushLayer(l) => Some(l.transform * l.clip.clone()),
            _ => None,
        })
        .expect("a clip");
    clip.contains(kurbo::Point::new(point.0, point.1))
}

#[test]
fn clip_path_arcs_and_path_zoom() {
    // expected values from Chrome 158's hit testing of the same clip paths
    // (document.elementFromPoint inside / outside the clip)
    let page = |clip: &str, zoom: f32| {
        format!(
            "<style>body {{ margin: 0 }} div {{ width: 200px; height: 100px; background: red; clip-path: {clip}; zoom: {zoom} }}</style><div></div>"
        )
    };
    // cw / sweep flag 1 goes clockwise: from the left point over the top
    for clip in [
        "shape(from 0 50px, arc to 100px 50px of 50px cw, close)",
        "path('M0 50 A50 50 0 0 1 100 50 Z')",
    ] {
        assert!(clip_contains(&page(clip, 1.0), (50.0, 10.0)), "{clip}");
        assert!(!clip_contains(&page(clip, 1.0), (50.0, 90.0)), "{clip}");
    }
    for clip in [
        "shape(from 0 50px, arc to 100px 50px of 50px, close)",
        "path('M0 50 A50 50 0 0 0 100 50 Z')",
    ] {
        assert!(!clip_contains(&page(clip, 1.0), (50.0, 10.0)), "{clip}");
        assert!(clip_contains(&page(clip, 1.0), (50.0, 90.0)), "{clip}");
    }
    // the rotation is in degrees: rotated 90deg the 40 x 10 ellipse bulges 10px to the right
    for clip in [
        "path('M50 10 A40 10 90 0 1 50 90 Z')",
        "shape(from 50px 10px, arc to 50px 90px of 40px 10px cw rotate 90deg, close)",
    ] {
        assert!(clip_contains(&page(clip, 1.0), (55.0, 50.0)), "{clip}");
        assert!(!clip_contains(&page(clip, 1.0), (80.0, 50.0)), "{clip}");
    }
    assert!(clip_contains(
        &page("path('M50 10 A40 10 0 0 1 50 90 Z')", 1.0),
        (80.0, 50.0)
    ));
    // path() numbers are zoomed
    assert!(clip_contains(
        &page("path('M0 0 H50 V50 H0 Z')", 2.0),
        (90.0, 90.0)
    ));
    assert!(!clip_contains(
        &page("path('M0 0 H50 V50 H0 Z')", 2.0),
        (110.0, 50.0)
    ));
}

#[test]
fn a_rounded_box_paints_only_the_border_edges_that_have_a_width() {
    let red = Some([1.0, 0.0, 0.0, 1.0]);
    let edges = |widths: &str| -> Vec<Rect> {
        let page = format!(
            "<div style='width: 100px; height: 80px; border: solid rgb(255, 0, 0); border-width: {widths}; \
             border-radius: 16px 16px 0 0'></div>"
        );
        paint(&page)
            .iter()
            .filter_map(|c| match c {
                RenderCommand::Fill(f) if solid(&f.brush) == red => Some(f.shape.bounding_box()),
                _ => None,
            })
            .collect()
    };
    assert_eq!(edges("0"), []);
    let bottom = edges("0 0 1px 0");
    assert_eq!(bottom.len(), 1);
    assert!(
        [bottom[0].x0, bottom[0].y0, bottom[0].x1, bottom[0].y1]
            .iter()
            .all(|v| v.is_finite()),
        "{bottom:?}"
    );
    assert_eq!(bottom[0].height(), 1.0);
}

/// The clip boxes in force at the first solid fill of `rgba` (scene px), outermost first; `None`
/// when nothing is filled with it
fn clips_at_fill(commands: &[RenderCommand], rgba: [f32; 4]) -> Option<Vec<Rect>> {
    let mut clips: Vec<Option<Rect>> = Vec::new();
    for command in commands {
        match command {
            RenderCommand::PushClipLayer(_) | RenderCommand::PushLayer(_) => {
                clips.push(clip_box(command))
            }
            RenderCommand::PopLayer => {
                clips.pop();
            }
            RenderCommand::Fill(f) if solid(&f.brush) == Some(rgba) => {
                return Some(clips.into_iter().flatten().collect());
            }
            _ => {}
        }
    }
    None
}

const SUBMENU: &str = "<style>body { margin: 0 } \
    .menu { position: fixed; left: 10px; top: 10px; width: 100px; height: 100px; overflow-y: auto; z-index: 50; \
    background: rgb(200, 200, 200) } \
    .item { position: relative; height: 20px } \
    .sub { position: fixed; left: 150px; top: 200px; width: 80px; height: 60px; z-index: 50; background: rgb(0, 0, 255) } \
    .tip { position: absolute; left: 0; top: 200px; width: 80px; height: 60px; z-index: 1; background: rgb(255, 0, 0) }\
    </style><div class=menu><div class=item>a<div class=sub></div><div class=tip></div></div></div>";

#[test]
fn a_fixed_box_in_a_scrolling_stacking_context_escapes_its_overflow_clip() {
    let commands = paint(SUBMENU);
    let sub = Rect::new(150.0, 200.0, 230.0, 260.0);
    let clips = clips_at_fill(&commands, [0.0, 0.0, 1.0, 1.0]).expect("the submenu is painted");
    assert!(
        clips.iter().all(|c| near(c.intersect(sub), sub)),
        "the fixed submenu (containing block: the viewport) is not clipped by the menu it is nested in: {clips:?}"
    );
    let tip = clips_at_fill(&commands, [1.0, 0.0, 0.0, 1.0]);
    assert!(
        tip.as_ref().is_none_or(|clips| clips
            .iter()
            .any(|c| near(*c, Rect::new(10.0, 10.0, 110.0, 110.0)))),
        "an absolute box contained by the menu is still clipped (or culled) by it: {tip:?}"
    );
}

#[test]
fn a_fixed_box_stays_in_the_viewport_when_the_viewport_scrolls() {
    let mut doc = support::resolved(
        "<style>body { margin: 0 } .bar { position: fixed; top: 0; left: 0; right: 0; height: 40px; \
         background: rgb(0, 0, 255) } .tall { height: 3000px }</style><div class=bar></div><div class=tall></div>",
    );
    doc.set_viewport_scroll(acdom::Point { x: 0.0, y: 1000.0 });
    doc.resolve(0.0);
    let bar = doc.query_selector(".bar").unwrap().unwrap();
    let rect = doc.get_client_bounding_rect(bar).unwrap();
    assert_eq!(
        (rect.x, rect.y, rect.height),
        (0.0, 0.0, 40.0),
        "getBoundingClientRect, as in Chrome"
    );
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let bar = scene.commands.iter().find_map(|c| match c {
        RenderCommand::Fill(f) if solid(&f.brush) == Some([0.0, 0.0, 1.0, 1.0]) => {
            Some(f.transform.transform_rect_bbox(f.shape.bounding_box()))
        }
        _ => None,
    });
    assert!(
        bar.is_some_and(|b| near(b, Rect::new(0.0, 0.0, 800.0, 40.0))),
        "painted at the viewport's top: {bar:?}"
    );
}

/// The fills in `color`, with their shapes in page coordinates
fn fills_in(commands: &[RenderCommand], rgba: [f32; 4]) -> Vec<kurbo::BezPath> {
    commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::Fill(f) if solid(&f.brush) == Some(rgba) => {
                let mut shape = f.shape.clone();
                shape.apply_affine(f.transform);
                Some(shape)
            }
            _ => None,
        })
        .collect()
}

#[test]
fn an_unblurred_box_shadow_is_filled_as_its_spread_shape() {
    // Chrome draws a shadow without blur with hard edges; the blurred rounded rect it was drawn as
    // softened its edge pixels (141 of 255 at a whole pixel edge) and averaged the corners
    let red = [1.0, 0.0, 0.0, 1.0];
    let commands = paint(
        "<div style='position: absolute; left: 10px; top: 10px; width: 60px; height: 30px; \
         box-shadow: 0 0 0 3px red'></div>",
    );
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, RenderCommand::BoxShadow(_)))
    );
    let fills = fills_in(&commands, red);
    assert_eq!(fills.len(), 1, "{commands:?}");
    assert!(near(
        fills[0].bounding_box(),
        Rect::new(7.0, 7.0, 73.0, 43.0)
    ));

    // CSS Backgrounds 3: a 2px radius spread by 10px grows to 2 + 10 (1 + (0.2 - 1)^3) = 6.88px,
    // not 12px, as Chrome draws it: 2.5px in from the corner is inside a 6.88px arc, outside 12px
    let commands = paint(
        "<div style='position: absolute; left: 20px; top: 20px; width: 40px; height: 20px; \
         border-radius: 2px; box-shadow: 0 0 0 10px red'></div>",
    );
    let shape = &fills_in(&commands, red)[0];
    assert!(near(
        shape.bounding_box(),
        Rect::new(10.0, 10.0, 70.0, 50.0)
    ));
    assert!(
        shape.contains(kurbo::Point::new(12.5, 12.5)),
        "corner radius 6.88"
    );
    assert!(
        !shape.contains(kurbo::Point::new(10.5, 10.5)),
        "still rounded"
    );
}

/// The bounding box of each solid fill in `commands`, by 8-bit colour, in paint order
fn fills_by_colour(commands: &[RenderCommand]) -> Vec<([u8; 3], Rect)> {
    commands
        .iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(f) => {
                let [r, g, b, _] = solid(&f.brush)?.map(|c| (c * 255.0).round() as u8);
                Some((
                    [r, g, b],
                    f.transform.transform_rect_bbox(f.shape.bounding_box()),
                ))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn bevelled_borders_take_chrome_s_dark_and_light_shades() {
    // Chrome 159: an inset, outset, groove or ridge border is shaded in Blink's `Color::Dark` and
    // `Color::Light` of its colour (#888: 52 and 221), or, for a colour no brighter than
    // rgb(32, 32, 32), in its light shade and that one's (black: 84 and 168)
    let shades = |border: &str| -> Vec<[u8; 3]> {
        let html = format!(
            "<style>body {{ margin: 0 }} div {{ width: 30px; height: 20px; border: {border} }}\
             </style><div></div>"
        );
        let mut colours: Vec<_> = fills_by_colour(&paint(&html))
            .into_iter()
            .map(|(c, _)| c)
            .collect();
        colours.sort();
        colours.dedup();
        colours
    };
    let grey = |v: u8| [v, v, v];
    assert_eq!(shades("6px inset #888"), [grey(52), grey(221)]);
    assert_eq!(shades("6px outset black"), [grey(84), grey(168)]);
    assert_eq!(shades("6px groove rgb(32, 32, 32)"), [grey(116), grey(200)]);
    assert_eq!(shades("6px ridge rgb(36, 36, 36)"), [grey(0), grey(120)]);
    assert_eq!(
        shades("6px inset rgb(0, 0, 200)"),
        [[0, 0, 116], [0, 0, 255]]
    );
    assert_eq!(
        shades("6px outset rgb(40, 160, 40)"),
        [[19, 76, 19], [61, 245, 61]]
    );
    // One brighter than rgb(235, 235, 235) is its own light shade, and the text's colour is #eee
    assert_eq!(shades("6px outset #eee"), [grey(154), grey(238)]);
    assert_eq!(shades("6px outset"), [grey(154), grey(238)]);
    assert_eq!(shades("6px inset; color: red"), [grey(154), grey(238)]);
    // but for tables and their cells
    let teal = [[0, 44, 44], [0, 212, 212]];
    for display in ["table", "table-cell"] {
        let border = format!("6px inset; color: teal; display: {display}");
        assert_eq!(shades(&border), teal, "{display}");
    }
}

#[test]
fn a_ridge_splits_its_edges_on_a_whole_device_pixel() {
    // Chrome 159 splits a 7px ridge's top and left edges 4px out, 3px in, and its bottom and right
    // ones 3px out, 4px in (a 44 x 34 box): the light shade (red) covers the top-left outer halves
    // and the bottom-right inner ones, the dark one (rgb(171, 0, 0)) the rest
    let html = "<style>body { margin: 0 } div { width: 30px; height: 20px; \
        border: 7px ridge red }</style><div></div>";
    let commands = paint(html);
    // acrender: the colour of the last fill one of whose pieces (subpaths: the edges' trapezoids)
    // has (x, y) in its bounds; the points are mid-edge, clear of the mitred corners
    let colour_at = |x: f64, y: f64| -> Option<[u8; 3]> {
        commands.iter().rev().find_map(|command| {
            let RenderCommand::Fill(f) = command else {
                return None;
            };
            let mut pieces = vec![kurbo::BezPath::new()];
            for element in f.shape.elements() {
                if matches!(element, kurbo::PathEl::MoveTo(_)) {
                    pieces.push(kurbo::BezPath::new());
                }
                pieces.last_mut().unwrap().push(*element);
            }
            let point = kurbo::Point::new(x, y);
            let hit = pieces
                .iter()
                .any(|piece| (f.transform * piece.clone()).bounding_box().contains(point));
            let [r, g, b, _] = solid(&f.brush)?.map(|c| (c * 255.0).round() as u8);
            hit.then_some([r, g, b])
        })
    };
    let (light, dark) = (Some([255, 0, 0]), Some([171, 0, 0]));
    // across the top and left edges: 4 light, then 3 dark
    assert_eq!(colour_at(20.0, 3.5), light);
    assert_eq!(colour_at(20.0, 4.5), dark);
    assert_eq!(colour_at(3.5, 17.0), light);
    assert_eq!(colour_at(4.5, 17.0), dark);
    // across the bottom and right edges, from inside: 4 light, then 3 dark
    assert_eq!(colour_at(20.0, 30.5), light);
    assert_eq!(colour_at(20.0, 31.5), dark);
    assert_eq!(colour_at(40.5, 17.0), light);
    assert_eq!(colour_at(41.5, 17.0), dark);
}
