mod autospace; // acrender
mod balance; // acrender
mod bidi; // acrender
pub(super) mod boxes;
mod breaks; // acrender
mod build;
mod clamp; // acrender
mod clones; // acrender
mod ellipsis; // acrender
mod emphasis; // acrender
mod first_line; // acrender
#[cfg(feature = "floats")]
mod floats; // acrender
mod hyphens; // acrender
mod initial_letter; // acrender
mod justify; // acrender
mod layout;
mod line_ends; // acrender
mod line_tops; // acrender
mod raised; // acrender
pub(crate) use line_tops::LinePart;
pub(crate) use raised::RaisedBoxes; // acrender // acrender
mod ruby; // acrender
#[cfg(feature = "floats")]
mod shapes; // acrender
mod spacing; // acrender
mod spans; // acrender
mod tabs; // acrender
mod vertical; // acrender

pub(crate) use boxes::{Scrolls, moved_by, overflow_reach}; // acrender
pub(crate) use build::{build_inline_layout_into, push_part};
pub(crate) use clamp::Asked; // acrender
pub use clones::{CloneSide, Clones, repeats_edges}; // acrender
pub use ellipsis::{CutLine, Kept}; // acrender
pub use emphasis::{Emphasis, EmphasisMark, takes_mark}; // acrender
pub use hyphens::SoftHyphens; // acrender
pub(crate) use initial_letter::{InitialLetter, initial_letter}; // acrender
#[cfg(test)]
pub(crate) use layout::ceil_to_layout_unit;
pub use ruby::Rubies; // acrender
pub(crate) use ruby::is_ruby; // acrender
#[cfg(feature = "floats")]
pub(crate) use shapes::FloatShapes; // acrender
pub(crate) use spacing::{Spacing, narrow_form}; // acrender
pub(crate) use tabs::Tab;
pub(crate) use vertical::combines; // acrender
pub use vertical::{InSquare, Upright, stands_on_middles};
pub(crate) use vertical::{Middles, with_vertical_forms}; // acrender

/// acrender: how much longer than its room a line may be (in device pixels, `scale` of which are a CSS
/// one), as in Chrome: rooms are cut to a whole 1/64 px, and a box of `3ch` has three digits on a line
pub(super) fn slack(scale: f32) -> f32 {
    scale / 64.0
}

/// acrender: where lines start that are aligned in a room longer by [`slack`], for what is aligned to
/// its other end or its middle to be where it is in the room itself, in device pixels
pub(super) fn before_slack(alignment: parley::Alignment, is_rtl: bool, scale: f32) -> f32 {
    use parley::Alignment;
    match alignment {
        Alignment::Center => -slack(scale) / 2.0,
        Alignment::Right => -slack(scale),
        Alignment::Start if is_rtl => -slack(scale),
        Alignment::End if !is_rtl => -slack(scale),
        Alignment::Start | Alignment::End | Alignment::Left | Alignment::Justify => 0.0,
    }
}

