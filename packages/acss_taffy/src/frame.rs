//! acrender: the axes a Taffy algorithm runs in (`writing-mode` feature), the acss counterpart of
//! `stylo_taffy::WritingModeExt`.
//!
//! Taffy is a horizontal-tb engine: `width`/x is the inline axis and `height`/+y the block axis.
//! When a box has a vertical `writing-mode`, Blitz runs Taffy in that box's axes: Taffy's x axis
//! is the physical y axis (top to bottom) and Taffy's y axis is the writing mode's block axis
//! (right-to-left for `vertical-rl`/`sideways-rl`, left-to-right for `vertical-lr`/`sideways-lr`).
//! A [`Frame`] maps physical values into those axes. Without the `writing-mode` feature every
//! frame is horizontal and the mappings are the identity.

#[cfg(feature = "floats")]
use acss::properties::keywords;
use acss::properties::{LogicalSide, PhysicalSide, WritingAxes};

#[cfg(feature = "floats")]
use crate::convert;

/// The writing mode of the algorithm laying a box out
#[derive(Copy, Clone, Debug, PartialEq, Eq, Default)]
pub struct Frame(pub WritingAxes);

impl Frame {
    /// Whether Taffy's axes are swapped relative to the physical axes (a vertical writing mode)
    #[inline(always)]
    pub fn swaps_axes(self) -> bool {
        cfg!(feature = "writing-mode") && self.0.vertical
    }

    /// Whether the line-left side is physically the bottom (only `sideways-lr`)
    #[inline]
    pub fn line_left_is_bottom(self) -> bool {
        cfg!(feature = "writing-mode") && self.0.sideways_lr
    }

    #[inline]
    fn block_start(axes: WritingAxes) -> PhysicalSide {
        axes.physical(LogicalSide::BlockStart)
    }

    #[inline]
    fn inline_start(axes: WritingAxes) -> PhysicalSide {
        axes.physical(LogicalSide::InlineStart)
    }

    /// The physical side that is Taffy's left (inline-axis start, `x = 0`)
    #[inline]
    fn taffy_left_side(self) -> PhysicalSide {
        if self.swaps_axes() {
            PhysicalSide::Top
        } else {
            PhysicalSide::Left
        }
    }

    /// Taffy `direction` of a box with writing axes `own` laid out in this frame: `Ltr` if the
    /// box's start edge along the frame's inline axis is Taffy's left side. For a box orthogonal
    /// to the frame that edge is its block-start side.
    #[inline]
    pub fn direction_of(self, own: WritingAxes) -> taffy::Direction {
        let ltr = if cfg!(feature = "writing-mode") {
            let own_start = if own.vertical == self.0.vertical {
                Self::inline_start(own)
            } else {
                Self::block_start(own)
            };
            own_start == self.taffy_left_side()
        } else {
            !own.rtl
        };
        if ltr {
            taffy::Direction::Ltr
        } else {
            taffy::Direction::Rtl
        }
    }

    /// Taffy `direction` of a box laid out in its own writing mode
    #[inline]
    pub fn direction(self) -> taffy::Direction {
        self.direction_of(self.0)
    }

    /// Whether the `left` alignment keyword (line-left) is Taffy's `end` in the inline axis
    #[inline]
    pub fn inline_left_is_end(self) -> bool {
        (self.direction() == taffy::Direction::Rtl) != self.line_left_is_bottom()
    }

    /// Whether the physical `left` is Taffy's `end` in the block axis (`vertical-rl`/`sideways-rl`)
    #[inline]
    pub fn block_left_is_end(self) -> bool {
        self.swaps_axes() && Self::block_start(self.0) == PhysicalSide::Right
    }

    /// Whether the start edge of a box with writing axes `own` along the frame's block axis is
    /// the frame's block-end side: its block-start for parallel writing modes, its inline-start
    /// for orthogonal ones
    #[inline]
    pub fn block_start_is_reversed(self, own: WritingAxes) -> bool {
        if !cfg!(feature = "writing-mode") {
            return false;
        }
        let own_start = if own.vertical == self.0.vertical {
            Self::block_start(own)
        } else {
            Self::inline_start(own)
        };
        own_start != Self::block_start(self.0)
    }

