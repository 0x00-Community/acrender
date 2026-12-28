//! acrender: selected text in the colours of the page's `::selection` rules. What is expected is
//! what Chrome 159 shows for the same pages
mod support;

use acde_scene::{Paint, RenderCommand, Scene};
use acdom::{BaseDocument, LocalName, QualName, ns};
use kurbo::Shape as _;
use std::collections::HashSet;

type Rgb = (u8, u8, u8);

const DEFAULT: Rgb = (180, 213, 255);
const BLACK: Rgb = (0, 0, 0);
const RED: Rgb = (255, 0, 0);
const BLUE: Rgb = (0, 0, 255);
const GREY: Rgb = (230, 230, 230);
const YELLOW: Rgb = (255, 230, 150);

fn page(css: &str, body: &str) -> BaseDocument {
    let base = "body { margin: 0; font: 20px/30px sans-serif; color: black } p { margin: 0 }";
    support::resolved(&format!("<!DOCTYPE html><style>{base} {css}</style>{body}"))
}

fn commands(doc: &mut BaseDocument) -> Vec<RenderCommand> {
    let mut scene = Scene::new();
    acrender::paint_scene(&mut scene, doc, 1.0, 800, 600, 0, 0);
    scene.commands
}

fn rgb(paint: &Paint) -> Rgb {
    match paint {
        Paint::Solid(color) => {
            let c = color.to_rgba8();
            (c.r, c.g, c.b)
        }
        _ => panic!("not a colour: {paint:?}"),
    }
}

/// The highlights (colour and extent) and the glyph runs (colour and number of glyphs)
#[derive(Debug, PartialEq)]
struct Seen {
    highlights: Vec<Rgb>,
    glyphs: Vec<(Rgb, usize)>,
}

fn seen(commands: &[RenderCommand]) -> Seen {
    let mut seen = Seen {
        highlights: Vec::new(),
        glyphs: Vec::new(),
    };
    for command in commands {
        match command {
            RenderCommand::Fill(fill) if fill.shape.bounding_box().width() < 700.0 => {
                seen.highlights.push(rgb(&fill.brush));
            }
            RenderCommand::GlyphRun(run) => {
                seen.glyphs.push((rgb(&run.brush), run.glyphs.len()));
            }
            _ => {}
        }
    }
    seen
}

/// What shows of `<p id=t>abcdef</p>` with the text from `b` to `d` selected
fn selected(css: &str) -> Seen {
    let mut doc = page(css, "<p id=t>abcdef</p>");
    let node = support::by_id(&doc, "t");
    doc.set_text_selection(node, 1, node, 4);
    seen(&commands(&mut doc))
}

fn expect(css: &str, highlight: Option<Rgb>, glyphs: &[(Rgb, usize)]) {
    let wanted = Seen {
        highlights: highlight.into_iter().collect(),
        glyphs: glyphs.to_vec(),
    };
    assert_eq!(selected(css), wanted, "{css}");
}

#[test]
fn declared_colours_take_the_place_of_the_default_highlight() {
    expect("", Some(DEFAULT), &[(BLACK, 6)]);
    expect(
        "::selection { background: rgb(255, 230, 150); color: red }",
        Some(YELLOW),
        &[(BLACK, 3), (RED, 3)],
    );
    // a background alone keeps the text's colour, a colour alone has no background
    let background = "p::selection { background: rgb(230, 230, 230) }";
    expect(background, Some(GREY), &[(BLACK, 3), (BLACK, 3)]);
    let color = "p::selection { color: rgb(0, 0, 255) }";
    expect(color, None, &[(BLACK, 3), (BLUE, 3)]);
    expect(
        "p::selection { background: none }",
        None,
        &[(BLACK, 3), (BLACK, 3)],
    );
    // over the colour the glyphs are filled with
    let filled =
        "p { -webkit-text-fill-color: red } p::selection { color: blue; background: none }";
    expect(filled, None, &[(RED, 3), (BLUE, 3)]);
}

