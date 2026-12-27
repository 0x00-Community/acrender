mod support;

use acde_scene::{Paint, RenderCommand, Scene};

fn commands(html: &str) -> Vec<RenderCommand> {
    let mut doc = support::load(html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 400, 300, 0, 0);
    scene.commands
}

/// Where the first fill of `rgb` is in the scene
fn fill_of(list: &[RenderCommand], rgb: [u8; 3]) -> Option<usize> {
    list.iter().position(|command| match command {
        RenderCommand::Fill(f) => match &f.brush {
            Paint::Solid(color) => {
                let c = color.to_rgba8();
                [c.r, c.g, c.b] == rgb
            }
            _ => false,
        },
        _ => false,
    })
}

/// Chrome 159 paints an inline span with `opacity: 0.5` as one translucent group, as if it were
/// positioned with `z-index: 0` (CSS Color 4, Appendix E step 8): its background, its text and the
/// positioned span in it are faded together, above the block after it that overlaps it (Chrome's
/// pixel over the overlap is the span's glyph at half strength over the block's blue, and
/// `elementFromPoint` there is the span). acrender drew the span at full opacity, under that block
#[test]
fn an_inline_span_with_opacity_paints_as_one_group_above_later_blocks() {
    const RED: [u8; 3] = [255, 0, 0];
    const GREEN: [u8; 3] = [0, 160, 0];
    const BLUE: [u8; 3] = [0, 0, 200];
    let html = "<style>body { margin: 0; font: 16px/20px sans-serif } div { width: 200px } \
         .b { background: rgb(0, 0, 200); height: 20px; margin-top: -10px }</style>\
         <div>aa <span style='opacity: 0.5; background: rgb(255, 0, 0)'>xxxx \
         <span style='position: relative; top: 4px; background: rgb(0, 160, 0)'>yy</span></span> cc</div>\
         <div class=b></div>";
    let list = commands(html);
    let (Some(red), Some(green), Some(blue)) = (
        fill_of(&list, RED),
        fill_of(&list, GREEN),
        fill_of(&list, BLUE),
    ) else {
        panic!("painted: {list:?}");
    };
    let push = list[..red].iter().rposition(
        |command| matches!(command, RenderCommand::PushLayer(layer) if layer.alpha == 0.5),
    );
    let Some(push) = push else {
        panic!("no layer at half opacity before the span's background: {list:?}");
    };
    let mut depth = 0;
    let pop = list[push..].iter().position(|command| {
        match command {
            RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) => depth += 1,
            RenderCommand::PopLayer => depth -= 1,
            _ => {}
        }
        depth == 0
    });
    let pop = push + pop.expect("the layer is closed");
    assert!(
        blue < push,
        "the group paints above the block after it: {blue} {push}"
    );
    assert!(
        red < pop && green < pop,
        "the positioned span in it is in the group: {red} {green} {pop}"
    );
}

/// The layer at half opacity that the span's group paints in, and the commands in it
fn group(list: &[RenderCommand]) -> (&acde_scene::LayerCommand, &[RenderCommand]) {
    let push = list
        .iter()
        .position(|c| matches!(c, RenderCommand::PushLayer(l) if l.alpha == 0.5))
        .unwrap_or_else(|| panic!("no layer at half opacity: {list:?}"));
    let RenderCommand::PushLayer(layer) = &list[push] else {
        unreachable!()
    };
    let mut depth = 0;
    let len = list[push..]
        .iter()
        .position(|command| {
            match command {
                RenderCommand::PushLayer(_) | RenderCommand::PushClipLayer(_) => depth += 1,
                RenderCommand::PopLayer => depth -= 1,
                _ => {}
            }
            depth == 0
        })
        .expect("the layer is closed");
    (layer, &list[push + 1..push + len])
}

/// Where the layer's clip is on the page
fn clip_box(layer: &acde_scene::LayerCommand) -> kurbo::Rect {
    use kurbo::Shape as _;
    layer
        .transform
        .transform_rect_bbox(layer.clip.bounding_box())
}

