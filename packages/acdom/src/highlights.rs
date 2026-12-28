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

impl BaseDocument {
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
