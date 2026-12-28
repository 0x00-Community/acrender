//! acrender: the ranges of the text that a page highlights by a name (css-highlight-api-1), which its
//! `::highlight(name)` rules give a look. The host says where they are in the laid-out texts, and says so
//! again after a layout.

use crate::{BaseDocument, NodeId};

/// The text that is highlighted by one name
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextHighlight {
    pub name: Box<str>,
    /// Inline roots, each with a range of bytes of its text (see [`BaseDocument::text_ranges_between`])
    pub ranges: Vec<(NodeId, usize, usize)>,
}

/// The character under a caret that is a block (`caret-shape: block`), which is painted in the colours of the caret
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TextCaret {
    /// The element whose style says how the caret looks
    pub element: NodeId,
    /// The inline root, and the bytes of its text
    pub range: (NodeId, usize, usize),
}

impl BaseDocument {
    pub fn set_text_caret(&mut self, caret: Option<TextCaret>) {
        self.text_caret = caret;
    }

    pub fn text_caret(&self) -> Option<TextCaret> {
        self.text_caret
    }

    /// How wide a "0" is in the font of `node`, in px of the page
    pub fn zero_advance(&self, node: NodeId) -> f64 {
        let style = self.get_node(node).and_then(|n| n.style());
        style.map_or(0.0, |style| {
            let zoom = f64::from(style.effective_zoom());
            crate::font_metrics::zero_advance(&self.font_ctx, style) * zoom
        })
    }

    /// What is highlighted now, those painted first first; a name comes once, and what several of its ranges
    /// hold is painted once
    pub fn set_text_highlights(&mut self, mut highlights: Vec<TextHighlight>) {
        for highlight in &mut highlights {
            let ranges = &mut highlight.ranges;
            ranges.sort_unstable();
            ranges.dedup_by(|next, last| {
                let goes_on = next.0 == last.0 && next.1 <= last.2;
                if goes_on {
                    last.2 = last.2.max(next.2);
                }
                goes_on
            });
        }
        self.text_highlights = highlights;
    }

    pub fn text_highlights(&self) -> &[TextHighlight] {
        &self.text_highlights
    }

    /// How often the document was laid out: what is in the laid-out texts by its place there, as the
    /// highlights and the selection are, is to be placed again when this is another number
    pub fn layouts(&self) -> u64 {
        self.layouts
    }
}
