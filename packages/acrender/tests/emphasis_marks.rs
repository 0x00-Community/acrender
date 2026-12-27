//! acrender: the marks of `text-emphasis`
mod support;

use acde_scene::{Paint, RenderCommand, Scene};

const RED: [f32; 4] = [1.0, 0.0, 0.0, 1.0];

type Places = Vec<(f32, f32)>;

/// The places of the glyphs of `text`, 40px high and with `css`, and those of its marks
fn glyphs(css: &str, text: &str) -> (Places, Places) {
    let html = format!(
        "<meta charset=utf-8><style>#t {{ font: 40px/100px monospace; color: black; white-space: pre; \
         text-emphasis: 'x' red; {css} }}</style><div id=t>{text}</div>"
    );
    let mut doc = support::resolved(&html);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    let (mut own, mut marks) = (Vec::new(), Vec::new());
    for command in &scene.commands {
        if let RenderCommand::GlyphRun(run) = command
            && let Paint::Solid(color) = &run.brush
        {
            let of_run = run.glyphs.iter().map(|glyph| (glyph.x, glyph.y));
            match run.font_size == 20.0 {
                true => {
                    assert_eq!(color.components, RED);
                    marks.extend(of_run);
                }
                false => own.extend(of_run),
            }
        }
    }
    (own, marks)
}

fn near(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.1
}

#[test]
fn each_character_has_its_mark_in_its_middle() {
    let (text, marks) = glyphs("", "xx, x");
    assert_eq!((text.len(), marks.len()), (5, 3));
    let advance = text[1].0 - text[0].0;
    for (mark, of) in marks.iter().zip([text[0], text[1], text[4]]) {
        // (an "x" half as wide in the middle of one)
        assert!(near(mark.0, of.0 + advance / 4.0), "{mark:?} {of:?}");
        assert!(
            (-45.0..=-30.0).contains(&(mark.1 - of.1)),
            "{mark:?} {of:?}"
        );
    }
    let (text, marks) = glyphs("text-emphasis-position: under right", "x");
    assert!(
        (15.0..=35.0).contains(&(marks[0].1 - text[0].1)),
        "{marks:?}"
    );
    let (text, marks) = glyphs("letter-spacing: 10px", "xx");
    assert!(near(marks[1].0, text[1].0 + advance / 4.0), "{marks:?}");
}

#[test]
fn only_the_text_of_the_element_has_its_marks() {
    let none = "<b style='text-emphasis: none; font-weight: inherit'>xx</b>";
    let (text, marks) = glyphs("", &format!("x{none}x"));
    assert_eq!((text.len(), marks.len()), (4, 2));
    assert!(
        near(marks[1].0 - marks[0].0, text[3].0 - text[0].0),
        "{marks:?}"
    );
    assert_eq!(glyphs("text-emphasis: none", "xx").1, []);
    assert_eq!(glyphs("visibility: hidden", "xx").1, []);
    // the shadow of the text is one of its marks too
    assert_eq!(glyphs("text-shadow: 1px 1px red", "x").1.len(), 2);
}