#[test]
fn what_cannot_be_selected_shows_no_highlight() {
    expect("p { user-select: none }", None, &[(BLACK, 6)]);
    expect("p { interactivity: inert }", None, &[(BLACK, 6)]);
    expect("body { user-select: none }", None, &[(BLACK, 6)]);
    let again = "body { user-select: none } p { user-select: text }";
    expect(again, Some(DEFAULT), &[(BLACK, 6)]);
    let styled = "p { user-select: none } p::selection { color: red }";
    expect(styled, None, &[(BLACK, 6)]);
    // what is editable can be selected whatever it says
    let none = "p { user-select: none }";
    let mut doc = page(none, "<div contenteditable><p id=t>abcdef</p></div>");
    let node = support::by_id(&doc, "t");
    doc.set_text_selection(node, 1, node, 4);
    assert_eq!(seen(&commands(&mut doc)).highlights, [DEFAULT]);
}

#[test]
fn highlights_inherit_along_the_elements_property_by_property() {
    let css = "p::selection { background: rgb(255, 230, 150) } b { font-weight: 400 } \
               b::selection { color: red }";
    let mut doc = page(css, "<p id=t>ab<b>cd</b>ef</p>");
    let node = support::by_id(&doc, "t");
    doc.set_text_selection(node, 0, node, 6);
    let seen = seen(&commands(&mut doc));
    assert!(seen.highlights.iter().all(|c| *c == YELLOW), "{seen:?}");
    assert_eq!(seen.glyphs, [(BLACK, 2), (RED, 2), (BLACK, 2)]);
}

#[test]
fn the_shadows_of_selected_text_are_the_highlights() {
    let own = "p { text-shadow: 1px 1px red }";
    expect(own, Some(DEFAULT), &[(RED, 6), (BLACK, 6)]);
    let none = format!("{own} p::selection {{ background: rgb(230, 230, 230) }}");
    expect(&none, Some(GREY), &[(RED, 6), (BLACK, 3), (BLACK, 3)]);
    // shadows alone leave the default highlight
    let other = format!("{own} p::selection {{ text-shadow: 1px 1px blue }}");
    expect(
        &other,
        Some(DEFAULT),
        &[(RED, 6), (BLUE, 3), (BLACK, 3), (BLACK, 3)],
    );
    // the text's own are under what is behind it
    for css in [own, &none] {
        let kinds: Vec<char> = named(css, &[], Some((1, 4))).iter().map(|p| p.0).collect();
        assert_eq!(kinds[..3], ['a', '#', 'a'], "{css}");
    }
}

#[test]
fn an_underline_is_in_the_colour_of_the_selected_text_under_it() {
    let css = "p { text-decoration: underline; text-decoration-skip-ink: none } \
               p::selection { color: red }";
    let mut doc = page(css, "<p id=t>abcdef</p>");
    let node = support::by_id(&doc, "t");
    doc.set_text_selection(node, 1, node, 4);
    let mut lines: Vec<(Rgb, f64, f64)> = commands(&mut doc)
        .iter()
        .filter_map(|c| match c {
            RenderCommand::Stroke(s) => {
                let bounds = s.shape.bounding_box();
                Some((rgb(&s.brush), bounds.x0, bounds.x1))
            }
            _ => None,
        })
        .collect();
    lines.sort_by(|a, b| a.1.total_cmp(&b.1));
    let colours: Vec<Rgb> = lines.iter().map(|l| l.0).collect();
    assert_eq!(colours, [BLACK, RED, BLACK], "{lines:?}");
    assert!((lines[0].2 - lines[1].1).abs() < 0.01 && (lines[1].2 - lines[2].1).abs() < 0.01);
}

/// The highlight goes on for a space where the selection goes on after the end of the text
#[test]
fn a_selection_that_goes_on_shows_a_space_at_the_end_of_the_text() {
    let mut doc = page("p { width: max-content }", "<p id=a>ab</p><p id=b>ab</p>");
    let (a, b) = (support::by_id(&doc, "a"), support::by_id(&doc, "b"));
    let width = f64::from(doc.get_node(a).unwrap().final_layout().size.width);
    doc.set_text_selection(a, 0, b, 2);
    let widths: Vec<f64> = commands(&mut doc)
        .iter()
        .filter_map(|c| match c {
            RenderCommand::Fill(f) if rgb(&f.brush) == DEFAULT => {
                Some(f.shape.bounding_box().width())
            }
            _ => None,
        })
        .collect();
    assert_eq!(widths.len(), 2, "{widths:?}");
    assert!(
        widths[0] > width + 3.0 && widths[0] < width + 9.0,
        "{widths:?}"
    );
    assert!((widths[1] - width).abs() < 1.0, "{widths:?}");
}

