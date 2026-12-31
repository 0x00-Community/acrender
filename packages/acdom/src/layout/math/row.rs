//! acrender: boxes beside each other on one baseline (MathML Core §3.3.1).

use super::font::Axis;
use super::operator::Stretch;
use super::{Contents, Item};
use crate::NodeId;
use crate::layout::LayoutPassState;

impl LayoutPassState<'_> {
    pub(super) fn math_row(&mut self, id: NodeId, children: &[NodeId]) -> Contents {
        let items = self.math_line(id, children);
        let mut row = Contents::default();
        // (the space of an operator with something around it is around all of that)
        let is_formula =
            (self.nodes[id].element_data()).is_some_and(|el| &*el.name.local == "math");
        let is_operator = !is_formula && self.embellished_core(id).is_some();
        for item in items {
            let core = self.embellished_core(item.id).filter(|_| !is_operator);
            let operator = core.map(|core| self.operator(core));
            let (before, after) = operator.map_or((0.0, 0.0), |of| (of.lspace, of.rspace));
            row.ascent = row.ascent.max(item.ascent());
            row.descent = row.descent.max(item.descent());
            row.width += before;
            let (at, width) = (row.width, item.width());
            row.italic = item.italic;
            row.put(item, at, 0.0);
            row.width += width + after;
        }
        if children.len() != 1 {
            row.italic = 0.0;
        }
        row
    }

    /// The boxes of a row, those that stretch as high as the others are
    fn math_line(&mut self, id: NodeId, children: &[NodeId]) -> Vec<Item> {
        let asked = self.nodes[id].math_data().and_then(|data| data.stretch);
        let stretching: Vec<bool> = (children.iter())
            .map(|&child| self.math_stretches(child, Axis::Down))
            .collect();
        let across = children
            .iter()
            .any(|&child| self.math_stretches(child, Axis::Across));
        if let Some(stretch @ Stretch::Across(_)) = asked.filter(|_| across) {
            return (children.iter())
                .map(|&child| {
                    let own = self.math_stretches(child, Axis::Across).then_some(stretch);
                    self.lay_out_in_math(child, own)
                })
                .collect();
        }
        let mut items: Vec<Option<Item>> = (children.iter().zip(&stretching))
            .map(|(&child, &stretches)| match stretches {
                true => None,
                false => Some(self.lay_out_in_math(child, None)),
            })
            .collect();
        let target = match asked {
            Some(stretch @ Stretch::Down(..)) => stretch,
            _ if stretching.iter().all(|stretches| *stretches) => {
                // (as large as they are where nothing is to be reached)
                let (mut ascent, mut descent) = (0.0_f32, 0.0_f32);
                for &child in children {
                    let own = self.lay_out_in_math(child, Some(Stretch::Down(0.0, 0.0)));
                    ascent = ascent.max(own.ascent());
                    descent = descent.max(own.descent());
                }
                Stretch::Down(ascent, descent)
            }
            _ => {
                let known = || items.iter().flatten();
                Stretch::Down(
                    known().map(Item::ascent).fold(0.0, f32::max),
                    known().map(Item::descent).fold(0.0, f32::max),
                )
            }
        };
        for ((item, &child), &stretches) in items.iter_mut().zip(children).zip(&stretching) {
            if stretches {
                *item = Some(self.lay_out_in_math(child, Some(target)));
            }
        }
        items.into_iter().flatten().collect()
    }
}
