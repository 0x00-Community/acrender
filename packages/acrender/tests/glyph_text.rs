//! acrender: a printed document's glyph runs carry the text they show (`acde_scene::GlyphText`), so its PDF gives
//! copy and search the source text, ligatures included, as Chrome's PDFs do (`pdftotext` of Chrome 158's
//! `Page.printToPDF` gives `office difficult flow` and `The strict act` where cmap-only text gave `oﬃce` and `ﬆri a`).

mod support;

use acde_scene::{GlyphRunCommand, RenderCommand, Scene};
use acdom::Printing;

const LIGATURES: &str = "font-family: 'Helvetica Neue', 'DejaVu Sans', sans-serif";

fn runs(html: &str, printing: Option<Printing>) -> Vec<GlyphRunCommand> {
    let mut doc = support::resolved(html);
    doc.set_printing(printing);
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, &mut doc, 1.0, 800, 600, 0, 0);
    scene
        .commands
        .into_iter()
        .filter_map(|c| match c {
            RenderCommand::GlyphRun(run) => Some(run),
            _ => None,
        })
        .collect()
}

/// The text a run shows, glyph by glyph in drawing order, each cluster once
fn shown(run: &GlyphRunCommand) -> String {
    let text = run.text.as_ref().expect("the run carries its text");
    let mut out = String::new();
    let mut last = None;
    for (index, range) in text.clusters.iter().enumerate() {
        if last != Some(range) {
            out.push_str(text.of(index).unwrap());
        }
        last = Some(range);
    }
    out
}

const PRINTED: Option<Printing> = Some(Printing { backgrounds: false });

fn page(style: &str, text: &str) -> String {
    format!("<body style=\"margin:0\"><p style=\"font-size: 28px; {style}\">{text}</p></body>")
}

#[test]
fn printed_runs_give_back_their_source_text_glyph_by_glyph() {
    let runs = runs(&page(LIGATURES, "office difficult flow affluent"), PRINTED);
    assert!(!runs.is_empty());
    let text: String = runs.iter().map(shown).collect();
    assert_eq!(text, "office difficult flow affluent");
    for run in &runs {
        let glyph_text = run.text.as_ref().unwrap();
        assert_eq!(glyph_text.clusters.len(), run.glyphs.len());
    }
}

/// Where the font joins letters into one glyph, that glyph's text is all the letters (on macOS Helvetica Neue has
/// `ffi`, `ffl`, `fi`, `fl`; elsewhere DejaVu Sans has `fi` and `fl`)
#[test]
fn a_ligature_glyph_shows_every_letter_it_joins() {
    let runs = runs(&page(LIGATURES, "office difficult flow affluent"), PRINTED);
    let joined: Vec<&str> = runs
        .iter()
        .flat_map(|run| {
            let text = run.text.as_ref().unwrap();
            (0..run.glyphs.len()).filter_map(move |i| text.of(i).filter(|t| t.chars().count() > 1))
        })
        .collect();
    for letters in &joined {
        assert!(
            ["ffi", "ffl", "ff", "fi", "fl"].contains(letters),
            "{joined:?}"
        );
    }
    if cfg!(target_os = "macos") {
        assert!(
            joined.contains(&"ffi") && joined.contains(&"fl"),
            "Helvetica Neue joins them: {joined:?}"
        );
    }
}

#[test]
fn right_to_left_runs_map_glyphs_in_drawing_order() {
    let runs = runs(
        &page("direction: rtl", "\u{5e9}\u{5dc}\u{5d5}\u{5dd} abc"),
        PRINTED,
    );
    let mut hebrew = String::new();
    for run in &runs {
        let glyph_text = run.text.as_ref().unwrap();
        assert_eq!(glyph_text.clusters.len(), run.glyphs.len());
        if glyph_text.text.contains('\u{5e9}') {
            hebrew = shown(run);
        }
    }
    let logical: String = hebrew.chars().rev().collect();
    assert!(
        logical.contains("\u{5e9}\u{5dc}\u{5d5}\u{5dd}"),
        "{hebrew:?}"
    );
}

#[test]
fn on_screen_and_for_shadows_runs_carry_no_text() {
    assert!(
        runs(&page("", "office"), None)
            .iter()
            .all(|run| run.text.is_none())
    );
    let printed = runs(&page("text-shadow: 2px 2px red", "office"), PRINTED);
    assert_eq!(printed.len(), 2, "the shadow, then the text");
    assert!(printed[0].text.is_none());
    assert_eq!(shown(&printed[1]), "office");
}

#[test]
fn form_values_placeholders_and_list_markers_carry_their_text() {
    let html = "<body style=\"margin:0\"><input value=\"office\"><input placeholder=\"flow\">\
                <ul style=\"list-style-position: outside\"><li>item</li></ul></body>";
    let texts: Vec<String> = runs(html, PRINTED).iter().map(shown).collect();
    for want in ["office", "flow", "item"] {
        assert!(texts.iter().any(|t| t == want), "{want}: {texts:?}");
    }
    assert!(
        texts.iter().any(|t| t == "\u{2022}"),
        "the bullet: {texts:?}"
    );
}
