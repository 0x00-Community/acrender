//! acrender: `<mfrac>` (MathML Core §3.3.2).

use taffy::Rect;

use super::Contents;
use crate::NodeId;
use crate::layout::LayoutPassState;

impl LayoutPassState<'_> {
    pub(super) fn math_fraction(&mut self, id: NodeId, children: &[NodeId]) -> Option<Contents> {
        let &[over, under] = children else {
            return None;
        };
        let font = self.math_font(id)?;
        let constants = font.fraction(self.nodes[id].math_is_display());
        let own = font.fraction_rule();
        let thickness = self
            .math_length(id, "linethickness", Some(own))
            .unwrap_or(own)
            .max(0.0);
        let axis = font.axis();
        let over = self.lay_out_in_math(over, None);
        let under = self.lay_out_in_math(under, None);
        let (up, down) = if thickness > 0.0 {
            let half = thickness / 2.0;
            (
                (constants.up).max(axis + half + constants.gap_over + over.descent()),
                (constants.down).max(half - axis + constants.gap_under + under.ascent()),
            )
        } else {
            let (up, down) = (constants.stack_up, constants.stack_down);
            let gap = up - over.descent() + down - under.ascent();
            let more = (constants.stack_gap - gap).max(0.0) / 2.0;
            (up + more, down + more)
        };
        let width = over.width().max(under.width());
        let half = thickness / 2.0;
        let mut fraction = Contents {
            width,
            ascent: (up + over.ascent()).max(under.ascent() - down),
            descent: (down + under.descent()).max(over.descent() - up),
            ..Contents::default()
        };
        if thickness > 0.0 {
            fraction.ascent = fraction.ascent.max(axis + half);
            fraction.descent = fraction.descent.max(half - axis);
            fraction.bars.push(Rect {
                left: 0.0,
                right: width,
                top: -axis - half,
                bottom: half - axis,
            });
        }
        let middle = |item: &super::Item| (width - item.width()) / 2.0;
        let (over_at, under_at) = (middle(&over), middle(&under));
        fraction.put(over, over_at, -up);
        fraction.put(under, under_at, down);
        Some(fraction)
    }
}