    /// Map a physical rect into Taffy's axes
    #[inline]
    pub fn logical_rect<T>(self, physical: taffy::Rect<T>) -> taffy::Rect<T> {
        if !self.swaps_axes() {
            return physical;
        }
        let (block_start, block_end) = if self.0.vertical_lr {
            (physical.left, physical.right)
        } else {
            (physical.right, physical.left)
        };
        taffy::Rect {
            left: physical.top,
            right: physical.bottom,
            top: block_start,
            bottom: block_end,
        }
    }

    /// Map a rect in Taffy's axes back to physical sides (the inverse of [`Self::logical_rect`])
    #[inline]
    pub fn physical_rect<T>(self, logical: taffy::Rect<T>) -> taffy::Rect<T> {
        if !self.swaps_axes() {
            return logical;
        }
        let (left, right) = if self.0.vertical_lr {
            (logical.top, logical.bottom)
        } else {
            (logical.bottom, logical.top)
        };
        taffy::Rect {
            left,
            right,
            top: logical.left,
            bottom: logical.right,
        }
    }

    /// Whether the writing mode is vertical (whatever the `writing-mode` feature)
    #[inline]
    pub fn is_vertical(self) -> bool {
        self.0.vertical
    }

    /// Whether the block axis runs left to right (`vertical-lr`, `sideways-lr`)
    #[inline]
    pub fn is_vertical_lr(self) -> bool {
        self.0.vertical_lr
    }

    /// Map a physical size into Taffy's axes
    #[inline(always)]
    pub fn logical_size<T>(self, physical: taffy::Size<T>) -> taffy::Size<T> {
        if self.swaps_axes() {
            physical.transpose()
        } else {
            physical
        }
    }

    /// Map a physical point into Taffy's axes
    #[inline(always)]
    pub fn logical_point<T>(self, physical: taffy::Point<T>) -> taffy::Point<T> {
        if self.swaps_axes() {
            physical.transpose()
        } else {
            physical
        }
    }

    /// Map a physical aspect ratio (width / height) into Taffy's axes
    #[inline(always)]
    pub fn logical_aspect_ratio(self, physical: Option<f32>) -> Option<f32> {
        if self.swaps_axes() {
            physical.map(|ratio| 1.0 / ratio)
        } else {
            physical
        }
    }

    /// Map a line-relative `float` into Taffy's axes
    #[cfg(feature = "floats")]
    #[inline]
    pub fn logical_float(self, float: taffy::Float) -> taffy::Float {
        match float {
            taffy::Float::Left if self.line_left_is_bottom() => taffy::Float::Right,
            taffy::Float::Right if self.line_left_is_bottom() => taffy::Float::Left,
            other => other,
        }
    }

    /// `float` of a box in this frame, whose `direction` its `inline-start` and `inline-end` go by
    #[cfg(feature = "floats")]
    #[inline]
    pub fn float(self, float: keywords::Float) -> taffy::Float {
        let starts_left = self.direction() == taffy::Direction::Ltr;
        match float {
            keywords::Float::InlineStart if starts_left => taffy::Float::Left,
            keywords::Float::InlineStart => taffy::Float::Right,
            keywords::Float::InlineEnd if starts_left => taffy::Float::Right,
            keywords::Float::InlineEnd => taffy::Float::Left,
            float => self.logical_float(convert::float(float)),
        }
    }

    /// `clear` of a box in this frame, as [`float`](Self::float) has its sides
    #[cfg(feature = "floats")]
    #[inline]
    pub fn clear(self, clear: keywords::Clear) -> taffy::Clear {
        let starts_left = self.direction() == taffy::Direction::Ltr;
        match clear {
            keywords::Clear::InlineStart if starts_left => taffy::Clear::Left,
            keywords::Clear::InlineStart => taffy::Clear::Right,
            keywords::Clear::InlineEnd if starts_left => taffy::Clear::Right,
            keywords::Clear::InlineEnd => taffy::Clear::Left,
            clear => self.logical_clear(convert::clear(clear)),
        }
    }

    /// Map a line-relative `clear` into Taffy's axes
    #[cfg(feature = "floats")]
    #[inline]
    pub fn logical_clear(self, clear: taffy::Clear) -> taffy::Clear {
        match clear {
            taffy::Clear::Left if self.line_left_is_bottom() => taffy::Clear::Right,
            taffy::Clear::Right if self.line_left_is_bottom() => taffy::Clear::Left,
            other => other,
        }
    }

