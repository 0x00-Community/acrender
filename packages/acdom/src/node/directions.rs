//! acrender: carets in text of both directions (left to right and right to left), where Chrome has them.

use parley::{BoundingBox, BreakReason, Brush, Cluster, Layout};

/// `caret`, one before `byte` of `layout`, where it belongs when a character beside it goes the other way
/// than the paragraph: by the character that does not, or where the line starts or ends in the direction
/// of the paragraph. `upstream` is for a caret at the end of the line that `byte` starts the next one of
pub fn caret_by_paragraph<B: Brush>(
    layout: &Layout<B>,
    byte: usize,
    upstream: bool,
    caret: BoundingBox,
) -> BoundingBox {
    if !is_between_directions(layout, byte) {
        return caret;
    }
    let is_wrapped = |line: &parley::Line<'_, B>| {
        line.text_range().end == byte
            && matches!(
                line.break_reason(),
                BreakReason::Regular | BreakReason::Emergency
            )
    };
    let wrapped = || layout.lines().find(is_wrapped);
    let x = match upstream.then(wrapped).flatten() {
        Some(line) => {
            let metrics = line.metrics();
            let left = metrics.offset + metrics.inline_min_coord;
            match layout.is_rtl() {
                true => Some(left),
                false => Some(left + metrics.advance),
            }
        }
        None => layout.primary_caret(byte).map(|(_, x)| x),
    };
    match x.map(f64::from) {
        Some(x) => BoundingBox::new(x, caret.y0, x + caret.x1 - caret.x0, caret.y1),
        None => caret,
    }
}

/// The characters before and after `byte` of `layout`
fn around<B: Brush>(
    layout: &Layout<B>,
    byte: usize,
) -> (Option<Cluster<'_, B>>, Option<Cluster<'_, B>>) {
    let before = byte.checked_sub(1);
    let before = before.and_then(|at| Cluster::from_byte_index(layout, at));
    (before, Cluster::from_byte_index(layout, byte))
}

/// Whether a character beside `byte` of `layout` goes the other way than the paragraph
pub fn is_between_directions<B: Brush>(layout: &Layout<B>, byte: usize) -> bool {
    let (before, after) = around(layout, byte);
    let mut beside = before.into_iter().chain(after);
    beside.any(|cluster| cluster.is_rtl() != layout.is_rtl())
}

/// Where the character before `byte` of `layout` ends, unless that is on an earlier line, and where the one
/// after it starts
pub fn sides_of_characters<B: Brush>(
    layout: &Layout<B>,
    byte: usize,
) -> (Option<f32>, Option<f32>) {
    let (before, after) = around(layout, byte);
    let line = after.as_ref().map(|after| after.line().text_range());
    let before = before.filter(|before| line.is_none_or(|line| before.line().text_range() == line));
    let side = |cluster: Cluster<'_, B>, ends: bool| {
        let is_right = ends != cluster.is_rtl();
        Some(cluster.visual_offset()? + if is_right { cluster.advance() } else { 0.0 })
    };
    let ends = before.and_then(|before| side(before, true));
    (ends, after.and_then(|after| side(after, false)))
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, test_html};

    /// Where a caret before each character of `text` is in lines 100px wide, and one behind them all
    fn carets(dir: &str, text: &str) -> Vec<i32> {
        let html = format!(
            "<style>body {{ margin: 0 }} p {{ margin: 0; font: 20px/30px monospace; width: 100px }}</style>\
             <p id=p dir={dir}>{text}</p>"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(&html, config);
        doc.resolve(0.0);
        let id = doc.query_selector("#p").unwrap().unwrap();
        let element = doc.nodes[id].element_data().unwrap();
        let layout = &element.inline_layout_data.as_ref().unwrap().layout;
        let ends = text.char_indices().map(|(at, _)| at).chain([text.len()]);
        ends.map(|at| {
            let cursor = parley::Cursor::from_byte_index(layout, at, parley::Affinity::Downstream);
            let bar = cursor.geometry(layout, 0.0);
            super::caret_by_paragraph(layout, at, false, bar).x0.round() as i32
        })
        .collect()
    }

    #[test]
    fn a_caret_is_on_the_side_its_paragraph_goes_on_at() {
        // Chrome 159
        assert_eq!(carets("rtl", "abc"), [100, 76, 88, 64]);
        assert_eq!(carets("rtl", "abc."), [100, 76, 88, 64, 52]);
        assert_eq!(carets("ltr", "abc"), [0, 12, 24, 36]);
        let two_lines = [100, 28, 40, 52, 64, 76, 88, 16, 100, 76, 88, 64];
        assert_eq!(carets("rtl", "abc deg hik"), two_lines);
    }
}
