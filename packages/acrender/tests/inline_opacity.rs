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
