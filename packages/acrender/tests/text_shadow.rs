mod support;

use acde_scene::{Paint, RenderCommand, Scene};

fn paint(html: &str) -> Vec<RenderCommand> {
    let mut doc = support::resolved(html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene.commands
}

fn page(shadow: &str) -> String {
    format!(
        "<body style=\"margin:0\"><p style=\"color: rgb(0, 0, 0); text-shadow: {shadow}\">Hi</p></body>"
    )
}

fn runs(commands: &[RenderCommand]) -> Vec<([f32; 4], kurbo::Affine)> {
    commands
        .iter()
        .filter_map(|c| match c {
            RenderCommand::GlyphRun(g) => match &g.brush {
                Paint::Solid(color) => Some((color.components, g.transform)),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

fn offset(shadow: kurbo::Affine, text: kurbo::Affine) -> (f64, f64) {
    let [.., sx, sy] = shadow.as_coeffs();
    let [.., tx, ty] = text.as_coeffs();
    (sx - tx, sy - ty)
}

const BLACK: [f32; 4] = [0.0, 0.0, 0.0, 1.0];
const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];
const BLUE: [f32; 4] = [0.0, 0.0, 1.0, 1.0];

#[test]
fn one_shadow_is_the_glyphs_again_offset_and_in_its_colour_before_the_text() {
    let commands = paint(&page("2px 3px rgb(255, 0, 0)"));
    let runs = runs(&commands);
    assert_eq!(runs.iter().map(|r| r.0).collect::<Vec<_>>(), [RED, BLACK]);
    assert_eq!(offset(runs[0].1, runs[1].1), (2.0, 3.0));
    assert!(
        !commands
            .iter()
            .any(|c| matches!(c, RenderCommand::PushLayer(l) if l.filter.is_some()))
    );
}

#[test]
fn several_shadows_paint_the_last_listed_lowest() {
    let runs = runs(&paint(&page(
        "1px 1px rgb(255, 0, 0), 4px 5px rgb(0, 0, 255)",
    )));
    assert_eq!(
        runs.iter().map(|r| r.0).collect::<Vec<_>>(),
        [BLUE, RED, BLACK]
    );
    assert_eq!(offset(runs[0].1, runs[2].1), (4.0, 5.0));
    assert_eq!(offset(runs[1].1, runs[2].1), (1.0, 1.0));
}

#[test]
fn a_blurred_shadow_is_drawn_in_a_blur_layer_of_half_the_radius() {
    let commands = paint(&page("0 0 4px rgb(255, 0, 0)"));
    let blurred =
        |c: &RenderCommand| matches!(c, RenderCommand::PushLayer(l) if l.filter.is_some());
    let layer = commands.iter().position(blurred).expect("a filter layer");
    let RenderCommand::PushLayer(l) = &commands[layer] else {
        unreachable!()
    };
    let filter = format!("{:?}", l.filter);
    assert!(
        filter.contains("GaussianBlur") && filter.contains("std_deviation: 2.0"),
        "{filter}"
    );
    let red = |c: &RenderCommand| matches!(c, RenderCommand::GlyphRun(g) if matches!(&g.brush, Paint::Solid(c) if c.components == RED));
    assert!(red(&commands[layer + 1]));
    assert!(matches!(commands[layer + 2], RenderCommand::PopLayer));
    assert_eq!(runs(&commands).last().map(|r| r.0), Some(BLACK));
}

#[test]
fn none_paints_the_text_alone() {
    let commands = paint(&page("none"));
    assert_eq!(
        runs(&commands).iter().map(|r| r.0).collect::<Vec<_>>(),
        [BLACK]
    );
}