/// The cached paint follows a `::selection` rule that comes to apply and changes nothing else
#[test]
fn the_cached_paint_follows_the_rules_of_the_selection() {
    let rule = ".a::selection { background: rgb(230, 230, 230) }";
    let mut doc = page(rule, "<p id=t>abcdef</p>");
    let node = support::by_id(&doc, "t");
    doc.set_text_selection(node, 1, node, 4);
    let mut cache = acrender::PaintCache::default();
    let mut painted = |doc: &mut BaseDocument| {
        let (mut scene, mut pieces) = (Scene::new(), Vec::new());
        let (size, none) = ((1.0, 800, 600), HashSet::new());
        acrender::paint_scene_cached(&mut scene, &mut pieces, doc, size, &mut cache, true, &none);
        let commands = pieces
            .iter()
            .flat_map(|p| p.commands[p.range.clone()].iter().cloned());
        let commands: Vec<_> = scene.commands.iter().cloned().chain(commands).collect();
        seen(&commands).highlights
    };
    assert_eq!(painted(&mut doc), [DEFAULT]);
    let class = QualName::new(None, ns!(), LocalName::from("class"));
    doc.mutate().set_attribute(node, class, "a");
    doc.resolve(0.0);
    assert_eq!(painted(&mut doc), [GREY]);
}

/// What is painted of a page whose `<p id=t>abcdef</p>` is highlighted by those names, in order: what is
/// behind the text (`#`), its glyphs (`a`) and its lines (`_`), with the letters they are from and to
fn named(
    css: &str,
    names: &[(&str, &[(usize, usize)])],
    selected: Option<(usize, usize)>,
) -> Vec<(char, Rgb, usize, usize)> {
    let css =
        format!("p {{ font-family: monospace; width: 6ch; text-decoration-skip-ink: none }} {css}");
    let mut doc = page(&css, "<p id=t>abcdef</p>");
    let node = support::by_id(&doc, "t");
    let letter = f64::from(doc.get_node(node).unwrap().final_layout().size.width) / 6.0;
    let place = |x: f64| (x / letter).round() as usize;
    let highlight = |(name, ranges): &(&str, &[(usize, usize)])| acdom::TextHighlight {
        name: (*name).into(),
        ranges: ranges.iter().map(|&(from, to)| (node, from, to)).collect(),
    };
    doc.set_text_highlights(names.iter().map(highlight).collect());
    if let Some((from, to)) = selected {
        doc.set_text_selection(node, from, node, to);
    }
    let commands = commands(&mut doc);
    let painted = commands.iter().filter_map(|command| match command {
        RenderCommand::Fill(fill) if fill.shape.bounding_box().width() < 700.0 => {
            let bounds = fill.shape.bounding_box();
            Some(('#', rgb(&fill.brush), place(bounds.x0), place(bounds.x1)))
        }
        RenderCommand::GlyphRun(run) => {
            let first = place(f64::from(run.glyphs.first()?.x));
            let last = place(f64::from(run.glyphs.last()?.x));
            Some(('a', rgb(&run.brush), first, last + 1))
        }
        RenderCommand::Stroke(line) => {
            let bounds = line.shape.bounding_box();
            Some(('_', rgb(&line.brush), place(bounds.x0), place(bounds.x1)))
        }
        _ => None,
    });
    painted.collect()
}

#[test]
fn named_highlights_have_the_look_of_their_rules() {
    let css = "::highlight(x) { background: rgb(255, 230, 150) } p::highlight(y) { color: red }";
    let both: &[(&str, &[(usize, usize)])] = &[("x", &[(1, 3)]), ("y", &[(4, 6)])];
    assert_eq!(
        named(css, both, None),
        [
            ('#', YELLOW, 1, 3),
            ('a', BLACK, 0, 4),
            ('a', BLACK, 1, 3),
            ('a', RED, 4, 6)
        ]
    );
    assert_eq!(named(css, &[("z", &[(1, 3)])], None), [('a', BLACK, 0, 6)]);
    assert_eq!(named("", both, None), [('a', BLACK, 0, 6)]);
}