    /// Map a line-relative legacy `text-align` into Taffy's axes
    #[cfg(feature = "block")]
    #[inline]
    pub fn logical_text_align(self, align: taffy::TextAlign) -> taffy::TextAlign {
        match align {
            taffy::TextAlign::LegacyLeft if self.line_left_is_bottom() => {
                taffy::TextAlign::LegacyRight
            }
            taffy::TextAlign::LegacyRight if self.line_left_is_bottom() => {
                taffy::TextAlign::LegacyLeft
            }
            other => other,
        }
    }

    /// Transpose a concrete physical [`taffy::Style`] into Taffy's axes for this frame
    pub fn transpose_style<S: taffy::CheapCloneStr>(self, style: &mut taffy::Style<S>) {
        if !self.swaps_axes() {
            return;
        }
        style.direction = self.direction();
        style.overflow = style.overflow.transpose();
        #[cfg(feature = "floats")]
        {
            style.float = self.logical_float(style.float);
            style.clear = self.logical_clear(style.clear);
        }
        #[cfg(feature = "block")]
        {
            style.text_align = self.logical_text_align(style.text_align);
        }
        style.size = style.size.transpose();
        style.min_size = style.min_size.transpose();
        style.max_size = style.max_size.transpose();
        style.aspect_ratio = self.logical_aspect_ratio(style.aspect_ratio);
        style.inset = self.logical_rect(style.inset);
        style.margin = self.logical_rect(style.margin);
        style.padding = self.logical_rect(style.padding);
        style.border = self.logical_rect(style.border);
    }
}

#[cfg(all(test, feature = "writing-mode"))]
mod tests {
    use super::*;
    use acss::properties::keywords::{Direction, WritingMode};

    fn frame(mode: WritingMode, direction: Direction) -> Frame {
        Frame(WritingAxes::new(mode, direction))
    }

    #[test]
    fn vertical_rl_maps_sides_like_stylo_taffy() {
        let rl = frame(WritingMode::VerticalRl, Direction::Ltr);
        let r = rl.logical_rect(taffy::Rect {
            left: 1,
            right: 2,
            top: 3,
            bottom: 4,
        });
        assert_eq!((r.left, r.right, r.top, r.bottom), (3, 4, 2, 1));
        assert_eq!(rl.direction(), taffy::Direction::Ltr);
        assert!(rl.block_left_is_end());
        let lr = frame(WritingMode::VerticalLr, Direction::Rtl);
        let r = lr.logical_rect(taffy::Rect {
            left: 1,
            right: 2,
            top: 3,
            bottom: 4,
        });
        assert_eq!((r.left, r.right, r.top, r.bottom), (3, 4, 1, 2));
        assert_eq!(lr.direction(), taffy::Direction::Rtl);
        assert!(!lr.block_left_is_end());
        let sideways = frame(WritingMode::SidewaysLr, Direction::Ltr);
        assert!(sideways.line_left_is_bottom());
        assert_eq!(sideways.direction(), taffy::Direction::Rtl);
        assert!(!sideways.inline_left_is_end());
    }

    #[test]
    fn orthogonal_boxes_take_their_block_start() {
        let horizontal = frame(WritingMode::HorizontalTb, Direction::Ltr);
        let rl = WritingAxes::new(WritingMode::VerticalRl, Direction::Ltr);
        let lr = WritingAxes::new(WritingMode::VerticalLr, Direction::Ltr);
        assert_eq!(horizontal.direction_of(rl), taffy::Direction::Rtl);
        assert_eq!(horizontal.direction_of(lr), taffy::Direction::Ltr);
        assert!(!horizontal.block_start_is_reversed(rl));
        let vertical = frame(WritingMode::VerticalRl, Direction::Ltr);
        let ltr = WritingAxes::new(WritingMode::HorizontalTb, Direction::Ltr);
        let rtl = WritingAxes::new(WritingMode::HorizontalTb, Direction::Rtl);
        assert!(vertical.block_start_is_reversed(ltr));
        assert!(!vertical.block_start_is_reversed(rtl));
        assert!(!horizontal.swaps_axes());
    }
}