/// Chrome 159 fades a span's text shadow with the span, however far from the text it falls: with
/// `opacity: 0.5; text-shadow: 0 30px` on a line at y 35..55, its shadow's glyphs are at half
/// strength at y 68..79. acrender's group layer reached one em past the span's lines, so it cut
/// the shadow off (no shadow pixel drawn)
#[test]
fn a_spans_opacity_group_holds_its_text_shadow() {
    let list = commands(
        "<style>body { margin: 0; font: 16px/20px monospace } div { padding: 35px 20px 0 }</style>\
         <div><span style='opacity: 0.5; color: rgb(0, 0, 0); \
         text-shadow: 0 30px 0 rgb(255, 0, 0)'>MMMMMMMM</span></div>",
    );
    let (layer, inside) = group(&list);
    let clip = clip_box(layer);
    let mut runs = 0;
    for command in inside {
        let RenderCommand::GlyphRun(run) = command else {
            continue;
        };
        for glyph in &run.glyphs {
            let size = run.font_size as f64;
            let at = run.transform * kurbo::Point::new(glyph.x as f64, glyph.y as f64);
            // the glyph's box: an em wide, from its ascent (0.8 em) to its descent (0.2 em)
            let ink = kurbo::Rect::new(at.x, at.y - 0.8 * size, at.x + size, at.y + 0.2 * size);
            assert!(
                clip.contains(ink.origin()) && clip.contains(kurbo::Point::new(ink.x1, ink.y1)),
                "glyph ink {ink:?} out of the group's layer {clip:?}"
            );
        }
        runs += 1;
    }
    assert_eq!(
        runs, 2,
        "the shadow and the text are in the group: {inside:?}"
    );
}

/// A span's `filter` and `backdrop-filter` are of its lines, as one group like that of `opacity`;
/// acrender painted neither
#[test]
fn a_spans_filters_are_of_its_group() {
    let filters = |style: &str| {
        let list = commands(&format!(
            "<style>body {{ margin: 0; font: 20px/20px monospace }}</style>\
             <div>nnn <span style='color: rgb(0, 0, 200); {style}'>no <b>so</b></span></div>"
        ));
        let at = list.iter().position(|c| {
            matches!(c, RenderCommand::PushLayer(l) if l.filter.is_some() || l.backdrop_filter.is_some())
        });
        let at = at.unwrap_or_else(|| panic!("{style}: no filter: {list:?}"));
        let RenderCommand::PushLayer(layer) = &list[at] else {
            unreachable!()
        };
        let texts = |list: &[RenderCommand]| {
            let runs = list
                .iter()
                .filter(|c| matches!(c, RenderCommand::GlyphRun(_)));
            runs.count()
        };
        (
            layer.filter.is_some(),
            layer.backdrop_filter.is_some(),
            clip_box(layer).x0 > 20.0,
            (texts(&list[..at]), texts(&list[at..])),
        )
    };
    assert_eq!(filters("filter: blur(2px)"), (true, false, true, (1, 2)));
    assert_eq!(
        filters("backdrop-filter: blur(2px)"),
        (false, true, true, (1, 2))
    );
}

/// A positioned or faded span with nothing but an atomic inline box in it is on the lines the box
/// is on: its background is under the box. acrender painted none, as no text of it was on a line
#[test]
fn a_span_with_only_a_box_in_it_has_its_background() {
    let has_background = |style: &str, inside: &str| {
        let list = commands(&format!(
            "<style>body {{ margin: 0; font: 20px/20px monospace }}</style>\
             <div>nnn <span style='background: rgb(0, 0, 200); {style}'>{inside}</span></div>"
        ));
        fill_of(&list, [0, 0, 200]).is_some()
    };
    let inner = "<i style='display: inline-block; width: 30px; height: 10px'></i>";
    for style in [
        "",
        "position: relative",
        "opacity: 0.5",
        "filter: blur(1px)",
    ] {
        assert!(has_background(style, inner), "{style}");
    }
    let floated = "<i style='float: left; width: 30px; height: 10px'></i>";
    assert!(!has_background("position: relative", floated));
}
