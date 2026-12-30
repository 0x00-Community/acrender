//! acrender: the start and end edges of an inline element (`<span style="padding: 1px 6px; border-radius: 5px">`).
//! Parley lays out text and inline boxes, not the padding / border / margin of the spans around them, so
//! construction puts a zero-height inline box at both ends of an element that has any of those (or a
//! rounded background), layout gives each the width of its side's margin + border + padding, and paint
//! draws the element's background and border between them, per line (blitz-paint `text.rs`).
//! Their ids are the element's node id with bit 63 set (bit 62 for the end, bit 61 for the room of a
//! list item's inside marker, bit 58 with it for that beside the base of a ruby annotation, bit 60 for the
//! hyphen a line may end with, bit 59 for the mark behind an
//! edge that is repeated on each line, `layout::inline::clones`, and bit 57 for that beside a bracket,
//! `layout::inline::spacing`, which are no edges but as little boxes of
//! their own); slotmap versions (the high 32 bits of a node id) are odd counters that never get near bit 57.
use crate::traits::node_id::NodeId;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct InlineEdge {
    pub node: NodeId,
    pub end: bool,
}

impl InlineEdge {
    const FLAG: u64 = 1 << 63;
    const END: u64 = 1 << 62;
    const MARKER: u64 = 1 << 61;
    const HYPHEN: u64 = 1 << 60;
    const MARK: u64 = 1 << 59;
    const RUBY: u64 = 1 << 58;
    const PUNCTUATION: u64 = 1 << 57;
    const FLAGS: u64 = Self::FLAG
        | Self::END
        | Self::MARKER
        | Self::HYPHEN
        | Self::MARK
        | Self::RUBY
        | Self::PUNCTUATION;

    /// The id of the mark before a bracket that opens in the text of the element `node`, or after one that
    /// closes (`layout::inline::spacing`)
    pub(crate) fn punctuation_id(node: NodeId, end: bool) -> u64 {
        let end = if end { Self::END } else { 0 };
        node.as_u64() | Self::FLAG | Self::PUNCTUATION | end
    }

    /// The element and the side of the bracket that the mark with this id is beside, if it is one
    pub(crate) fn punctuation_of(id: u64) -> Option<Self> {
        (id & (Self::FLAG | Self::PUNCTUATION) == Self::FLAG | Self::PUNCTUATION)
            .then(|| Self::of(id))
            .flatten()
    }

    /// The inline box id of the room before the base that the ruby annotation `annotation` is over, or
    /// after it. It is a room as that of an inside marker is
    pub(crate) fn ruby_id(annotation: NodeId, end: bool) -> u64 {
        let end = if end { Self::END } else { 0 };
        annotation.as_u64() | Self::FLAG | Self::MARKER | Self::RUBY | end
    }

    /// The annotation whose room an inline box id stands for, if it does, and which one
    pub fn ruby_of(id: u64) -> Option<Self> {
        (id & (Self::FLAG | Self::RUBY) == Self::FLAG | Self::RUBY)
            .then(|| Self::of(id))
            .flatten()
    }

    /// The id of the mark behind this edge
    pub(crate) fn mark_id(self) -> u64 {
        self.id() | Self::MARK
    }

    /// The edge that the mark with this id is behind, if it is a mark
    pub(crate) fn marked(id: u64) -> Option<Self> {
        (id & (Self::FLAG | Self::MARK) == Self::FLAG | Self::MARK)
            .then(|| Self::of(id))
            .flatten()
    }

    /// The inline box id of the hyphen of the element `node`, behind a soft hyphen in its text
    pub(crate) fn hyphen_id(node: NodeId) -> u64 {
        node.as_u64() | Self::FLAG | Self::HYPHEN
    }

    /// The element whose hyphen an inline box id stands for, if it does
    pub fn hyphen_of(id: u64) -> Option<NodeId> {
        (id & (Self::FLAG | Self::HYPHEN) == Self::FLAG | Self::HYPHEN)
            .then(|| NodeId::from_u64(id & !Self::FLAGS))
    }

    /// The inline box id of the room that the inside marker of the list item `item` takes before
    /// its content: a symbol, or the gap after an image
    pub(crate) fn marker_id(item: NodeId) -> u64 {
        item.as_u64() | Self::FLAG | Self::MARKER
    }

