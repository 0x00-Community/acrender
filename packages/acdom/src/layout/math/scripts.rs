//! acrender: what is small beside a base: `<msub>`, `<msup>`, `<msubsup>` and `<mmultiscripts>` (MathML Core
//! §3.4.1 and §3.4.3).

use super::font::ScriptConstants;
use super::{Contents, Item, MathBox, Scripts};
use crate::NodeId;
use crate::layout::LayoutPassState;

/// The scripts at one place beside the base
type Pair = (Option<Item>, Option<Item>);

/// How far the scripts are down and up from the baseline
fn shifts(base: &Item, pairs: &[&Pair], constants: &ScriptConstants) -> (f32, f32) {
    let mut down = 0.0_f32;
    let mut up = 0.0_f32;
    for (sub, sup) in pairs {
        let own_down = sub.as_ref().map(|sub| {
            constants
                .down
                .max(base.descent() + constants.sub_drop_min)
                .max(sub.ascent() - constants.sub_top_max)
        });
        let own_up = sup.as_ref().map(|sup| {
            constants
                .up
                .max(base.ascent() - constants.sup_drop_max)
                .max(constants.sup_bottom_min + sup.descent())
        });
        let (own_down, own_up) = match (own_down, own_up, sub, sup) {
            (Some(own_down), Some(own_up), Some(sub), Some(sup)) => {
                let gap = own_down - sub.ascent() + own_up - sup.descent();
                let more = constants.gap_min - gap;
                if more > 0.0 {
                    let raised = (constants.sup_bottom_max - (own_up - sup.descent()))
                        .max(0.0)
                        .min(more);
                    (own_down + more - raised, own_up + raised)
                } else {
                    (own_down, own_up)
                }
            }
            (own_down, own_up, ..) => (own_down.unwrap_or(0.0), own_up.unwrap_or(0.0)),
        };
        down = down.max(own_down);
        up = up.max(own_up);
    }
    (down, up)
}

impl LayoutPassState<'_> {
    pub(super) fn math_scripts(
        &mut self,
        id: NodeId,
        children: &[NodeId],
        scripts: Scripts,
    ) -> Option<Contents> {
        let is_valid = match scripts {
            Scripts::Sub | Scripts::Sup => children.len() == 2,
            Scripts::SubSup => children.len() == 3,
            Scripts::Multi => true,
        };
        if !is_valid {
            return None;
        }
        let (&base, rest) = children.split_first()?;
        let mut before = Vec::new();
        let mut after = Vec::new();
        let mut separator = None;
        match (scripts, rest) {
            (Scripts::Sub, &[sub]) => after.push((Some(sub), None)),
            (Scripts::Sup, &[sup]) => after.push((None, Some(sup))),
            (Scripts::SubSup, &[sub, sup]) => after.push((Some(sub), Some(sup))),
            _ => {
                let is_separator = |id: &NodeId| {
                    let element = self.nodes[*id].element_data();
                    element.is_some_and(|el| &*el.name.local == "mprescripts")
                };
                if is_separator(&base) {
                    return None;
                }
                let at = rest.iter().position(is_separator);
                separator = at.map(|at| rest[at]);
                let (post, pre) = match at {
                    Some(at) => (&rest[..at], &rest[at + 1..]),
                    None => (rest, &[][..]),
                };
                let (post, odd) = post.as_chunks::<2>();
                let (pre, also_odd) = pre.as_chunks::<2>();
                if !odd.is_empty() || !also_odd.is_empty() || pre.iter().flatten().any(is_separator)
                {
                    return None;
                }
                after.extend(post.iter().map(|&[sub, sup]| (Some(sub), Some(sup))));
                before.extend(pre.iter().map(|&[sub, sup]| (Some(sub), Some(sup))));
            }
        }
        self.math_scripted(id, base, (before, after), separator)
    }

    /// `base` with the scripts before and after it
    pub(super) fn math_scripted(
        &mut self,
        id: NodeId,
        base: NodeId,
        (before, after): (Vec<ScriptIds>, Vec<ScriptIds>),
        separator: Option<NodeId>,
    ) -> Option<Contents> {
        let font = self.math_font(id)?;
        let constants = font.scripts(self.nodes[id].math_is_cramped());
        let base = self.lay_out_in_math(base, None);
        let mut lay_out = |ids: Vec<ScriptIds>| -> Vec<Pair> {
            (ids.into_iter())
                .map(|(sub, sup)| {
                    let mut lay_out =
                        |id: Option<NodeId>| id.map(|id| self.lay_out_in_math(id, None));
                    (lay_out(sub), lay_out(sup))
                })
                .collect()
        };
        let (before, after) = (lay_out(before), lay_out(after));
        let separator = separator.map(|id| self.lay_out_in_math(id, None));
        let pairs: Vec<&Pair> = before.iter().chain(&after).collect();
        let (down, up) = shifts(&base, &pairs, &constants);
        let mut out = Contents {
            ascent: base.ascent(),
            descent: base.descent(),
            ..Contents::default()
        };
        for (sub, sup) in &pairs {
            for (item, y) in [(sub, down), (sup, -up)] {
                if let Some(item) = item {
                    out.ascent = out.ascent.max(item.ascent() - y);
                    out.descent = out.descent.max(item.descent() + y);
                }
            }
        }
        let width_of = |item: &Option<Item>| item.as_ref().map_or(0.0, Item::width);
        for (sub, sup) in before {
            let width = width_of(&sub).max(width_of(&sup));
            out.width += constants.space_after;
            for (item, y) in [(sub, down), (sup, -up)] {
                if let Some(item) = item {
                    let x = out.width + width - item.width();
                    out.put(item, x, y);
                }
            }
            out.width += width;
        }
        if let Some(separator) = separator {
            let x = out.width;
            out.put(separator, x, 0.0);
        }
        // (what is under the end of a sign that leans to the right is under its foot)
        let italic = match self.is_large_operator(base.id) {
            true => base.italic,
            false => 0.0,
        };
        let base_width = base.width();
        let x = out.width;
        out.put(base, x, 0.0);
        out.width += base_width;
        for (index, (sub, sup)) in after.into_iter().enumerate() {
            let back = if index == 0 { italic } else { 0.0 };
            let width = (width_of(&sub) - back).max(width_of(&sup));
            let x = out.width;
            if let Some(sub) = sub {
                out.put(sub, x - back, down);
            }
            if let Some(sup) = sup {
                out.put(sup, x, -up);
            }
            out.width += width + constants.space_after;
        }
        Some(out)
    }

    /// Whether the operator that `node` is about is one that is larger in display style
    pub(super) fn is_large_operator(&self, node: NodeId) -> bool {
        matches!(
            self.nodes[node].math_box(),
            Some(MathBox::Operator | MathBox::Row | MathBox::Padded)
        ) && self.embellished_core(node).is_some_and(|core| {
            let operator = self.operator(core);
            operator.traits.contains(super::operator::Traits::LARGE)
        })
    }
}

/// The ids of a [`Pair`]
pub(super) type ScriptIds = (Option<NodeId>, Option<NodeId>);
