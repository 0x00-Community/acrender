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
    /// What is highlighted now, those painted first first; a name comes once
    pub fn set_text_highlights(&mut self, highlights: Vec<TextHighlight>) {
        self.text_highlights = highlights;
    }

    pub fn text_highlights(&self) -> &[TextHighlight] {
        &self.text_highlights
    }
}
