//! acrender: the first line of an inline root that has styles of its own (`layout::first_line`): it
//! ends where it is broken with them, and what is after it is built without.
use parley::IndentOptions;

use super::build_inline_layout_into;
use crate::layout::LayoutPassState;
use crate::layout::first_line::end_of;
use crate::node::TextLayout;
use crate::traits::node_id::NodeId;

impl LayoutPassState<'_> {
    /// Builds `text`, that of the inline root `node_id`, another time
    pub(super) fn build_again(&mut self, node_id: NodeId, text: &mut TextLayout) {
        text.content_widths = None;
        let scale = self.viewport.scale();
        let doc = &mut *self.doc;
        let fonts = doc.font_ctx.clone();
        let mut fonts = fonts
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        build_inline_layout_into(
            &doc.nodes,
            &mut doc.layout_ctx,
            &mut fonts,
            text,
            scale,
            node_id,
        );
    }

    /// Before the lines of `text` are broken: it is all in its first line, up to the first forced
    /// break. Whether that has styles of its own
    pub(super) fn open_first_line(&mut self, node_id: NodeId, text: &mut TextLayout) -> bool {
        let Some(line) = &mut text.first_line else {
            return false;
        };
        if line.end.take().is_some() {
            self.disturbances += 1;
            self.build_again(node_id, text);
        }
        true
    }

    /// Once the first line of `text`, `width` wide, is broken: how many characters it keeps. The text is
    /// built again where more follows, with the styles of the first line only there
    pub(super) fn close_first_line(
        &mut self,
        node_id: NodeId,
        text: &mut TextLayout,
        inputs: taffy::LayoutInput,
        (width, indent): (f32, (f32, IndentOptions)),
    ) -> Option<u32> {
        let range = text.layout.lines().next()?.text_range();
        let chars = text.text[range.clone()].chars().count();
        let end = end_of(&self.nodes, text, range.end);
        if end.is_some()
            && let Some(line) = &mut text.first_line
        {
            line.end = end;
            self.build_again(node_id, text);
            let scale = self.viewport.scale();
            let known = (
                text.rtl_edges.as_deref(),
                &text.rubies,
                (&text.on_middle, &text.middles, &text.raised),
            );
            self.size_inline_boxes(&mut text.layout, known, inputs, scale);
            self.settle_tabs(node_id, text, Some(width + super::slack(scale)), indent);
        }
        Some(u32::try_from(chars).unwrap_or(u32::MAX))
    }
}
