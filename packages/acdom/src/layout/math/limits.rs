//! acrender: what is small under and over a base: `<munder>`, `<mover>` and `<munderover>` (MathML Core §3.4.2).

use super::font::Axis;
use super::operator::{Stretch, Traits};
use super::{Contents, Item, Limits};
use crate::NodeId;
use crate::layout::LayoutPassState;

/// How far what is under or over a base is from it
#[derive(Clone, Copy, Default)]
struct Room {
    /// Between the two
    gap: f32,
    /// From the edge of the base to the baseline of the other, at least
    shift: f32,
    /// Beyond the other
    extra: f32,
}

impl LayoutPassState<'_> {
    fn says_true(&self, node: NodeId, name: &str) -> bool {
        let value = self.nodes[node].attr(markup5ever::LocalName::from(name));
        value.is_some_and(|value| value.eq_ignore_ascii_case("true"))
    }

    pub(super) fn math_limits(
        &mut self,
        id: NodeId,
        children: &[NodeId],
        limits: Limits,
    ) -> Option<Contents> {
        let (base, under, over) = match (limits, children) {
            (Limits::Under, &[base, under]) => (base, Some(under), None),
            (Limits::Over, &[base, over]) => (base, None, Some(over)),
            (Limits::Both, &[base, under, over]) => (base, Some(under), Some(over)),
            _ => return None,
        };
        let core = self.embellished_core(base).map(|core| self.operator(core));
        let has = |of: Traits| core.as_ref().is_some_and(|core| core.traits.contains(of));
        if has(Traits::MOVES_LIMITS) && !self.nodes[id].math_is_display() {
            return self.math_scripted(id, base, (Vec::new(), vec![(under, over)]), None);
        }
        let is_large = has(Traits::LARGE) && !has(Traits::STRETCHY);
        let is_stretched =
            has(Traits::STRETCHY) && (core.as_ref()).is_some_and(|core| core.axis == Axis::Across);

        let asked = self.nodes[id].math_data().and_then(|data| data.stretch);
        let least = match asked {
            Some(Stretch::Across(width)) => width,
            _ => 0.0,
        };
        let boxes = [Some(base), under, over];
        let mut items = self.as_wide_as_each_other(&boxes, least).into_iter();
        let as_high = asked.filter(|stretch| {
            matches!(stretch, Stretch::Down(..)) && self.math_stretches(base, Axis::Down)
        });
        let base = match (items.next()??, as_high) {
            (_, Some(stretch)) => self.lay_out_in_math(base, Some(stretch)),
            (item, None) => item,
        };
        let (under, over) = (items.next()?, items.next()?);

        let font = self.math_font(id)?;
        let bars = font.bars();
        let (room_under, room_over) = if is_large {
            let limits = font.limits();
            (
                Room {
                    gap: limits.under_gap,
                    shift: limits.under_drop,
                    extra: 0.0,
                },
                Room {
                    gap: limits.over_gap,
                    shift: limits.over_rise,
                    extra: 0.0,
                },
            )
        } else if is_stretched {
            let stack = font.stretch_stack();
            (
                Room {
                    gap: stack.under_gap,
                    shift: stack.under_drop,
                    extra: 0.0,
                },
                Room {
                    gap: stack.over_gap,
                    shift: stack.over_rise,
                    extra: 0.0,
                },
            )
        } else {
            let under = match self.says_true(id, "accentunder") {
                true => 0.0,
                false => bars.under_gap,
            };
            let over = match self.says_true(id, "accent") {
                true => (font.accent_base_height() - base.ascent()).max(0.0),
                false => bars.over_gap,
            };
            (
                Room {
                    gap: under,
                    shift: f32::MIN,
                    extra: bars.under_extra,
                },
                Room {
                    gap: over,
                    shift: f32::MIN,
                    extra: bars.over_extra,
                },
            )
        };

        let italic = if is_large { base.italic } else { 0.0 };
        let all = [
            (Some(&base), 0.0),
            (under.as_ref(), -italic / 2.0),
            (over.as_ref(), italic / 2.0),
        ];
        // (from the middle)
        let (mut left, mut right) = (0.0_f32, 0.0_f32);
        for (item, moved) in all {
            if let Some(item) = item {
                left = left.max(item.width() / 2.0 - moved);
                right = right.max(item.width() / 2.0 + moved);
            }
        }
        let mut out = Contents {
            width: left + right,
            ascent: base.ascent(),
            descent: base.descent(),
            ..Contents::default()
        };
        let at = |item: &Item, moved: f32| left + moved - item.width() / 2.0;
        let base_edges = (base.ascent(), base.descent());
        let x = at(&base, 0.0);
        out.put(base, x, 0.0);
        if let Some(under) = under {
            let down = base_edges.1 + (room_under.gap + under.ascent()).max(room_under.shift);
            out.descent = out.descent.max(down + under.descent() + room_under.extra);
            let x = at(&under, -italic / 2.0);
            out.put(under, x, down);
        }
        if let Some(over) = over {
            let up = base_edges.0 + (room_over.gap + over.descent()).max(room_over.shift);
            out.ascent = out.ascent.max(up + over.ascent() + room_over.extra);
            let x = at(&over, italic / 2.0);
            out.put(over, x, -up);
        }
        Some(out)
    }

    /// The boxes under each other, those that stretch as wide as the others are and at least `least`
    fn as_wide_as_each_other(&mut self, ids: &[Option<NodeId>], least: f32) -> Vec<Option<Item>> {
        let stretching: Vec<bool> = (ids.iter())
            .map(|id| id.is_some_and(|id| self.math_stretches(id, Axis::Across)))
            .collect();
        let all = (ids.iter().zip(&stretching)).all(|(id, stretches)| id.is_none() || *stretches);
        let mut items: Vec<Option<Item>> = (ids.iter().zip(&stretching))
            .map(|(id, &stretches)| {
                let id = id.filter(|_| all || !stretches);
                id.map(|id| self.lay_out_in_math(id, None))
            })
            .collect();
        let widths = items.iter().flatten().map(|item| item.size.width);
        let target = Stretch::Across(widths.fold(least, f32::max));
        for ((item, id), stretches) in items.iter_mut().zip(ids).zip(stretching) {
            if let Some(id) = id.filter(|_| stretches) {
                *item = Some(self.lay_out_in_math(id, Some(target)));
            }
        }
        items
    }
}
