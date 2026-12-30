//! How an item is laid out that is level with others by its baseline (css-align-3 §9). Taffy only knows the
//! first baselines of the items of a row: for others it is told that an item is at a side of its line or its
//! area, and what puts it level there is part of its margin on that side.

use std::ops::Deref;

use acss::ComputedStyle;
use acss::values::align::AlignValue;
use taffy::{AlignItems, LengthPercentageAuto, Rect};

use crate::TaffyAcssStyle;

/// The side of its line or its area an item is at, along one axis
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct LevelSide {
    /// Whether it is the right or the bottom one
    pub is_far: bool,
    /// What Taffy calls that
    pub alignment: AlignItems,
    /// The margin there instead of its own, once that is known
    pub margin: Option<f32>,
}

/// Whether `align` puts an item level with others by its baseline, and whether by its last one
pub fn level_by_last(align: AlignValue) -> Option<bool> {
    match align.value {
        "baseline" => Some(false),
        "last baseline" => Some(true),
        _ => None,
    }
}

impl<T: Deref<Target = ComputedStyle>> TaffyAcssStyle<'_, T> {
    pub(crate) fn leveled(&self, margin: Rect<LengthPercentageAuto>) -> Rect<LengthPercentageAuto> {
        let side = |axis: usize, is_far: bool, own: LengthPercentageAuto| {
            let side = self.level[axis].filter(|side| side.is_far == is_far);
            let margin = side.and_then(|side| side.margin);
            margin.map_or(own, LengthPercentageAuto::length)
        };
        Rect {
            left: side(0, false, margin.left),
            right: side(0, true, margin.right),
            top: side(1, false, margin.top),
            bottom: side(1, true, margin.bottom),
        }
    }
}