/// The last of those on a letter that gives it a colour does so, and each is painted over the one before
#[test]
fn highlights_on_the_same_text_are_painted_one_over_the_other() {
    let css = "::highlight(x) { background: rgb(255, 230, 150); color: blue } \
               ::highlight(y) { background: rgb(230, 230, 230); color: currentcolor } \
               ::highlight(z) { color: red }";
    let names: &[(&str, &[(usize, usize)])] =
        &[("x", &[(0, 4)]), ("y", &[(2, 5)]), ("z", &[(3, 6)])];
    let letters = [
        (BLUE, 0, 2),
        (BLUE, 2, 3),
        (RED, 3, 4),
        (RED, 4, 5),
        (RED, 5, 6),
    ];
    let letters = letters.map(|(color, from, to)| ('a', color, from, to));
    let mut wanted = vec![('#', YELLOW, 0, 4), ('#', GREY, 2, 5)];
    wanted.extend(letters);
    assert_eq!(named(css, names, None), wanted);
    let selected = named(css, &[("x", &[(0, 4)])], Some((2, 6)));
    assert_eq!(
        selected[..2],
        [('#', YELLOW, 0, 4), ('#', DEFAULT, 2, 6)],
        "the selection is over them"
    );
}

/// The shadows of the text are under what is behind it, those of a highlight over that
#[test]
fn a_named_highlight_leaves_the_text_its_shadows() {
    let css = "p { text-shadow: 1px 1px rgb(0, 0, 255) } \
               ::highlight(x) { background: rgb(255, 230, 150); text-shadow: 1px 1px red }";
    let painted = named(css, &[("x", &[(1, 3)])], None);
    let wanted = [
        ('a', BLUE, 0, 6),
        ('#', YELLOW, 1, 3),
        ('a', RED, 1, 3),
        ('a', BLACK, 0, 6),
        ('a', BLACK, 1, 3),
    ];
    assert_eq!(painted, wanted);
}

/// The lines of the text take the colour of the highlighted text, and the highlight has lines of its own
#[test]
fn a_named_highlight_draws_its_lines_and_colours_those_of_the_text() {
    let css = "p { text-decoration: underline green } ::highlight(x) { color: blue } \
               ::highlight(y) { text-decoration: line-through red }";
    let painted = named(css, &[("x", &[(0, 3)]), ("y", &[(2, 5)])], None);
    let lines: Vec<_> = painted
        .iter()
        .filter(|p| p.0 == '_')
        .map(|p| (p.1, p.2, p.3))
        .collect();
    let wanted = [
        ((0, 128, 0), 5, 6),
        (BLUE, 0, 3),
        (BLACK, 3, 5),
        (RED, 2, 5),
    ];
    assert_eq!(lines, wanted);
    let last = painted.last().map(|p| p.0);
    assert_eq!(last, Some('_'), "a line through the text is over it");
}

/// What several ranges of a name hold is painted once, and white space that a line ends with is not
#[test]
fn a_name_highlights_its_text_once_and_no_white_space_at_the_end_of_a_line() {
    let css = "::highlight(x) { background: rgb(255, 230, 150) }";
    let painted = named(css, &[("x", &[(3, 5), (1, 4), (0, 1)])], None);
    assert_eq!(
        painted,
        [('#', YELLOW, 0, 5), ('a', BLACK, 5, 6), ('a', BLACK, 0, 5)]
    );
    let css =
        "p { font: 20px monospace; width: 3ch } ::highlight(x) { background: rgb(255, 230, 150) }";
    let mut doc = page(css, "<p id=t>ab cde</p>");
    let node = support::by_id(&doc, "t");
    let name = "x".into();
    doc.set_text_highlights(vec![acdom::TextHighlight {
        name,
        ranges: vec![(node, 0, 6)],
    }]);
    let letter = f64::from(doc.get_node(node).unwrap().final_layout().size.width) / 3.0;
    let behind = commands(&mut doc)
        .into_iter()
        .filter_map(|command| match command {
            RenderCommand::Fill(fill) if rgb(&fill.brush) == YELLOW => {
                Some((fill.shape.bounding_box().width() / letter).round())
            }
            _ => None,
        });
    assert_eq!(behind.collect::<Vec<_>>(), [2.0, 3.0]);
}

