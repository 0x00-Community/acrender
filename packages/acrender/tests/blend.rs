//! acrender: `mix-blend-mode`, `background-blend-mode` and what keeps them from what is behind: the
//! layers they are painted in, as Chrome 159's pictures of the same boxes come out.

mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::{Attribute, BaseDocument, NodeId, QualName, local_name, ns};
use kurbo::Shape as _;
use peniko::{BlendMode, Compose, Mix};

const CSS: &str = "body { margin: 0; font: 20px/30px monospace; color: rgb(0, 0, 9) } \
    div { width: 100px; height: 40px } \
    .y { background: rgb(9, 9, 0) } .c { background: rgb(0, 9, 9); width: 50px } \
    .m { mix-blend-mode: multiply }";

fn load(html: &str) -> BaseDocument {
    let html = format!("<style>{CSS}</style>{html}");
    let mut doc = support::load(&html, support::config(400, 300, 1.0, None));
    doc.resolve(0.0);
    doc
}

fn name(blend: BlendMode) -> String {
    match (blend.mix, blend.compose) {
        (Mix::Normal, Compose::SrcOver) => "normal".into(),
        (Mix::Normal, compose) => format!("{compose:?}"),
        (mix, _) => format!("{mix:?}"),
    }
}

/// The layers and what is drawn in them: `Multiply[…]`, with `|50%` after a name for an opacity;
/// clips are `(…)`
fn painted(doc: &mut BaseDocument) -> String {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 400, 300, 0, 0);
    let (mut out, mut ends) = (Vec::new(), Vec::new());
    for command in &scene.commands {
        match command {
            RenderCommand::PushLayer(layer) => {
                let alpha = (layer.alpha * 100.0).round();
                let faded = match alpha {
                    100.0 => String::new(),
                    _ => format!("|{alpha}%"),
                };
                let filter = layer.filter.as_ref().map_or("", |_| "|filter");
                out.push(format!("{}{faded}{filter}[", name(layer.blend)));
                ends.push("]");
            }
            RenderCommand::PushClipLayer(_) => {
                out.push("(".into());
                ends.push(")");
            }
            RenderCommand::PopLayer => out.push(ends.pop().unwrap().into()),
            RenderCommand::Fill(fill) => {
                assert!(fill.shape.bounding_box().area() > 0.0);
                out.push(match &fill.brush {
                    Paint::Solid(color) => {
                        let color = color.to_rgba8();
                        match (color.r, color.g, color.b) {
                            (9, 9, 0) => "yellow".into(),
                            (0, 9, 9) => "cyan".into(),
                            other => format!("{other:?}"),
                        }
                    }
                    _ => "image".into(),
                });
            }
            RenderCommand::GlyphRun(_) => out.push("text".into()),
            _ => {}
        }
    }
    out.join(" ").replace("[ ", "[").replace(" ]", "]")
}

fn of(html: &str) -> String {
    painted(&mut load(html))
}

#[test]
fn an_element_blends_with_its_stacking_context() {
    assert_eq!(
        of("<div class='y m'></div>"),
        "normal[Multiply[yellow]]",
        "the page is a group where it has no color of its own"
    );
    assert_eq!(
        of("<body style='background: rgb(9, 9, 9)'><div class='y m'></div>"),
        "(9, 9, 9) Multiply[yellow]"
    );
    let within = |style: &str| {
        let html = format!("<div class=y style='{style}'><div class='c m'></div></div>");
        of(&html)
    };
    assert_eq!(within(""), "normal[yellow Multiply[cyan]]");
    assert_eq!(
        within("isolation: isolate"),
        "normal[yellow Multiply[cyan]]"
    );
    assert_eq!(within("opacity: 0.5"), "normal|50%[yellow Multiply[cyan]]");
    assert_eq!(
        within("transform: scale(2)"),
        "normal[yellow Multiply[cyan]]"
    );
    assert_eq!(
        within("mix-blend-mode: screen"),
        "normal[Screen[yellow Multiply[cyan]]]"
    );
}

#[test]
fn how_an_element_blends_comes_after_its_opacity_filter_and_clip() {
    let styled = |style: &str| of(&format!("<div class='y m' style='{style}'></div>"));
    assert_eq!(styled("opacity: 0.5"), "normal[Multiply|50%[yellow]]");
    assert_eq!(
        styled("filter: invert(1)"),
        "normal[Multiply|filter[yellow]]"
    );
    assert_eq!(
        styled("clip-path: circle(10px)"),
        "normal[Multiply[normal[yellow]]]"
    );
    assert_eq!(
        styled("mix-blend-mode: plus-lighter"),
        "normal[PlusLighter[yellow]]"
    );
    assert_eq!(styled("mix-blend-mode: normal"), "yellow");
}

#[test]
fn a_span_that_blends_or_is_filtered_is_painted_as_one() {
    let span = |style: &str| {
        of(&format!(
            "<div class=y>a <span style='{style}'>b</span></div>"
        ))
    };
    assert_eq!(span(""), "yellow text text");
    assert_eq!(
        span("mix-blend-mode: difference"),
        "normal[yellow text Difference[text]]"
    );
    assert_eq!(span("filter: invert(1)"), "yellow text normal|filter[text]");
    let html = "<div class=y><span style='isolation: isolate'>a<span class=m>b</span></span></div>";
    assert_eq!(of(html), "normal[yellow normal[text Multiply[text]]]");
}

#[test]
fn the_layers_of_a_background_blend_with_those_under_them_and_nothing_else() {
    let red = "linear-gradient(red, red)";
    let blend = |modes: &str| {
        let images =
            format!("background: {red}, {red} rgb(9, 9, 0); background-blend-mode: {modes}");
        of(&format!("<div style='{images}'></div>"))
    };
    assert_eq!(blend("normal"), "yellow ( image ) ( image )");
    assert_eq!(
        blend("multiply, screen"),
        "normal[yellow Screen[image] Multiply[image]]"
    );
    assert_eq!(
        blend("multiply, normal"),
        "normal[yellow ( image ) Multiply[image]]"
    );
}

#[test]
fn a_blend_mode_that_changes_is_painted_as_if_it_had_always_been() {
    let styles = [
        "",
        "mix-blend-mode: multiply",
        "mix-blend-mode: screen",
        "filter: invert(1)",
        "opacity: 0.5",
        "isolation: isolate",
        "background-blend-mode: multiply",
        "",
    ];
    for tag in ["div", "span"] {
        let html = |style: &str| {
            format!("<div class=y>a <{tag} id=x style='{style}'>b<i class=m>c</i></{tag}></div>")
        };
        let mut doc = load(&html(styles[0]));
        let x: NodeId = doc.get_element_by_id("x").unwrap();
        for style in &styles[1..] {
            let attribute = Attribute {
                name: QualName::new(None, ns!(), local_name!("style")),
                value: style.to_string(),
            };
            doc.mutate()
                .set_attribute(x, attribute.name, &attribute.value);
            doc.resolve(0.0);
            assert_eq!(painted(&mut doc), of(&html(style)), "{tag} {style}");
        }
    }
}
