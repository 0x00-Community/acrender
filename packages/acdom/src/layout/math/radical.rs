//! acrender: `<msqrt>` and `<mroot>` (MathML Core §3.3.3).

use taffy::{Point, Rect};

use super::font::Axis;
use super::{Contents, Item};
use crate::NodeId;
use crate::layout::LayoutPassState;

impl LayoutPassState<'_> {
    pub(super) fn math_radical(
        &mut self,
        id: NodeId,
        children: &[NodeId],
        has_degree: bool,
    ) -> Option<Contents> {
        let (base, degree) = match (has_degree, children) {
            (false, _) => (self.math_row(id, children), None),
            (true, &[base, degree]) => {
                let base: Item = self.lay_out_in_math(base, None);
                let mut contents = Contents {
                    width: base.width(),
                    ascent: base.ascent(),
                    descent: base.descent(),
                    ..Contents::default()
                };
                contents.put(base, 0.0, 0.0);
                (contents, Some(self.lay_out_in_math(degree, None)))
            }
            _ => return None,
        };
        let font = self.math_font(id)?;
        let constants = font.radical(self.nodes[id].math_is_display());
        let height = base.ascent + base.descent + constants.gap + constants.rule;
        let shape = font
            .glyph('\u{221a}')
            .map(|glyph| font.stretched(glyph, Axis::Down, height));
        let (sign_width, sign_height) = shape
            .as_ref()
            .map_or((0.0, 0.0), |shape| (shape.width, shape.size));
        // (a sign larger than it has to be is so over and under what is in it)
        let gap = constants.gap;
        let ascent = constants.extra + constants.rule + gap + base.ascent;
        let descent = base.descent.max(sign_height + constants.extra - ascent);
        let (before, after) = match &degree {
            Some(degree) => {
                let before = constants.before.max(0.0);
                (before, constants.after.max(-degree.width()))
            }
            None => (0.0, 0.0),
        };
        // (a box around it is as wide as the widest sign there may be)
        let widest = font
            .glyph('\u{221a}')
            .map_or(sign_width, |glyph| font.widest(glyph).max(sign_width));
        let start = degree
            .as_ref()
            .map_or(0.0, |degree| before + degree.width() + after);
        let top = constants.extra - ascent;
        let mut radical = Contents {
            width: start + widest + base.width,
            ascent,
            descent,
            ..Contents::default()
        };
        radical.bars.push(Rect {
            left: start + sign_width,
            right: start + sign_width + base.width,
            top,
            bottom: top + constants.rule,
        });
        radical.glyphs =
            shape.map(|shape| font.placed(&shape, Axis::Down, (start, top + shape.size)));
        for (item, at) in base.items {
            let at = Point {
                x: at.x + start + sign_width,
                ..at
            };
            radical.items.push((item, at));
        }
        if let Some(degree) = degree {
            // (its bottom is that much of the sign over the bottom of it)
            let bottom = top + sign_height - constants.raise * sign_height;
            let y = bottom - degree.descent();
            radical.ascent = radical.ascent.max(degree.ascent() - y);
            radical.put(degree, before, y);
        }
        Some(radical)
    }
}