    /// The list item whose inside marker an inline box id stands for, if it does
    pub fn marker_of(id: u64) -> Option<NodeId> {
        (id & (Self::FLAG | Self::MARKER) == Self::FLAG | Self::MARKER)
            .then(|| NodeId::from_u64(id & !Self::FLAGS))
    }

    /// The inline box id of this edge
    pub fn id(self) -> u64 {
        self.node.as_u64() | Self::FLAG | if self.end { Self::END } else { 0 }
    }

    /// The edge an inline box id stands for, if it is one (or a marker's room or a hyphen, which count
    /// as a start edge here)
    pub fn of(id: u64) -> Option<Self> {
        (id & Self::FLAG != 0).then(|| Self {
            node: NodeId::from_u64(id & !Self::FLAGS),
            end: id & Self::END != 0,
        })
    }

    /// Whether an inline element needs edges: padding or a margin along the line, any border, or a
    /// background with rounded corners
    pub fn needed(style: &acss::ComputedStyle) -> bool {
        use acss::properties::keywords::BorderStyle;
        use acss::values::calc::ComputedLp;
        let g = &style.groups;
        let zero =
            |lp: &ComputedLp| matches!(lp, ComputedLp::Px(v) | ComputedLp::Percent(v) if *v == 0.0);
        let border = [
            (g.border_top_width().0, *g.border_top_style()),
            (g.border_right_width().0, *g.border_right_style()),
            (g.border_bottom_width().0, *g.border_bottom_style()),
            (g.border_left_width().0, *g.border_left_style()),
        ]
        .iter()
        .any(|(w, s)| !matches!(s, BorderStyle::None | BorderStyle::Hidden) && *w > 0.0);
        let radius = [
            g.border_top_left_radius(),
            g.border_top_right_radius(),
            g.border_bottom_right_radius(),
            g.border_bottom_left_radius(),
        ]
        .iter()
        .any(|r| !zero(&r.horizontal) || !zero(&r.vertical));
        let background = g.background_color().resolve(g.color()).alpha > 0.0;
        border || (radius && background) || Self::beside(style)
    }

    /// Whether a span with this style has padding, a border or a margin before or after its content
    /// in the line, which make a line even of a span with nothing in it (CSS2 §9.4.2)
    pub fn beside(style: &acss::ComputedStyle) -> bool {
        let (before, after) = Self::sides(style);
        before || after
    }

    /// Whether it has any before its content, and whether after
    pub(crate) fn sides(style: &acss::ComputedStyle) -> (bool, bool) {
        Self::sides_with(style, true)
    }

    /// Whether it has padding or a border there
    pub(crate) fn drawn_sides(style: &acss::ComputedStyle) -> (bool, bool) {
        Self::sides_with(style, false)
    }

    fn sides_with(style: &acss::ComputedStyle, margins: bool) -> (bool, bool) {
        use acss::properties::keywords::{BorderStyle, Direction};
        use acss::values::calc::ComputedLp;
        use acss::values::length::ComputedMargin;
        let g = &style.groups;
        let zero =
            |lp: &ComputedLp| matches!(lp, ComputedLp::Px(v) | ComputedLp::Percent(v) if *v == 0.0);
        let margin = |m: &ComputedMargin| margins && matches!(m, ComputedMargin::Lp(l) if !zero(l));
        let border = |width: f32, style: BorderStyle| {
            !matches!(style, BorderStyle::None | BorderStyle::Hidden) && width > 0.0
        };
        let axes = style.axes;
        let is_vertical = cfg!(feature = "writing-mode") && axes.vertical;
        let (first, last) = match is_vertical {
            true => (
                !zero(g.padding_top())
                    || margin(g.margin_top())
                    || border(g.border_top_width().0, *g.border_top_style()),
                !zero(g.padding_bottom())
                    || margin(g.margin_bottom())
                    || border(g.border_bottom_width().0, *g.border_bottom_style()),
            ),
            false => (
                !zero(g.padding_left())
                    || margin(g.margin_left())
                    || border(g.border_left_width().0, *g.border_left_style()),
                !zero(g.padding_right())
                    || margin(g.margin_right())
                    || border(g.border_right_width().0, *g.border_right_style()),
            ),
        };
        // The lines of `sideways-lr` go up
        let goes_up = is_vertical && axes.sideways_lr;
        match (*g.direction() == Direction::Rtl) != goes_up {
            true => (last, first),
            false => (first, last),
        }
    }
}