/// acrender: whether a line ends after `c`, whatever its room is, as Parley has it (one of the two
/// that end a line together is not in the text of a document)
pub(crate) fn ends_line(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn heights(css: &str) -> (f32, f32) {
        let html = format!(
            "<style>body {{ margin: 0 }} p {{ margin: 0; width: 40px; font: 10px/10px monospace }} {css}</style>\
             <p id=free>aaaa bbbb cccc dddd eeee</p><p id=clamped>aaaa bbbb cccc dddd eeee</p>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        let height = |name: &str| {
            let id: NodeId = doc
                .nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap();
            doc.nodes[id].final_layout().size.height
        };
        (height("free"), height("clamped"))
    }

    /// The places are those of Chrome 159: white space alone makes no line
    #[test]
    fn a_line_of_text_without_height_keeps_the_margins_around_it_apart() {
        let html = "<!doctype html><style>body { margin: 0; font: 10px/20px monospace } p { margin: 20px 0; font-size: 0; line-height: 0 }</style>\
            <div></div><p id=a>x</p><p id=b> </p><p id=c><span></span></p><p id=d>&nbsp;</p>\
            <p id=e style='font-size: 10px'>x</p><p id=f><b> </b></p><div id=end>a</div>";
        let config = DocumentConfig {
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let top = |id: &str| {
            let node = doc.get_element_by_id(id).unwrap();
            doc.nodes[node].absolute_position(0.0, 0.0).y
        };
        assert_eq!(
            ["a", "b", "c", "d", "e", "f", "end"].map(top),
            [20.0, 40.0, 40.0, 40.0, 60.0, 80.0, 80.0]
        );
    }

    #[test]
    fn an_ideographic_space_counts_at_the_end_of_a_line() {
        let of = |text: &str| {
            let html = format!(
                "<style>body {{ margin: 0 }} div {{ width: 240px; text-align: right; font: 20px/40px monospace }}</style>\
                 <div><b id=b>{text}</b></div>"
            );
            let config = DocumentConfig {
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                ..DocumentConfig::default()
            };
            let mut doc = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            let rects = doc.node_client_rects(doc.get_element_by_id("b").unwrap());
            let lines = rects.iter().map(|r| format!("{:.0} {:.0}", r.x, r.width));
            lines.collect::<Vec<_>>()
        };
        assert_eq!(of("ab"), ["216 24"]);
        assert_eq!(of("ab\u{3000}"), ["196 44"]);
        assert_eq!(of("ab\u{3000} "), ["196 44"], "a space after it is gone");
        assert_eq!(of("ab \u{3000}"), ["184 56"], "one before it is not");
        assert_eq!(
            of("ab\u{3000}<br>ab"),
            ["196 44", "216 24"],
            "before a line break"
        );
    }

    #[test]
    fn line_clamp_ends_the_box_after_its_lines() {
        let (free, clamped) = heights(
            "#clamped { display: -webkit-box; -webkit-box-orient: vertical; -webkit-line-clamp: 2; overflow: hidden }",
        );
        assert_eq!(free, 50.0);
        assert_eq!(clamped, 20.0);
        let (_, clamped) = heights("#clamped { line-clamp: 3 }");
        assert_eq!(clamped, 30.0);
        // `max-lines` alone (`continue: normal`) does not clamp
        let (_, clamped) = heights("#clamped { max-lines: 1 }");
        assert_eq!(clamped, 50.0);
    }

    /// The items of a flex row aligned on their baselines are laid out to measure the row, at its
    /// min-content width when that is what a box around it asks for. A box beside the row that
    /// changes has the boxes around both measured again while the row's own layout stays cached:
    /// its lines must not stay broken at the measured width (the "File name" label of Dopame's
    /// save dialog, one character a line)
    #[test]
    fn measuring_a_box_leaves_its_lines_as_its_layout_broke_them() {
        let html = "<style>body { margin: 0; font: 10px/10px monospace } \
                    #dialog { display: flex; flex-direction: column; width: 400px; max-height: 300px } \
                    #body { display: grid; gap: 4px } .input { width: 80px; height: 20px } #beside { min-width: 0 } \
                    #form { display: grid; grid-template-columns: auto 1fr } \
                    .field { display: flex; flex-direction: column; min-width: 0 } \
                    .head { display: flex; align-items: baseline; min-width: 0 }</style>\
                    <div id=dialog><div id=body><div id=form><div class=field><div class=head>\
                    <div id=label>aaaa bbbb cccc</div></div><div class=input></div></div>\
                    <div id=beside>x y</div></div></div></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        let label = |doc: &BaseDocument| {
            let node = &doc.nodes[doc.get_element_by_id("label").unwrap()];
            let lines = node.element_data().unwrap().inline_layout_data.as_deref();
            (lines.unwrap().layout.len(), node.final_layout().size.height)
        };
        doc.resolve(0.0);
        assert_eq!(label(&doc), (1, 10.0));
        let beside = doc.get_element_by_id("beside").unwrap();
        for style in ["height: 50px", "width: 100px", "font-size: 20px"] {
            let name = markup5ever::QualName::new(
                None,
                markup5ever::ns!(),
                markup5ever::local_name!("style"),
            );
            doc.mutate().set_attribute(beside, name, style);
            doc.resolve(0.0);
            assert_eq!(label(&doc), (1, 10.0), "beside: {style}");
        }
    }

    #[test]
    fn an_inline_block_narrower_than_its_only_box_keeps_that_box_baseline() {
        let html = "<style>body { margin: 0 } p { margin: 0; width: 200px; font: 10px/10px monospace } \
                    .o { display: inline-block; width: 16px } \
                    .i { display: inline-block; width: 24px; height: 24px }</style>\
                    <p id=direct>ab <span class=i>1</span> cd</p>\
                    <p id=nested>ab <span class=o id=outer><span class=i>1</span></span> cd</p>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let size = |name: &str| {
            let id: NodeId = doc
                .nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap();
            doc.nodes[id].final_layout().size
        };
        assert_eq!(size("outer").height, 24.0);
        assert_eq!(size("nested").height, size("direct").height);
    }

    /// Chrome 159 lays an out-of-flow box in a positioned inline span out in the rectangle from
    /// the padding box of the span's first fragment to that of its last (the end no earlier than
    /// the start, the sides as the span's `direction` has them), moved by the span's relative
    /// offsets; the span is its offset parent, its offsets from the span's first fragment, and the
    /// box reaches into its scroll container's overflow. The page is set in the test font, Go
    /// Mono, so that its lines break alike on every machine (Chrome 159 breaks them alike with Go
    /// Mono as a web font); the sides are taken from the span's fragments. The cell's label starts
    /// at its content edge, 19px in (acdom put its box at the cell's padding edge, 5px in, before)
    #[test]
    fn a_positioned_span_is_the_containing_block_of_the_boxes_in_it() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif } \
                    .box { padding: 10px 12px; border: 3px solid; width: 160px } \
                    .rel { position: relative; border: 2px solid; padding: 1px 4px } \
                    .all { position: absolute; left: 0; right: 0; top: 0; bottom: 0 } \
                    .sq { position: absolute; width: 8px; height: 8px } \
                    td { padding: 9px 14px; border: 3px solid }</style>\
                    <div class=box>lead text <span class=rel id=wrap>is on these lines<i class=all id=a1></i></span> tail</div>\
                    <div class=box>lead <span class=rel id=back>the rocks ox<i class=all id=a2></i></span></div>\
                    <div class=box dir=rtl>lead text <span class=rel id=rtl>is on these lines<i class=all id=a3></i></span> tail</div>\
                    <div class=box>xx <span class=rel id=out>out <span class=rel id=in>in<i class=all id=a4></i></span><i class=sq id=q4 style='right: 0; bottom: 0'></i></span></div>\
                    <div class=box>xx <span class=rel id=ib><b style='display: inline-block; width: 30px; height: 30px'><i class=all id=a5></i></b></span></div>\
                    <div class=box>aa <span class=rel id=moved style='left: 7px; top: 5px'>bb<i class=sq id=q6 style='left: 0; top: 0'></i></span></div>\
                    <div class=box id=scroller style='height: 40px; overflow: auto'>aa <span class=rel id=low>bb<i class=sq id=q7 style='top: 80px; left: 0'></i></span></div>\
                    <table><tr><td><span class=rel id=label style='border: 0; padding: 0 0 0 22px'><i class=sq id=q8 style='left: 0; top: 0'></i>label</span></td></tr></table>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = |name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        let rect = |name: &str| doc.get_client_bounding_rect(id(name)).unwrap();
        let fragments = |name: &str| doc.node_client_rects(id(name));
        let near = |got: f64, want: f64, what: &str| {
            assert!((got - want).abs() < 0.02, "{what}: {got} != {want}");
        };
        let area = |span: &str, border: f64, rtl: bool| {
            let f = fragments(span);
            let (first, last) = (f[0], f[f.len() - 1]);
            let (left, right) = match rtl {
                false => (first.x + border, last.x + last.width - border),
                true => (last.x + border, first.x + first.width - border),
            };
            let (left, right) = match rtl {
                false => (left, right.max(left)),
                true => (left.min(right), right),
            };
            [left, first.y + border, right, last.y + last.height - border]
        };
        let fills = |boxed: &str, span: &str, rtl: bool| {
            let [left, top, right, bottom] = area(span, 2.0, rtl);
            let r = rect(boxed);
            near(r.x, left, boxed);
            near(r.y, top, boxed);
            near(r.x + r.width, right, boxed);
            near(r.y + r.height, bottom, boxed);
        };
        assert_eq!(fragments("wrap").len(), 2);
        fills("a1", "wrap", false);
        let back = fragments("back");
        assert!(
            back[1].x + back[1].width < back[0].x,
            "the last line ends before the first starts"
        );
        fills("a2", "back", false);
        assert_eq!(rect("a2").width, 0.0);
        assert_eq!(fragments("rtl").len(), 2);
        fills("a3", "rtl", true);
        fills("a4", "in", false);
        let [_, _, right, bottom] = area("out", 2.0, false);
        let q4 = rect("q4");
        near(q4.x + q4.width, right, "q4 right");
        near(q4.y + q4.height, bottom, "q4 bottom");
        fills("a5", "ib", false);
        let [left, top, ..] = area("moved", 2.0, false);
        near(rect("q6").x, left, "q6 left");
        near(rect("q6").y, top, "q6 top");
        let [_, top, ..] = area("low", 2.0, false);
        let scroller = &doc.nodes[id("scroller")];
        let padding_edge = rect("scroller").y + 3.0;
        near(
            f64::from(scroller.scroll_height()),
            top + 80.0 + 8.0 - padding_edge,
            "scrollHeight",
        );
        let q8 = rect("q8");
        assert_eq!(
            (q8.x, q8.y),
            (19.0, rect("label").y),
            "in the label, not the cell"
        );

        let offsets = |name: &str| {
            let node = &doc.nodes[id(name)];
            let parent = node
                .offset_parent()
                .and_then(|p| p.attr(markup5ever::local_name!("id")).map(str::to_owned));
            let r = doc.offset_rect(node.id).unwrap();
            (parent, r.x.round(), r.y.round())
        };
        let first = |span: &str| fragments(span)[0];
        let (parent, left, top) = offsets("a1");
        assert_eq!(parent.as_deref(), Some("wrap"));
        assert_eq!((left, top), (2.0, 2.0));
        let (parent, left, _) = offsets("q4");
        assert_eq!(parent.as_deref(), Some("out"));
        assert_eq!(left, (rect("q4").x - first("out").x).round());
        let (parent, ..) = offsets("a4");
        assert_eq!(parent.as_deref(), Some("in"));
    }

    /// Chrome 159 draws a relatively positioned inline span, and all in it, moved by its offsets:
    /// its fragments, the boxes in it (an inline-block, an out-of-flow box at its static
    /// position), its offsets, and where it is hit. `left` wins over `right` (`right` in an RTL
    /// block), `top` over `bottom`; a percentage `top` is of the block's height when that is
    /// definite, `auto` when it is not; spans in spans move by both. Set in the bundled Go Mono,
    /// so the places are the same on any machine, and each page is compared with itself without
    /// the offsets (acdom drew every span where it would be without them)
    #[test]
    fn a_relatively_positioned_span_moves_with_all_in_it() {
        let page = |offsets: bool| {
            let css = match offsets {
                true => {
                    "#s1 { left: 7px; top: 5px } #s2 { right: 9px; bottom: 4px } \
                         #s3 { top: 50%; left: 10% } #s4 { top: 50% } #s5 { left: 2px; top: 3px } \
                         #s6 { left: 6px; top: 4px } #s7 { left: 3px; right: 100px; top: 4px; bottom: 100px } \
                         #s8 { left: 6px; right: 4px } #s9 { left: 11px; top: -6px } \
                         #s10 { left: 5px; top: 8px }"
                }
                false => "",
            };
            let html = format!(
                "<style>body {{ margin: 0; font: 16px/20px sans-serif }} div {{ width: 260px }} \
                 span {{ position: relative }} {css}</style>\
                 <div>aa <span id=s1>bbbb</span> cc</div>\
                 <div>aa <span id=s2>bbbb</span> cc</div>\
                 <div style='height: 60px'>aa <span id=s3>bbbb</span> cc</div>\
                 <div>aa <span id=s4>bbbb</span> cc</div>\
                 <div>aa <span id=s5>xx <span id=s6>tt</span></span> cc</div>\
                 <div>aa <span id=s7>bbbb</span> cc</div>\
                 <div dir=rtl>aa <span id=s8>bbbb</span> cc</div>\
                 <div style='width: 150px'>lead text <span id=s9>rocks on the six lines</span> tail</div>\
                 <div>aa <span id=s10>x<b id=ib style='display: inline-block; width: 20px; height: 12px'></b><i id=q style='position: absolute; width: 6px; height: 6px'></i>t</span> cc</div>"
            );
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..DocumentConfig::default()
            };
            let mut doc: BaseDocument = crate::test_html::load(&html, config);
            doc.resolve(0.0);
            doc
        };
        let (still, moved) = (page(false), page(true));
        let id = |doc: &BaseDocument, name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        let rects = |doc: &BaseDocument, name: &str| doc.node_client_rects(id(doc, name));
        for (name, dx, dy) in [
            ("s1", 7.0, 5.0),
            ("s2", -9.0, -4.0),
            ("s3", 26.0, 30.0),
            ("s4", 0.0, 0.0),
            ("s5", 2.0, 3.0),
            ("s6", 8.0, 7.0),
            ("s7", 3.0, 4.0),
            ("s8", -4.0, 0.0),
            ("s9", 11.0, -6.0),
            ("s10", 5.0, 8.0),
            ("ib", 5.0, 8.0),
            ("q", 5.0, 8.0),
        ] {
            let (from, to) = (rects(&still, name), rects(&moved, name));
            assert_eq!(from.len(), to.len(), "{name}");
            for (a, b) in from.iter().zip(&to) {
                assert_eq!((b.x - a.x, b.y - a.y), (dx, dy), "{name}: {a:?} -> {b:?}");
                assert_eq!((b.width, b.height), (a.width, a.height), "{name}");
            }
        }
        // an offset subtracts an origin worked out in f64 (a fragment's) from a box's place in
        // f32 (or another fragment's), so the two pages may differ by less than a layout unit
        let offsets = |doc: &BaseDocument, name: &str| {
            let r = doc.offset_rect(id(doc, name)).unwrap();
            (r.x, r.y)
        };
        let moved_by = |name: &str, (dx, dy): (f64, f64), what: &str| {
            let (a, b) = (offsets(&still, name), offsets(&moved, name));
            let (mx, my) = (b.0 - a.0, b.1 - a.1);
            assert!(
                (mx - dx).abs() < 1.0 / 128.0 && (my - dy).abs() < 1.0 / 128.0,
                "{what}: {a:?} -> {b:?}"
            );
        };
        moved_by("s1", (7.0, 5.0), "offsetLeft / offsetTop");
        moved_by("s6", (6.0, 4.0), "s6 from s5: its own offsets");
        moved_by("ib", (0.0, 0.0), "ib from s10, both moved");

        let first = rects(&moved, "s1")[0];
        let (x, y) = ((first.x + first.width / 2.0) as f32, (first.y + 9.0) as f32);
        assert_eq!(moved.element_from_point(x, y), Some(id(&moved, "s1")));
        let was = rects(&still, "s1")[0];
        let (x, y) = ((was.x + 2.0) as f32, (was.y + 3.0) as f32);
        assert_ne!(moved.element_from_point(x, y), Some(id(&moved, "s1")));
        let still_hit = still.element_from_point(x, y);
        assert_eq!(
            still_hit,
            Some(id(&still, "s1")),
            "it was there without the offsets"
        );
    }

    /// Chrome 159 leaves the collapsible white space a line ends with out of the line: no fragment
    /// of a wrapped span holds it (in an RTL block, where it hangs on the left, the first fragment
    /// is not stretched over it), a span with nothing else there gets an empty fragment where it
    /// was, and preserved white space hanging at a line's end (pre-wrap) is a fragment of its own.
    /// offsetLeft / offsetTop of a wrapped span are its first fragment's. Chrome's rects, in the
    /// same font (Go Mono), within two layout units (Chrome rounds each text item's width up to a
    /// layout unit, so it starts an RTL line's content up to a unit an item further left); acdom
    /// put the white space in the fragments, and offsetLeft at the bounding box
    #[test]
    fn white_space_a_line_ends_with_is_in_no_fragment() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif } \
             div { padding: 10px 12px; margin-bottom: 6px; width: 150px }</style>\
             <div>lead text <span id=a>rocks on the six lines</span> tail</div>\
             <div dir=rtl>lead text <span id=b>rocks on the six lines</span> tail</div>\
             <div style='white-space: pre-wrap'>lead text <span id=c>rocks on   the six lines</span> tail</div>\
             <div>lead text rocks<span id=d> </span>on the six</div>\
             <div dir=rtl style='white-space: pre-wrap'>lead text <span id=e>rocks </span>on the six</div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = |name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        let near = |got: f64, want: f64| (got - want).abs() <= 1.0 / 32.0;
        let fragments = |name: &str, want: &[[f64; 3]]| {
            let got = doc.node_client_rects(id(name));
            let line = |r: &crate::BoundingRect| [r.x, r.y, r.width];
            assert!(
                got.len() == want.len()
                    && got
                        .iter()
                        .zip(want)
                        .all(|(g, w)| line(g).iter().zip(w).all(|(g, w)| near(*g, *w))),
                "{name}: {:?}",
                got.iter().map(line).collect::<Vec<_>>()
            );
        };
        // a line's fragments start 11px below its block's top (its padding and half leading)
        let top = |name: &str| {
            let block = doc.nodes[id(name)].parent.unwrap();
            doc.get_client_bounding_rect(block).unwrap().y + 11.0
        };
        let y = top("a");
        fragments(
            "a",
            &[
                [108.015625, y, 48.015625],
                [12.0, y + 20.0, 96.015625],
                [12.0, y + 40.0, 48.015625],
            ],
        );
        let y = top("b");
        fragments(
            "b",
            &[
                [113.984375, y, 48.015625],
                [65.984375, y + 20.0, 96.015625],
                [65.96875, y + 40.0, 48.015625],
            ],
        );
        let y = top("c");
        fragments(
            "c",
            &[
                [108.015625, y, 48.015625],
                [156.03125, y, 9.609375],
                [12.0, y + 20.0, 115.21875],
                [127.21875, y + 20.0, 9.609375],
                [12.0, y + 40.0, 48.015625],
            ],
        );
        fragments("d", &[[156.03125, top("d"), 0.0]]);
        let y = top("e");
        fragments("e", &[[8.359375, y, 9.609375], [113.984375, y, 48.015625]]);

        let offsets = |name: &str| {
            let r = doc.offset_rect(id(name)).unwrap();
            [r.x, r.y, r.width, r.height]
        };
        let want = |got: [f64; 4], want: [f64; 4], name: &str| {
            assert!(
                got.iter().zip(want).all(|(g, w)| near(*g, w)),
                "{name}: {got:?}"
            );
        };
        want(
            offsets("a"),
            [108.015625, top("a"), 144.03125, 58.0],
            "a: at its first fragment",
        );
        want(
            offsets("b"),
            [113.984375, top("b"), 96.03125, 58.0],
            "b: at its first fragment",
        );
        want(
            offsets("e"),
            [8.359375, y, 153.640625, 18.0],
            "e: its first fragment hangs",
        );
    }

    /// Chrome 159 hits no text over the collapsible white space a line ends with, as it takes it
    /// out of the line (also in an RTL block, where Parley hangs it on the left, and in a
    /// relatively positioned span), and a caret put over it or past the line's end goes before
    /// it; preserved white space hanging there (pre-wrap) is hit. Chrome's answers for the same
    /// points in the same font (Go Mono); acdom hit the span there, and put the caret after the
    /// space (at the start of the next line) on its right half
    #[test]
    fn a_point_over_white_space_a_line_ends_with_hits_no_text() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif } \
             div { padding: 10px 12px; margin-bottom: 6px; width: 150px }</style>\
             <div id=da>lead text <span id=a>rocks on the six lines</span> tail</div>\
             <div id=db dir=rtl>lead text <span id=b>rocks on the six lines</span> tail</div>\
             <div id=dc style='white-space: pre-wrap'>lead text <span id=c>rocks on the six lines</span> tail</div>\
             <div id=dm>lead text <span id=m style='position: relative; left: 1px'>rocks on the six lines</span> tail</div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = |name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        // (block, x, what is hit, where the caret goes in the span's text) on the first line;
        // "rocks" starts 10 bytes into the block's text
        for (block, x, hit, caret) in [
            ("da", 150.0, "a", 4),
            ("da", 160.0, "da", 5),
            ("da", 166.0, "da", 5),
            ("db", 10.0, "db", 5),
            ("db", 16.0, "db", 5),
            ("dc", 160.0, "c", 5),
            ("dc", 165.0, "c", 6),
            ("dm", 151.0, "m", 4),
            ("dm", 158.0, "dm", 5),
            ("dm", 161.0, "dm", 5),
            ("dm", 167.0, "dm", 5),
        ] {
            let y = doc.get_client_bounding_rect(id(block)).unwrap().y as f32 + 20.0;
            let what = format!("{block} at {x}");
            assert_eq!(doc.element_from_point(x, y), Some(id(hit)), "{what}: hit");
            assert_eq!(
                doc.find_text_position(x, y),
                Some((id(block), 10 + caret)),
                "{what}: caret"
            );
        }
    }

    /// Chrome 159 hits a relatively positioned span (a positioned box) above the in-flow blocks
    /// after it, which it is moved over: its text, an inline-block in it, a positioned span in
    /// it above it; with `z-index: -1` it is below them. Chrome's answers for the same points in
    /// the same font (Go Mono); acdom hit the block, as the span's text was hit with its lines
    #[test]
    fn a_relatively_positioned_span_is_hit_above_later_blocks() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif } div { width: 200px } \
             .b { height: 20px } .s { position: relative; top: 14px }</style>\
             <div>aa <span id=s1 class=s>xxxx</span> cc</div><div id=b1 class=b></div>\
             <div>aa <span id=s2 class=s style='z-index: -1'>xxxx</span> cc</div><div id=b2 class=b></div>\
             <div>aa <span id=s3 class=s>x<b id=ib3 style='display: inline-block; width: 20px; height: 10px'></b>x</span> cc</div><div id=b3 class=b></div>\
             <div>aa <span id=s4 class=s>xx<span id=n4 style='position: relative; left: 4px'>xx</span></span> cc</div><div id=b4 class=b></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = |name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        for (block, x, hit) in [
            ("b1", 34.0, "s1"),
            ("b1", 40.0, "s1"),
            ("b1", 52.0, "s1"),
            ("b1", 70.0, "b1"),
            ("b2", 34.0, "b2"),
            ("b2", 52.0, "b2"),
            ("b3", 34.0, "s3"),
            ("b3", 40.0, "ib3"),
            ("b3", 52.0, "ib3"),
            ("b3", 70.0, "b3"),
            ("b4", 34.0, "s4"),
            ("b4", 40.0, "s4"),
            ("b4", 56.0, "n4"),
            ("b4", 70.0, "n4"),
        ] {
            let y = doc.get_client_bounding_rect(id(block)).unwrap().y as f32 + 6.0;
            assert_eq!(
                doc.element_from_point(x, y),
                Some(id(hit)),
                "{block} at {x}"
            );
        }
    }

    /// Chrome 159: a relatively positioned span with a z-index is a stacking context, so the
    /// positioned spans in it stack inside it by their own z-index, as one layer at its z-index: a
    /// box after it at the same z-index is hit above the span in it with `z-index: 2` and a box with
    /// `z-index: 5` in an inline-block in it, and the span
    /// in it with `z-index: -1` is hit above the block the lines are in, below the span's own
    /// text and its box, which is where that span would be without its offsets too. Chrome's answers for the same points in the same font (Go Mono); acdom
    /// stacked the inner spans by their own z-index next to the outer one
    #[test]
    fn a_z_indexed_span_stacks_the_spans_in_it() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif } \
             #d { padding: 10px; width: 300px } \
             #o { position: relative; z-index: 1 } #i { position: relative; z-index: 2 } \
             #n { position: relative; z-index: -1; top: 10px; left: -15px } \
             #c { position: absolute; z-index: 1; left: 125px; top: 5px; width: 200px; height: 10px }</style>\
             <div id=d>lead <span id=o>outer <span id=i>in</span> <span id=n>neg</span> end\
             <b id=ib style='display: inline-block; width: 10px; height: 10px'><i id=z5 style='display: block; \
             position: relative; z-index: 5; top: -8px; height: 10px'></i></b></span> tail</div>\
             <div id=c></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = |name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        for (x, y, hit) in [
            (120.0, 25.0, "i"),
            (130.0, 12.0, "c"),
            (120.0, 12.0, "i"),
            (150.0, 35.0, "n"),
            (140.0, 25.0, "o"),
            (150.0, 25.0, "o"),
            (132.0, 35.0, "n"),
            (215.0, 12.0, "c"),
            (215.0, 17.0, "z5"),
            (215.0, 22.0, "ib"),
            (60.0, 25.0, "o"),
            (200.0, 35.0, "d"),
            (180.0, 12.0, "c"),
            (100.0, 12.0, "o"),
        ] {
            assert_eq!(doc.element_from_point(x, y), Some(id(hit)), "{x},{y}");
        }
    }

    /// Chrome 159 hits an inline span with `opacity: 0.5` (a stacking context, painted as if it
    /// were positioned with `z-index: 0`) above the block after it that overlaps it; acdom hit the
    /// block. The text after the span is hit above that block too, as the inline content of the
    /// blocks is above their boxes, and past the text the block is. Chrome's answers for the same
    /// points in the same font (Go Mono)
    #[test]
    fn an_inline_span_with_opacity_is_hit_above_later_blocks() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif } div { width: 200px } \
             .b { height: 20px; margin-top: -10px }</style>\
             <div id=a>aa <span id=s style='opacity: 0.5'>xxxx</span> cc</div><div id=b class=b></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = |name: &str| -> NodeId {
            doc.nodes
                .iter()
                .find(|(_, n)| n.attr(markup5ever::local_name!("id")) == Some(name))
                .map(|(k, _)| k)
                .unwrap()
        };
        for (x, y, hit) in [
            (40.0, 15.0, "s"),
            (40.0, 5.0, "s"),
            (40.0, 25.0, "b"),
            (90.0, 15.0, "a"),
            (100.0, 15.0, "b"),
        ] {
            assert_eq!(doc.element_from_point(x, y), Some(id(hit)), "{x},{y}");
        }
    }

    /// acrender: the work that moving the text of relatively positioned spans nested `n` deep takes
    /// (laying them out, then client rects of and a hit test on the innermost span, each span moved
    /// by an offset of its own, so `n` different shifts) grows linearly with `n`: counted, not timed,
    /// in walk steps, shift lookups and clusters gone through, at most 100 a span and about twice
    /// as many at `2n`. Walking up the spans for each lookup took steps quadratic in `n`
    #[test]
    fn deeply_nested_relatively_positioned_spans_take_linear_work() {
        let work = |depth: usize| {
            let html = format!(
                "<style>body {{ margin: 0; font: 16px/20px sans-serif }} div {{ width: 600px }} \
                 span {{ position: relative; left: 0.03125px; top: 0.015625px }}</style>\
                 <div>{}{}</div>",
                "<span>".repeat(depth),
                "x </span>".repeat(depth)
            );
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..DocumentConfig::default()
            };
            let mut doc: BaseDocument = crate::test_html::load(&html, config);
            crate::node::shift_work::take();
            doc.resolve(0.0);
            let named = |tag: &str| {
                let found = doc.nodes.iter().filter(|(_, node)| {
                    node.element_data()
                        .is_some_and(|element| &*element.name.local == tag)
                });
                found.last().map(|(id, _)| id).unwrap()
            };
            let (root, innermost) = (named("div"), named("span"));
            for _ in 0..10 {
                let rect = doc.node_client_rects(innermost)[0];
                let (x, y) = (rect.x + rect.width / 2.0, rect.y + rect.height / 2.0);
                let hit = doc.element_from_point(x as f32, y as f32);
                assert_eq!(hit, Some(innermost), "found where it is drawn");
            }
            let steps = crate::node::shift_work::take();
            let text = doc.nodes[root].element_data().unwrap();
            let text = text.inline_layout_data.as_deref().unwrap();
            let shift = text.shift_of(innermost);
            let moved = (depth as f32 / 32.0, depth as f32 / 64.0);
            assert_eq!((shift.x, shift.y), moved, "the innermost moves by all");
            steps
        };
        let depth = 1_500;
        let (once, twice) = (work(depth), work(2 * depth));
        assert!(once > depth as u64, "the steps are counted: {once}");
        assert!(once <= 100 * depth as u64, "{depth} spans: {once} steps");
        assert!(
            twice <= 100 * 2 * depth as u64,
            "{} spans: {twice} steps",
            2 * depth
        );
        assert!(
            twice * 10 <= once * 22,
            "{depth} spans: {once} steps, {}: {twice}",
            2 * depth
        );
    }

    /// `sub` and `super` shift a box by a fifth and a third of its parent box's font size and a
    /// device pixel more (Blink's `InlineBoxState`), which Parley's `Sub` and `Super` leave out.
    /// Each line is Chrome 159's to the nearest device pixel (Go Mono, 16px/30px; heights of the
    /// one-line blocks at 1x, then at 2x): `x<sup>cc</sup>` 35.328125, 34.828125; `<sup>` alone
    /// the same; `x<sub>cc</sub>` 35.1875, 34.6953125; at 20px line height 25.328125, 24.828125;
    /// at `line-height: normal` 22.328125, 21.828125; 20px/24px 30.65625, 29.6640625; at 16px
    /// line height 21.328125, 20.828125; 13px/1 16.328125, 15.328125; `sub` at
    /// `line-height: normal` 22.1875, 21.6953125; a 10px `super` span in a 16px line 33.328125,
    /// 33.828125. acdom's lines were 1 or 2 px shorter (34, 34, 34, 34, 24, 21, 30, 20, 15, 21,
    /// 32 at 1x)
    #[test]
    fn sub_and_super_shift_by_a_device_pixel_more_than_a_part_of_the_font() {
        let rows: [(&str, &str, f64, f64); 11] = [
            ("", "x<sup>cc</sup>", 35.328125, 34.828125),
            ("", "<sup>cc</sup>", 35.328125, 34.828125),
            ("", "x<sub>cc</sub>", 35.1875, 34.6953125),
            ("", "<sub>cc</sub>", 35.1875, 34.6953125),
            ("line-height: 20px", "x<sup>cc</sup>", 25.328125, 24.828125),
            (
                "line-height: normal",
                "x<sup>cc</sup>",
                22.328125,
                21.828125,
            ),
            (
                "font-size: 20px; line-height: 24px",
                "x<sup>cc</sup>",
                30.65625,
                29.6640625,
            ),
            ("line-height: 16px", "x<sup>cc</sup>", 21.328125, 20.828125),
            (
                "font: 13px/1 monospace",
                "x<sup>cc</sup>",
                16.328125,
                15.328125,
            ),
            ("line-height: normal", "x<sub>cc</sub>", 22.1875, 21.6953125),
            (
                "",
                "<span style='vertical-align: super; font-size: 10px'>cc</span>x",
                33.328125,
                33.828125,
            ),
        ];
        let html: String = rows
            .iter()
            .enumerate()
            .map(|(i, (style, line, _, _))| format!("<div id=r{i} style='{style}'>{line}</div>"))
            .collect();
        for (at, scale) in [(0, 1.0f32), (1, 2.0)] {
            let config = DocumentConfig {
                viewport: Some(Viewport::new(800, 600, scale, ColorScheme::Light)),
                font_ctx: Some(crate::test_html::go_mono_font_ctx()),
                ..DocumentConfig::default()
            };
            let mut doc: BaseDocument = crate::test_html::load(
                &format!("<style>body {{ margin: 0; font: 16px/30px monospace }}</style>{html}"),
                config,
            );
            doc.resolve(0.0);
            let heights: Vec<f32> = (0..rows.len())
                .map(|i| {
                    let id = doc.get_element_by_id(&format!("r{i}")).unwrap();
                    doc.nodes[id].final_layout().size.height
                })
                .collect();
            let chrome: Vec<f32> = rows
                .iter()
                .map(|row| {
                    let height = [row.2, row.3][at] as f32;
                    (height * scale).round() / scale
                })
                .collect();
            assert_eq!(heights, chrome, "at {scale}x");
        }
    }

    /// The scroll width and height (`scrollWidth`, `scrollHeight`) of each `.s` row of `rows`: a
    /// 100 x 60 scroll container with a 1px border, in 16px Go Mono (9.6px a letter)
    fn scroll_extents(rows: &[&str]) -> Vec<(f32, f32)> {
        let html: String = rows
            .iter()
            .enumerate()
            .map(|(i, row)| format!("<div class=s id=s{i}{row}</div>"))
            .collect();
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(
            &format!(
                "<style>body {{ margin: 0; font: 16px/20px monospace }} \
                 .s {{ width: 100px; height: 60px; overflow: auto; border: 1px solid }}</style>{html}"
            ),
            config,
        );
        doc.resolve(0.0);
        (0..rows.len())
            .map(|i| {
                let id = doc.get_element_by_id(&format!("s{i}")).unwrap();
                let node = &doc.nodes[id];
                (node.scroll_width(), node.scroll_height())
            })
            .collect()
    }

    /// Chrome 159 (headless, Go Mono, scale 1) counts what overflows an inline block in its line
    /// (a 26-letter word in a 20px one, 249.6px) in the scrollable overflow of the box whose line it
    /// is, as it counts what overflows a block: scroll widths 259 (after an `x`), 250 (the line in a
    /// block in the scroller), 265 (moved 15px by `left`), 255 (in 5px padding: 5 + 249.6), 210
    /// (pulled 40px left by its margin), 250 (an inline flex box), 269 (in a span after `x `), 250;
    /// an inline block 10px tall with five 20px lines, scroll height 100; none past one that clips
    /// (`overflow: hidden`), 100. acdom counted the inline block's own box only: the scroll widths
    /// were all 100 (110 in the padding)
    #[test]
    fn what_overflows_an_inline_block_overflows_the_box_of_its_line() {
        const WORD: &str = "xxxxxxxxxxxxxxxxxxxxxxxxxx";
        let ib = "display: inline-block; width: 20px";
        let rows = [
            format!(">x<span style='{ib}'>{WORD}</span>"),
            format!("><div><span style='{ib}'>{WORD}</span></div>"),
            format!("><span style='{ib}; position: relative; left: 15px'>{WORD}</span>"),
            format!(" style='padding: 5px'><span style='{ib}'>{WORD}</span>"),
            format!("><span style='{ib}; margin-left: -40px'>{WORD}</span>"),
            format!("><span style='display: inline-flex; width: 20px'><span>{WORD}</span></span>"),
            format!("><span>x <span style='{ib}'>{WORD}</span></span>"),
            format!("><span style='{ib}'>{WORD}</span>"),
            format!("><span style='{ib}; height: 10px; white-space: pre'>x\nx\nx\nx\nx</span>"),
            format!("><span style='{ib}; overflow: hidden'>{WORD}</span>"),
        ];
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let chrome = [
            (259.0, 60.0),
            (250.0, 60.0),
            (265.0, 60.0),
            (255.0, 70.0),
            (210.0, 60.0),
            (250.0, 60.0),
            (269.0, 60.0),
            (250.0, 60.0),
            (100.0, 100.0),
            (100.0, 60.0),
        ];
        let got: Vec<(f32, f32)> = scroll_extents(&rows)
            .into_iter()
            .map(|(w, h)| (w.round(), h.round()))
            .collect();
        assert_eq!(got, chrome);
    }

    /// Chrome 159 (headless, Go Mono, scale 1) does not count the end padding of a box that is no
    /// scroll container past its overflowing lines (a 20-letter word, 192px): scroll widths 192
    /// (a 20px block with 10px right padding), 202 (10px left padding: the lines start past it),
    /// 202 (padding 0 10px and a 3px right border), 192 (an inline block with 10px right padding),
    /// scroll height 100 (a block 10px tall with 10px bottom padding and five 20px lines); the
    /// scroll container's own padding is counted, 110 x 110 (5px padding, five lines). acdom
    /// counted the end padding of every box: 202, 202, 212, 202, and 110 for the height
    #[test]
    fn only_a_scroll_containers_end_padding_is_past_its_lines() {
        const WORD: &str = "xxxxxxxxxxxxxxxxxxxx";
        let rows = [
            format!("><div style='width: 20px; padding-right: 10px'>{WORD}</div>"),
            format!("><div style='width: 20px; padding-left: 10px'>{WORD}</div>"),
            format!(
                "><div style='width: 20px; padding: 0 10px; border-right: 3px solid'>{WORD}</div>"
            ),
            format!(
                "><span style='display: inline-block; width: 20px; padding-right: 10px'>{WORD}</span>"
            ),
            ">\
             <div style='height: 10px; padding-bottom: 10px; white-space: pre'>x\nx\nx\nx\nx</div>"
                .to_owned(),
            " style='padding: 5px; white-space: pre'>x\nx\nx\nx\nx".to_owned(),
        ];
        let rows: Vec<&str> = rows.iter().map(String::as_str).collect();
        let chrome = [
            (192.0, 60.0),
            (202.0, 60.0),
            (202.0, 60.0),
            (192.0, 60.0),
            (100.0, 100.0),
            (110.0, 110.0),
        ];
        let got: Vec<(f32, f32)> = scroll_extents(&rows)
            .into_iter()
            .map(|(w, h)| (w.round(), h.round()))
            .collect();
        assert_eq!(got, chrome);
    }

    /// A box measured again and found as large as it was is not laid out again: what is in its
    /// lines must be where it was
    #[test]
    fn lines_stay_where_only_their_width_was_asked_for() {
        let html = "<style>body { margin: 0 } b { display: inline-block; height: 10px } \
                    i { margin: 0 10% }</style>\
                    <div id=a style='width: 400px'><b><i id=i></i><b style='width: 50px'></b></b></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let (a, i) = ["a", "i"]
            .map(|id| doc.get_element_by_id(id).unwrap())
            .into();
        let x = |doc: &BaseDocument| doc.node_client_rects(i)[0].x;
        assert_eq!(x(&doc), 5.0);
        doc.mutate().set_style_property(a, "width", "90px");
        doc.resolve(0.0);
        assert_eq!(x(&doc), 5.0);
    }

    /// Chrome 159: a percentage in a box sized by its content does not count while the content is
    /// measured, and is of the width that comes out then; a float in it does count. acdom took the
    /// percentages of the space there was, 500px wide here, and left the floats out
    #[cfg(feature = "floats")]
    #[test]
    fn a_box_sized_by_its_content_measures_percentages_and_floats_in_it() {
        let html = "<style>body { margin: 0; width: 500px; font: 10px/10px monospace } \
                    b { display: inline-block; height: 10px } u { display: inline-block; width: 40px; height: 10px } \
                    .f { float: left; width: 30px }</style>\
                    <div><b id=a><b id=a1 style='width: 100%'><u></u></b></b></div>\
                    <div><b id=c><b id=c1 style='width: 50%'></b><u></u></b></div>\
                    <div><b id=d><b id=d1 style='width: calc(100% - 5px)'><u></u></b></b></div>\
                    <div><b id=e><b class=f></b><u></u></b></div>\
                    <div><b id=g><b id=g1 style='float: left; width: 50%'><u></u></b></b></div>\
                    <div><b id=h><u style='margin-left: 50%'></u></b></div>\
                    <div><b id=i style='min-width: 90px'><b id=i1 style='width: 100%'></b></b></div>\
                    <div style='width: 60px'><b id=j><b id=j1 style='width: 100%'><u></u><u></u></b></b></div>\
                    <div style='position: absolute'><b id=k1 style='width: 100%'><u></u></b></div>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let width = |id: &str| {
            doc.nodes[doc.get_element_by_id(id).unwrap()]
                .final_layout()
                .size
                .width
        };
        let got = [
            "a", "a1", "c", "c1", "d", "d1", "e", "g", "g1", "h", "i", "i1", "j", "j1", "k1",
        ]
        .map(|id| (id, width(id)));
        let chrome = [
            ("a", 40.0),
            ("a1", 40.0),
            ("c", 40.0),
            ("c1", 20.0),
            ("d", 40.0),
            ("d1", 35.0),
            ("e", 70.0),
            ("g", 40.0),
            ("g1", 20.0),
            ("h", 40.0),
            ("i", 90.0),
            ("i1", 90.0),
            ("j", 60.0),
            ("j1", 60.0),
            ("k1", 40.0),
        ];
        assert_eq!(got, chrome);
    }

    /// The document of `rows`, each in a `div` of its own that is a bit wider than six digits
    fn narrow(rows: &[&str]) -> BaseDocument {
        let rows: String = rows
            .iter()
            .map(|row| format!("<div class=row>{row}</div>"))
            .collect();
        let html = format!(
            "<style>body {{ margin: 0; font: 10px/10px monospace }} .row {{ width: 6.2ch }} \
             i {{ font-style: normal; padding: 0 .4ch }} \
             u {{ display: inline-block; width: 2ch; height: 5px }}</style>{rows}"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// The text on each line of each row, `|` between lines, `[]` for the edges of the elements
    /// with padding and `*` for the boxes
    fn lines(rows: &[&str]) -> Vec<String> {
        let doc = narrow(rows);
        doc.query_selector_all(".row")
            .unwrap()
            .into_iter()
            .map(|row| {
                let text = doc.nodes[row]
                    .element_data()
                    .and_then(|data| data.inline_layout_data.as_ref())
                    .unwrap();
                let mut boxes = text.layout.inline_boxes();
                let mut shown = |c: char| match c {
                    '\u{FFFC}' => {
                        let ibox = boxes.next().unwrap();
                        match crate::node::InlineEdge::of(ibox.id) {
                            _ if crate::node::InlineEdge::hyphen_of(ibox.id).is_some() => {
                                if ibox.width > 0.0 { '-' } else { '~' }
                            }
                            Some(edge) if edge.end => ']',
                            Some(_) => '[',
                            None => '*',
                        }
                    }
                    '\u{A0}' => '_',
                    c => c,
                };
                text.layout
                    .lines()
                    .map(|line| {
                        text.text[line.text_range()]
                            .chars()
                            .map(&mut shown)
                            .collect::<String>()
                    })
                    .collect::<Vec<_>>()
                    .join("|")
            })
            .collect()
    }

    /// The edges of an inline element are no place to end a line at (Chrome 159). To Parley they
    /// are boxes, and lines ended on both sides of them: `foo<code>bar</code>` broke in the word,
    /// and the left padding of the element a line starts with stayed on the line before
    #[test]
    fn lines_end_at_the_edges_of_an_inline_element_only_where_they_could_without() {
        let cases = [
            ("foo<i>bar</i>baz", "foo[bar]baz"),
            ("aaaa <i>bb</i>", "aaaa |[bb]"),
            ("aaaa<i> bb</i>", "aaaa[ |bb]"),
            ("<i>aaaa </i>bbb", "[aaaa ]|bbb"),
            ("<i>aaaa</i> bbb", "[aaaa] |bbb"),
            ("aaa <i>bb</i>, c", "aaa |[bb], c"),
            ("aaa (<i>b</i>) c", "aaa |([b]) c"),
            ("aaa-<i>bb</i>", "aaa-|[bb]"),
            ("aaaa/<i>bbb</i>", "aaaa/[bbb]"),
            ("aa 1,<i>234</i>5", "aa |1,[234]5"),
            ("aaaa&nbsp;<i>bb</i>", "aaaa_[bb]"),
            ("aa<br><i>bbbb</i>cccc", "aa\n|[bbbb]cccc"),
            ("aaa <i><i>bb</i></i> c", "aaa |[[bb]] c"),
            ("<i>aaa </i><i>bbb</i>", "[aaa ]|[bbb]"),
            // an element with nothing in it stays with what is before it, not one around another
            ("aaaa <i></i>bb", "aaaa []|bb"),
            ("aa <i></i><i>bbb</i>", "aa []|[bbb]"),
            ("aaa <i><i></i>bb</i>", "aaa |[[]bb]"),
            // next to a box
            ("aaaa<i><u></u>b</i>", "aaaa|[*b]"),
            ("<u></u><u></u><i>bbb</i>", "**|[bbb]"),
        ];
        assert_eq!(
            lines(&cases.map(|(row, _)| row)),
            cases.map(|(_, want)| want)
        );
    }

    /// White space a line begins or ends with is not in it, and the edges of elements next to it
    /// are no content that it would be between (Chrome 159)
    #[test]
    fn white_space_at_an_end_of_a_line_is_not_in_an_element_with_edges() {
        let cases = [
            ("<i> ab </i>", "[ab]"),
            ("<i><i> ab </i> </i>", "[[ab]]"),
            ("<i>ab </i> <!-- --><b> </b>", "[ab]"),
            ("<i>ab </i><b style='position: absolute'>x</b>", "[ab]"),
            ("<i>ab </i><br>c", "[ab]\n|c"),
            ("<i>ab </i> <br><i> c</i>", "[ab]\n|[c]"),
            ("<i>ab<br></i> <i>c</i>", "[ab]\n|[c]"),
            ("<s>ab<br></s> <s> c</s>", "ab\n|c"),
            ("<s>ab<br></s> <s> <s>c</s></s>", "ab\n|c"),
            ("<b>ab<br></b>\n<s>\n<b>c</b> </s>", "ab\n|c"),
            (
                "<bdi>ab<br></bdi> <bdi>c</bdi>",
                "\u{2066}ab\u{2069}\n|\u{2066}\u{2069}\u{2066}c\u{2069}",
            ),
            ("x <i> ab </i> ", "x [ab]"),
            ("x<i> ab </i>", "x[ ab]"),
            ("<i> </i>ab", "[]ab"),
            ("a<i> </i>", "a[]"),
            ("a<i> </i>b", "a[ ]b"),
            ("<i>ab </i><u></u>", "[ab ]*"),
            ("<i>ab </i> <b style='white-space: pre'> </b>", "[ab ] "),
            ("<i style='white-space: pre'> ab </i>", "[ ab ]"),
            ("<i style='white-space: pre-line'> ab \n </i> c", "[ab]\n|c"),
        ];
        assert_eq!(
            lines(&cases.map(|(row, _)| row)),
            cases.map(|(_, want)| want)
        );
    }

    /// `word-break` and `line-break` let lines end in words with such an element in them, too
    #[test]
    fn styles_that_break_words_do_so_around_the_edges_of_an_inline_element() {
        let of = |css: &str, row: &str| {
            lines(&[&format!("<!-- --><style>.row {{ {css} }}</style>{row}")])
        };
        assert_eq!(
            of("word-break: break-all", "aaaaa<i>bbb</i>ccc"),
            ["aaaaa|[bbb]cc|c"]
        );
        assert_eq!(
            of("line-break: anywhere", "aaaaa<i>bbb</i>/cc"),
            ["aaaaa|[bbb]/c|c"]
        );
        assert_eq!(
            of("word-break: keep-all", "中文中<i>文中</i>中"),
            ["中文中[文中]中"]
        );
        assert_eq!(
            of("white-space: break-spaces", "aaaa  <i>b</i>"),
            ["aaaa  |[b]"]
        );
    }

    /// Between ASCII characters Chrome goes by a table of its own
    #[test]
    fn ascii_punctuation_ends_lines_as_in_chrome() {
        let cases = [
            ("aaaa/bbb", "aaaa/bbb"),
            ("aaaa!bbb", "aaaa!bbb"),
            ("aaaa}bbb", "aaaa}bbb"),
            ("aaaa|bbb", "aaaa|bbb"),
            ("aaaa-12", "aaaa-|12"),
            ("aaaa -1", "aaaa |-1"),
            ("aaaaa !b", "aaaaa |!b"),
            ("aaaaa /b", "aaaaa |/b"),
            ("a.com/bb?c=d&amp;e", "a.com/bb?|c=d&e"),
            ("<u></u><u></u><u></u>&nbsp;aaa", "***|_aaa"),
            ("aaaa<u></u>.", "aaaa*|."),
        ];
        assert_eq!(
            lines(&cases.map(|(row, _)| row)),
            cases.map(|(_, want)| want)
        );
    }

    /// The bounds of the elements with an `id` in `body`, and what the first of them scrolls
    /// (its scrolled width and height)
    fn bounds(body: &str) -> (Vec<[f32; 4]>, (f32, f32)) {
        let (exact, scrolled) = exact_bounds(body);
        let whole = exact.iter().map(|sides| sides.map(f32::round));
        (whole.collect(), scrolled)
    }

    /// The same, not rounded to whole pixels
    fn exact_bounds(body: &str) -> (Vec<[f32; 4]>, (f32, f32)) {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let html = format!("<style>body {{ margin: 0; font: 20px 'Go Mono' }}</style>{body}");
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        let mut found = Vec::new();
        doc.visit(|id, node| {
            if node.attr(crate::local_name!("id")).is_some() {
                found.push(id);
            }
        });
        let first = &doc.nodes[found[0]];
        let scrolled = (first.scroll_width(), first.scroll_height());
        let bounds = found.iter().map(|&id| {
            let b = doc.get_client_bounding_rect(id).unwrap();
            [b.x, b.y, b.width, b.height].map(|v| v as f32)
        });
        (bounds.collect(), scrolled)
    }

    /// Chrome 159: a width of `ch` is cut to whole 1/64 px, which the digits are longer than
    #[test]
    fn as_many_digits_as_a_box_is_wide_are_on_one_line() {
        for count in [1, 3, 10, 32] {
            let width = (count as f32 * 20.0 * 1229.0 / 2048.0 * 64.0).floor() / 64.0;
            for css in ["", "text-wrap:balance", "display:inline-block"] {
                let style = format!("width:{width}px;line-height:20px;word-break:break-all;{css}");
                let digits = "0".repeat(count);
                let float = "<i style='float:left;height:9px'></i>";
                for content in [digits.clone(), format!("{float}{digits}")] {
                    let (at, _) = bounds(&format!("<div id=a style='{style}'>{content}</div>"));
                    assert_eq!(at[0][3], 20.0, "{count} {css} {content}");
                }
            }
        }
    }

    /// The room is the box's, however much longer a line may be
    #[test]
    fn lines_are_aligned_in_the_room_of_the_box() {
        let two = "<b id=a></b> <b id=b></b> <b id=c></b>";
        for (css, expected) in [
            ("text-align:right", [40.0, 120.0, 120.0]),
            ("text-align:center", [20.0, 100.0, 60.0]),
            ("direction:rtl", [120.0, 40.0, 120.0]),
            ("text-align:justify", [0.0, 120.0, 0.0]),
            ("text-align:justify;direction:rtl", [120.0, 0.0, 120.0]),
            (
                "text-align:justify;text-align-last:end",
                [0.0, 120.0, 120.0],
            ),
            (
                "text-align:right;text-align-last:center",
                [40.0, 120.0, 60.0],
            ),
            ("text-align:left;text-align-last:right", [0.0, 80.0, 120.0]),
        ] {
            for float in ["", "<i style='float:left;height:9px'></i>"] {
                let (at, _) = exact_bounds(&format!(
                    "<style>b {{display:inline-block;width:80px;height:10px}}</style>\
                     <div style='width:200px;font-size:0;{css}'>{float}{two}</div>"
                ));
                let found = [0, 1, 2].map(|index: usize| at[index][0]);
                // (stretched lines reach to the end of the longer room)
                let is_stretched = css.starts_with("text-align:justify");
                let near = |index: usize| match is_stretched && index < 2 {
                    true => 1.1 / 64.0,
                    false => 1e-3,
                };
                let is_near = |i: usize| (found[i] - expected[i]).abs() < near(i);
                assert!((0..3).all(is_near), "{css} {float}: {found:?}");
            }
        }
    }

    /// Chrome 159
    #[test]
    fn a_pseudo_element_without_content_has_no_box() {
        for before in ["display:block", "display:table", ""] {
            let css = format!(
                "<style>.n::before {{content:'';{before}}} .n::before {{content:none}}</style>"
            );
            let (at, _) = bounds(&format!(
                "{css}<div class=n style='display:flex;width:300px;justify-content:space-between'><b id=a style='width:9px'></b><b id=b style='width:9px'></b></div>\
                 <div class=n id=c style='margin-top:20px'><p style='margin:37px 0;height:9px'></p></div>"
            ));
            assert_eq!(
                [at[0][0], at[1][0], at[2][1], at[2][3]],
                [0.0, 291.0, 37.0, 9.0],
                "{before}"
            );
        }
    }

    /// Chrome 159: how far a box without a height is scrolled to see the lines in it, and that if it
    /// is a scroll container
    #[test]
    fn lines_without_a_width_are_nothing_to_scroll_to() {
        let cases = [
            ("x", 20.0, 20.0),
            ("<br>", 0.0, 20.0),
            ("<br>x", 40.0, 40.0),
            ("x<br><br>", 20.0, 40.0),
            ("<span style='font-size:0'>x</span>", 0.0, 26.0),
            (
                "<i style='display:inline-block;width:0;height:50px'></i>",
                0.0,
                54.0,
            ),
            (
                "<i style='display:inline-block;width:1px;height:50px'></i>",
                54.0,
                54.0,
            ),
        ];
        for (content, alone, scrolling) in cases {
            for (css, height) in [("", alone), (";overflow:hidden", scrolling)] {
                let style = format!("height:0;line-height:20px;font-size:16px{css}");
                let (_, scrolled) = bounds(&format!("<div id=s style='{style}'>{content}</div>"));
                assert_eq!(scrolled.1.round(), height, "{content} {css}");
            }
        }
    }

    /// Chrome 159, for 64 lines: a number is rounded down, a length to the nearest
    #[test]
    fn lines_are_a_whole_number_of_layout_units_high() {
        let text = "a<br>".repeat(64);
        for (css, height) in [
            ("line-height: 1.507", 1928.0),
            ("line-height: 150.7%", 1929.0),
            ("line-height: 1.507em", 1929.0),
            ("line-height: 30.02px", 1921.0),
            ("line-height: 30.03px", 1922.0),
            ("font-size: 32px; line-height: 1.6", 3276.0),
            ("font-size: 32px; line-height: 1.6em", 3277.0),
        ] {
            let (at, _) = bounds(&format!("<div id=a style='{css}'>{text}</div>"));
            assert_eq!(at, [[0.0, 0.0, 400.0, height]], "{css}");
        }
    }

    /// Chrome 159
    #[test]
    fn a_line_break_and_an_empty_element_have_a_place_in_any_box() {
        let line = "line-height: 40px; width: 200px";
        let (at, _) = bounds(&format!(
            "<div style='display: flex; {line}'><br id=a></div>"
        ));
        assert_eq!(at, [[0.0, 8.0, 0.0, 23.0]]);
        let (at, _) = bounds(&format!(
            "<div style='text-align: right; {line}'><b id=a></b></div>"
        ));
        assert_eq!(at, [[200.0, 0.0, 0.0, 0.0]]);
        let (at, _) = bounds(&format!("<div dir=rtl style='{line}'><b id=a></b></div>"));
        assert_eq!(at, [[200.0, 0.0, 0.0, 0.0]]);
        let (at, _) = bounds(&format!(
            "<ul style='margin: 0; {line}'><li><b id=a></b></ul>"
        ));
        assert_eq!(at, [[40.0, 8.0, 0.0, 23.0]]);
    }

    /// Chrome 159: nothing in it, but a line of its own
    #[test]
    fn an_empty_element_makes_the_line_it_is_on_higher() {
        let high = |content: &str| {
            let (at, _) = bounds(&format!(
                "<div id=a style='line-height: 24px'>{content}</div>"
            ));
            at[0][3]
        };
        let icon = "<i style='line-height: 40px'></i>";
        assert_eq!(high("a"), 24.0);
        for content in [
            format!("{icon}a"),
            format!("a{icon}"),
            format!("<b>{icon}</b> a"),
            format!("{icon}<img width=1 height=1>"),
            format!("<img width=1 height=1>{icon}"),
            format!("{icon}<br>"),
            "a<i style='line-height: 40px'><b></b></i>".to_string(),
            // (white space that goes)
            "a<i style='line-height: 40px'> </i>".to_string(),
            "<i style='line-height: 40px'> </i>a".to_string(),
            "a<b><i style='line-height: 40px'> </i></b> <br>".to_string(),
        ] {
            assert_eq!(high(&content), 40.0, "{content}");
        }
        assert_eq!(high("a<i style='vertical-align: 5px'></i>"), 29.0);
        assert_eq!(high("a<i style='vertical-align: 5px'> </i>"), 29.0);
        // alone it is on no line
        assert_eq!(high(icon), 0.0);
        assert_eq!(high(&format!("a<br>{icon}")), 24.0);
        assert_eq!(high(&format!("{icon}{icon} ")), 0.0);
    }

    /// Chrome 159: an inline element of which nothing shows is where what is in it is
    #[test]
    fn an_element_without_a_box_is_as_large_as_what_is_in_it() {
        let at = |css: &str, content: &str| {
            let line = "line-height: 40px";
            let html = format!("<div style='{line}'><i id=a style='{css}'>{content}</i></div>");
            bounds(&html).0[0]
        };
        let own = [0.0, 8.0, 24.0, 23.0];
        assert_eq!(at("", "ab"), own);
        let inner = "<b style='padding: 5px 0'>ab</b>";
        assert_eq!(at("", inner), [0.0, 3.0, 24.0, 33.0]);
        assert_eq!(at("", &format!("<u>{inner}</u>")), [0.0, 3.0, 24.0, 33.0]);
        assert_eq!(at("background: red", inner), own);
        assert_eq!(at("outline: 1px solid", inner), own);
        let moved = "<b style='position: relative; top: 9px'>ab</b>";
        assert_eq!(at("", moved), [0.0, 17.0, 24.0, 23.0]);
        assert_eq!(at("", &format!("a{moved}")), [0.0, 8.0, 36.0, 32.0]);
        assert_eq!(at("position: relative", moved), own);
        assert_eq!(at("", "<br>"), [0.0, 8.0, 0.0, 23.0]);
        assert_eq!(at("background: red", "<br>"), [0.0, 8.0, 0.0, 23.0]);
        assert_eq!(at("", "<br><br>"), [0.0, 8.0, 0.0, 23.0]);
    }

    /// Chrome 159: half the height of an `x` is no whole number of pixels
    #[test]
    fn the_middle_of_a_box_is_where_that_of_the_text_is_to_the_fraction() {
        let html = "<style>body { margin: 0; font: 20px/40px 'Go Mono' }</style>\
                    <i id=a style='display: inline-block; vertical-align: middle; width: 9px; height: 9px'></i>";
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..Default::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        let id = doc.get_element_by_id("a").unwrap();
        let y = doc.get_client_bounding_rect(id).unwrap().y;
        assert!((y.fract()).abs() > 0.05, "{y}");
    }

    /// As in Chrome 159: the font is higher than its line, and the padding of an inline element or
    /// where it is moved to count as well
    #[test]
    fn a_box_scrolls_to_the_whole_of_its_text() {
        let height = |line_height: f32, content: &str| {
            let style = format!("overflow: auto; line-height: {line_height}px");
            let (_, scrolled) = bounds(&format!("<div id=s style='{style}'>{content}</div>"));
            scrolled.1
        };
        let plain = height(10.0, "abc");
        assert!(plain > 10.0, "{plain}");
        assert_eq!(height(60.0, "abc"), 60.0);
        assert_eq!(height(10.0, "abc<br>abc"), plain + 10.0);
        assert_eq!(height(10.0, "<div>abc</div>"), plain);
        assert_eq!(
            height(10.0, "<div style='overflow: hidden'>abc</div>"),
            10.0
        );
        let padded = "<b style='padding: 7px 0'>abc</b>";
        assert_eq!(height(10.0, padded), plain + 7.0);
        let moved = "<b style='position: relative; top: 9px'>abc</b>";
        assert_eq!(height(10.0, moved), plain + 9.0);
        let moved_up = "<b style='position: relative; top: -90px'>abc</b>";
        assert_eq!(height(10.0, moved_up), 10.0);
    }

    #[test]
    fn a_line_from_right_to_left_is_scrolled_to_the_left() {
        let scroller = "<div id=s style='direction: rtl; width: 100px; overflow: auto'>";
        let (_, scrolled) = bounds(&format!("{scroller}abcabcabcabc</div>"));
        assert!((scrolled.0 - 144.0).abs() < 1.0, "{scrolled:?}");
        let moved = "<b style='position: relative; left: 90px'>abc</b>";
        assert_eq!(bounds(&format!("{scroller}{moved}</div>")).1.0, 100.0);
        let boxes = "<b style='display: inline-block; width: 150px'></b>";
        assert_eq!(bounds(&format!("{scroller}{boxes}</div>")).1.0, 150.0);
        let after = "<div dir=rtl style='width: 100px'>abc<b id=e></b></div>";
        assert_eq!(bounds(after).0[0][0], 64.0);
    }

    #[test]
    fn text_without_a_size_is_somewhere() {
        let picture = "<canvas width=9 height=30></canvas>";
        let text = format!("<div style='font-size: 0'>a{picture}<b id=t>b</b></div>");
        assert_eq!(bounds(&text).0, [[9.0, 30.0, 0.0, 0.0]]);
    }

    /// Neither `float` nor `position` is for a line break, as in Chrome 159
    #[test]
    fn a_line_break_does_not_leave_the_flow() {
        let height = |content: &str| {
            let (all, _) = bounds(&format!(
                "<div id=s style='line-height: 20px'>{content}</div>"
            ));
            all[0][3]
        };
        for style in ["float: right", "position: absolute", "position: fixed"] {
            assert_eq!(height(&format!("abc<br style='{style}'>abc")), 40.0);
            assert_eq!(height(&format!("<br style='{style}'>")), 20.0);
            assert_eq!(height(&format!("<wbr style='{style}'>")), 20.0);
            assert_eq!(height(&format!("abc<wbr style='{style}'>abc")), 20.0);
            let between = format!("<p style='margin: 0'>a</p><br style='{style}'>");
            assert_eq!(
                height(&format!("{between}<p style='margin: 0'>a</p>")),
                60.0
            );
        }
    }

    /// A `<wbr>` makes a line by itself and is otherwise nothing there, as in Chrome 159
    #[test]
    fn a_break_opportunity_is_as_high_as_its_root() {
        let height = |content: &str| {
            let (all, _) = bounds(&format!(
                "<div id=s style='line-height: 20px'>{content}</div>"
            ));
            all[0][3]
        };
        for content in [
            "<wbr>",
            "<b><wbr></b>",
            "<wbr> <wbr>",
            "<wbr><br>",
            "<wbr style='font-size: 40px; line-height: 50px'>a",
            "<wbr style='font-size: 40px; line-height: 50px'>",
        ] {
            assert_eq!(height(content), 20.0, "{content}");
        }
        assert_eq!(height("<wbr hidden>"), 0.0);
        assert_eq!(height("<wbr><div>x</div>"), 40.0);
    }

    #[test]
    fn a_line_break_may_be_the_root() {
        let html = "<style>br { white-space: pre-line }</style>";
        let mut doc = crate::test_html::load(html, DocumentConfig::default());
        doc.resolve(0.0);
        let (html, root) = (doc.root_element().id, doc.root_node().id);
        let mut mutator = doc.mutate();
        mutator.remove_node(html);
        let br = mutator.create_element(crate::qual_name!("br", html), vec![]);
        let text = mutator.create_text_node("");
        mutator.append_children(br, &[text]);
        mutator.append_children(root, &[br]);
        drop(mutator);
        doc.resolve(0.0);
        doc.mutate().set_node_text(text, " ");
        doc.resolve(0.0);
    }

    /// A `<br>` between texts is no item of its own, as in Chrome 159
    #[test]
    fn a_line_break_among_items_is_in_their_text() {
        let height = |display: &str, content: &str| {
            let style = format!("display: {display}; line-height: 20px");
            let (all, _) = bounds(&format!("<div id=s style='{style}'>{content}</div>"));
            all[0][3]
        };
        for display in ["flex", "grid", "inline-flex"] {
            assert_eq!(height(display, "abc<br>abc"), 40.0);
            assert_eq!(height(display, "<br>"), 20.0);
            assert_eq!(height(display, "<br><br>abc"), 60.0);
            assert_eq!(height(display, "abc<wbr>abc"), 20.0);
        }
        assert_eq!(height("grid", "<b>abc</b> <br> <b>abc</b>"), 60.0);
        assert_eq!(height("grid", "<b>abc</b><br hidden><b>abc</b>"), 40.0);
        let styled = "<style>br { display: block; content: ''; margin-top: 7px }</style>";
        let of_block = |br: &str| height("block", &format!("{styled}abc{br}abc"));
        assert_eq!(of_block("<br>"), 40.0);
    }

    /// An inline element's fragments leave its margins out, and one with nothing in it has a
    /// fragment of no width where it is (Chrome 159)
    #[test]
    fn margins_and_empty_inline_elements_have_fragments_as_in_chrome() {
        let doc = narrow(&[
            "12<b style='margin: 0 1ch'>3</b>",
            "12<b style='margin: 0 1ch; padding: 0 .5ch'>3</b>",
            "12<b style='margin: 0 -1ch'>3</b><b>4</b>",
            "12<b></b>34",
            "12 <b> </b>34",
            "<b></b>",
            "12<br><b></b>",
            "12<br><b></b><br>34",
            "1234567 8<b></b> 90123",
            "12<b style='display: contents'>3</b>",
            "12<b style='position: relative; left: 1ch'></b>",
        ]);
        let ch = {
            let first = doc.query_selector("b").unwrap().unwrap();
            doc.node_client_rects(first)[0].width
        };
        let got: Vec<Vec<(f64, f64, bool)>> = doc
            .query_selector_all(".row")
            .unwrap()
            .into_iter()
            .map(|row| {
                let top = doc.get_client_bounding_rect(row).unwrap().y;
                let b = doc.nodes[row]
                    .children
                    .iter()
                    .copied()
                    .find(|&id| {
                        doc.nodes[id]
                            .data
                            .is_element_with_tag_name(&markup5ever::local_name!("b"))
                    })
                    .unwrap();
                let place = |x: f64| (x / ch * 10.0).round() / 10.0;
                doc.node_client_rects(b)
                    .into_iter()
                    .map(|r| {
                        (
                            place(r.x),
                            place(r.width),
                            r.height > 0.0 && r.y - top < 12.0,
                        )
                    })
                    .collect()
            })
            .collect();
        let want = [
            vec![(3.0, 1.0, true)],
            vec![(3.0, 2.0, true)],
            vec![(1.0, 1.0, true)],
            vec![(2.0, 0.0, true)],
            vec![(3.0, 0.0, true)],
            vec![(0.0, 0.0, false)],
            vec![(0.0, 0.0, false)],
            vec![(0.0, 0.0, true)],
            vec![(1.0, 0.0, true)],
            vec![],
            vec![(3.0, 0.0, true)],
        ];
        assert_eq!(got, want);
    }
}