/// Highlighted text has the outlines its highlight says, not those of the text, but under the default look
#[test]
fn text_that_a_rule_highlights_has_no_outlines() {
    let css = "p { -webkit-text-stroke: 1px red } ::highlight(y) { -webkit-text-stroke: 1px blue; \
               -webkit-text-fill-color: red } ::highlight(x) { color: rgb(255, 230, 150) }";
    let names: &[(&str, &[(usize, usize)])] = &[("x", &[(0, 2)]), ("y", &[(2, 4)])];
    let wanted = [
        ('a', BLACK, 4, 6),
        ('a', RED, 4, 6),
        ('a', YELLOW, 0, 2),
        ('a', BLACK, 2, 4),
    ];
    assert_eq!(named(css, names, None), wanted);
    let selected = named(css, &[], Some((0, 6)));
    assert_eq!(
        selected,
        [('#', DEFAULT, 0, 6), ('a', BLACK, 0, 6), ('a', RED, 0, 6)]
    );
}

/// `currentcolor` in a highlight without a colour of its own is that of the text with those under it
#[test]
fn a_highlight_paints_in_the_colour_that_the_text_has_under_it() {
    let css = "p { color: red } ::highlight(x) { color: blue } \
               ::highlight(y) { background: currentcolor; text-decoration: underline }";
    let names: &[(&str, &[(usize, usize)])] = &[("x", &[(0, 3)]), ("y", &[(1, 5)])];
    let behind = |painted: &[(char, Rgb, usize, usize)], kind| -> Vec<_> {
        let pieces = painted.iter().filter(|piece| piece.0 == kind);
        pieces
            .map(|&(_, color, from, to)| (color, from, to))
            .collect()
    };
    let painted = named(css, names, None);
    assert_eq!(behind(&painted, '#'), [(BLUE, 1, 3), (RED, 3, 5)]);
    assert_eq!(behind(&painted, '_'), [(BLUE, 1, 3), (RED, 3, 5)]);
    let css =
        "p { color: red } ::highlight(x) { color: blue } ::selection { background: currentcolor }";
    let painted = named(css, &[("x", &[(2, 4)])], Some((1, 6)));
    let wanted = [(RED, 1, 2), (BLUE, 2, 4), (RED, 4, 6)];
    assert_eq!(behind(&painted, '#'), wanted);
}

#[test]
fn what_is_behind_a_selection_ends_at_whole_pixels() {
    for css in ["", "::selection { background: lime }"] {
        let css = format!("p {{ position: relative; left: 0.3px; top: 0.4px }} {css}");
        let mut doc = page(&css, "<p id=t>abc<b>de</b>f</p>");
        let node = support::by_id(&doc, "t");
        doc.set_text_selection(node, 1, node, 5);
        let mut edges = Vec::new();
        for command in commands(&mut doc) {
            if let RenderCommand::Fill(fill) = command
                && fill.shape.bounding_box().width() < 700.0
            {
                let bounds = fill
                    .transform
                    .transform_rect_bbox(fill.shape.bounding_box());
                edges.extend([bounds.x0, bounds.y0, bounds.x1, bounds.y1]);
            }
        }
        assert!(!edges.is_empty());
        let uneven = |edge: &f64| (edge - edge.round()).abs() > 1e-6;
        assert!(!edges.iter().any(uneven), "{edges:?}");
    }
}

#[test]
fn a_selected_line_break_is_as_wide_as_a_space_and_at_the_end_of_its_text() {
    let across = |css: &str| {
        let css = format!("p {{ font-family: monospace; white-space: pre; width: 200px; {css} }}");
        let mut doc = page(&css, "<p id=t>ab\n\nc</p>");
        let node = support::by_id(&doc, "t");
        doc.set_text_selection(node, 0, node, 5);
        let letter = doc.zero_advance(node);
        let fills = commands(&mut doc)
            .into_iter()
            .filter_map(|command| match command {
                RenderCommand::Fill(fill) if fill.shape.bounding_box().width() < 150.0 => {
                    let bounds = fill.shape.bounding_box();
                    Some([bounds.x0 / letter, bounds.x1 / letter].map(|x| (x * 10.0).round()))
                }
                _ => None,
            });
        fills.collect::<Vec<_>>()
    };
    assert_eq!(across(""), [[0.0, 30.0], [0.0, 10.0], [0.0, 10.0]]);
    let right = across("direction: rtl");
    let widths: Vec<_> = right.iter().map(|[x0, x1]| x1 - x0).collect();
    assert_eq!(widths, [30.0, 10.0, 10.0]);
    assert!(right.iter().all(|x| x[1] == right[0][1]), "{right:?}");
}
