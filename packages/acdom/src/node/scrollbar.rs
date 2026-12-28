//! Overlay scrollbar geometry and css-scrollbars-1 style accessors for
//! [`Node`]. Geometry is shared between painting (blitz-paint) and thumb
//! hit-testing so the two cannot drift.

use crate::traits::node_id::NodeId;
use kurbo::Rect as KurboRect;
use taffy::AbsoluteAxis;
use web_time::Duration;

use super::{Node, OverContent};
use crate::Point;

/// How long overlay scrollbars stay fully opaque after their last activity
/// (a scroll, or the pointer leaving the thumb), and how long the fade-out
/// takes. Chromium's overlay values.
pub(crate) const FADE_DELAY: Duration = Duration::from_millis(500);
pub(crate) const FADE_DURATION: Duration = Duration::from_millis(200);

/// Overlay scrollbar opacity as a function of time since the scroll
/// container's last scrollbar activity: fully opaque through the fade
/// delay, then fading linearly to hidden.
pub(crate) fn opacity_at(elapsed: Duration) -> f32 {
    match elapsed.checked_sub(FADE_DELAY) {
        None => 1.0,
        Some(fading) => 1.0 - (fading.as_secs_f32() / FADE_DURATION.as_secs_f32()).min(1.0),
    }
}

/// A specific scrollbar: one axis of one scroll container.
/// acrender: or, of one that the page styles, the part of it that is meant; for those of the viewport the
/// container is the root element
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ScrollbarRef {
    pub node_id: NodeId,
    pub axis: AbsoluteAxis,
    pub part: Option<crate::BarPart>,
}

/// The computed value of `scrollbar-width` (css-scrollbars-1).
pub use acss::properties::keywords::ScrollbarWidth;

/// The computed value of `scrollbar-color` (css-scrollbars-1), with colors
/// fully resolved (no `currentColor`).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ScrollbarColor {
    #[default]
    Auto,
    Colors {
        thumb: acss::values::color::AbsoluteColor,
        track: acss::values::color::AbsoluteColor,
    },
}

impl Node {
    /// The node's computed `scrollbar-width`.
    pub fn scrollbar_width(&self) -> ScrollbarWidth {
        self.style()
            .map(|style| *style.groups.scrollbar_width())
            .unwrap_or(ScrollbarWidth::Auto)
    }

    /// The node's computed `scrollbar-color`, with colors resolved against
    /// the element's computed `color`.
    pub fn scrollbar_color(&self) -> ScrollbarColor {
        let Some(style) = self.style() else {
            return ScrollbarColor::Auto;
        };
        let current_color = style.groups.color();
        match style.groups.scrollbar_color() {
            acss::values::effects::ScrollbarColorOf::Auto => ScrollbarColor::Auto,
            acss::values::effects::ScrollbarColorOf::Colors(thumb, track) => {
                ScrollbarColor::Colors {
                    thumb: thumb.resolve(current_color),
                    track: track.resolve(current_color),
                }
            }
        }
    }

    /// Whether the node shows an overlay scrollbar in the given axis:
    /// always for `overflow: scroll`, only when the content overflows for
    /// `overflow: auto`, never otherwise — and never when
    /// `scrollbar-width: none`.
    pub fn wants_scrollbar(&self, axis: AbsoluteAxis) -> bool {
        use acss::properties::keywords::Overflow;
        if self.style().is_none() || self.scrollbar_width() == ScrollbarWidth::None {
            return false;
        }
        // acrender: the page draws its own
        if self.styled_bars().is_some() {
            return false;
        }
        // acrender: by its used overflow (the element whose overflow the viewport takes has none)
        let overflow = self.used_overflow();
        let overflow = match axis {
            AbsoluteAxis::Horizontal => overflow.x,
            AbsoluteAxis::Vertical => overflow.y,
        };
        match overflow {
            Overflow::Scroll => true,
            Overflow::Auto => self.scrolled(axis).1 > 0.5,
            _ => false,
        }
    }

    /// acrender: how far a text field has scrolled its text and how far it can, which its layout does
    /// not know; none for any other element
    pub(crate) fn text_field_scroll(&self) -> Option<(Point<f64>, Point<f64>)> {
        let input = self.element_data()?.text_input_data()?;
        let content = self.text_field_room();
        let most = input.max_scroll_offset(content.width, content.height);
        let along = |v: f32| match input.is_multiline {
            true => Point {
                x: 0.0,
                y: f64::from(v),
            },
            false => Point {
                x: f64::from(v),
                y: 0.0,
            },
        };
        Some((along(input.scroll_offset), along(most)))
    }

    /// acrender: how far the node is scrolled in an axis, and how much farther than its scrollport
    /// its content reaches there
    fn scrolled(&self, axis: AbsoluteAxis) -> (f64, f64) {
        let layout = self.final_layout();
        let (at, extent) = self.text_field_scroll().unwrap_or_else(|| {
            let extent = Point {
                x: f64::from(layout.scroll_width()),
                y: f64::from(layout.scroll_height()),
            };
            (*self.scroll_offset(), extent)
        });
        match axis {
            AbsoluteAxis::Horizontal => (at.x, extent.x),
            AbsoluteAxis::Vertical => (at.y, extent.y),
        }
    }

    /// The scrollport (padding box) in (unscaled) CSS px relative to the
    /// node's border-box origin. Taffy has content-box helpers but none for
    /// the padding box.
    pub(super) fn scrollport(&self) -> KurboRect {
        let layout = self.final_layout();
        KurboRect::new(
            layout.border.left as f64,
            layout.border.top as f64,
            layout.size.width as f64 - layout.border.right as f64,
            layout.size.height as f64 - layout.border.bottom as f64,
        )
    }

    /// Geometry of the overlay scrollbar thumb for the given axis, in
    /// (unscaled) CSS px relative to the node's border-box origin. `None`
    /// if there is no scrollable overflow in that axis.
    pub fn scrollbar_thumb(&self, axis: AbsoluteAxis) -> Option<KurboRect> {
        // Matches Chromium's overlay thumb in its interactive state.
        const THUMB_THICKNESS: f64 = 10.0;
        const THIN_THUMB_THICKNESS: f64 = 6.0;
        const THUMB_MARGIN: f64 = 2.0;
        const MIN_THUMB_LENGTH: f64 = 32.0;

        // acrender
        if self.styled_bars().is_some() {
            return self.styled_thumb(axis);
        }
        let layout = self.final_layout();
        let (scroll_offset, scroll_extent) = self.scrolled(axis);
        if scroll_extent <= 0.5 {
            return None;
        }

        let thickness = match self.scrollbar_width() {
            ScrollbarWidth::Thin => THIN_THUMB_THICKNESS,
            _ => THUMB_THICKNESS,
        };

        // acrender: less the corner by which the box is resized
        let mut port = self.scrollport();
        let taken = self.room_of_resizer();
        match axis {
            AbsoluteAxis::Horizontal if self.has_bar_at_left() => port.x0 += taken,
            AbsoluteAxis::Horizontal => port.x1 -= taken,
            AbsoluteAxis::Vertical => port.y1 -= taken,
        }
        let viewport_len = match axis {
            AbsoluteAxis::Horizontal => port.width().max(0.0),
            AbsoluteAxis::Vertical => port.height().max(0.0),
        };
        let thumb_len = (viewport_len * viewport_len / (viewport_len + scroll_extent))
            .max(MIN_THUMB_LENGTH)
            .min(viewport_len);
        // acrender: content that starts at the far end is scrolled back from there
        let reversed = layout.scrollable_overflow_rect.is_reversed();
        let reversed = match axis {
            AbsoluteAxis::Horizontal => reversed.x,
            AbsoluteAxis::Vertical => reversed.y,
        };
        let from_start = if reversed { scroll_extent } else { 0.0 };
        let progress = ((from_start + scroll_offset) / scroll_extent).clamp(0.0, 1.0);
        // Round a sub-pixel displacement up to a whole pixel so any nonzero
        // scroll visibly moves the thumb off the origin.
        let thumb_start = match progress * (viewport_len - thumb_len) {
            start if start > 0.0 && start < 1.0 => 1.0,
            start => start,
        };

        Some(match axis {
            AbsoluteAxis::Horizontal => KurboRect::new(
                port.x0 + thumb_start,
                port.y1 - THUMB_MARGIN - thickness,
                port.x0 + thumb_start + thumb_len,
                port.y1 - THUMB_MARGIN,
            ),
            AbsoluteAxis::Vertical => KurboRect::new(
                port.x1 - THUMB_MARGIN - thickness,
                port.y0 + thumb_start,
                port.x1 - THUMB_MARGIN,
                port.y0 + thumb_start + thumb_len,
            ),
        })
    }

    /// Content px scrolled per thumb px dragged, for the given axis.
    pub fn scrollbar_drag_ratio(&self, axis: AbsoluteAxis) -> f64 {
        // acrender
        if self.styled_bars().is_some() {
            return self.styled_drag_ratio(axis).unwrap_or(0.0);
        }
        let Some(thumb) = self.scrollbar_thumb(axis) else {
            return 0.0;
        };
        let port = self.scrollport();
        let scroll_extent = self.scrolled(axis).1;
        let taken = self.room_of_resizer(); // acrender
        let (viewport_len, thumb_len) = match axis {
            AbsoluteAxis::Horizontal => (port.width(), thumb.width()),
            AbsoluteAxis::Vertical => (port.height(), thumb.height()),
        };
        let track_play = viewport_len - taken - thumb_len;
        if track_play <= 0.0 {
            return 0.0;
        }
        scroll_extent / track_play
    }

    /// acrender: what the node has over its content at a point of its border box
    pub(super) fn over_content_at(&self, x: f32, y: f32) -> Option<OverContent> {
        let resizer = self.resizer_at_local(x, y).map(OverContent::Resizer);
        resizer.or_else(|| {
            let bar = self.scrollbar_at_local(x.into(), y.into());
            bar.map(OverContent::Scrollbar)
        })
    }

    /// The scrollbar thumb containing the given point (in this node's
    /// border-box coordinates), if any. The `scrollbars` feature's single
    /// behavioral gate: returning `None` keeps unpainted thumbs from ever
    /// claiming pointer events.
    pub(crate) fn scrollbar_at_local(&self, x: f64, y: f64) -> Option<ScrollbarRef> {
        if !cfg!(feature = "scrollbars") {
            return None;
        }
        // acrender: a scroller with `visibility: hidden` paints no thumbs, so none is hit
        if self.style().is_some_and(|style| {
            *style.groups.visibility() != acss::properties::keywords::Visibility::Visible
        }) {
            return None;
        }
        // acrender: all of a bar that the page styles takes the pointer
        if self.styled_bars().is_some() {
            return self.styled_bar_at(x, y);
        }
        for axis in [AbsoluteAxis::Vertical, AbsoluteAxis::Horizontal] {
            if !self.wants_scrollbar(axis) {
                continue;
            }
            if let Some(thumb) = self.scrollbar_thumb(axis)
                && thumb.contains(kurbo::Point::new(x, y))
            {
                return Some(ScrollbarRef {
                    node_id: self.id,
                    axis,
                    part: None,
                });
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn opacity_holds_through_the_fade_delay_then_fades_out() {
        assert_eq!(opacity_at(Duration::ZERO), 1.0);
        assert_eq!(opacity_at(FADE_DELAY), 1.0);
        let mid_fade = opacity_at(FADE_DELAY + FADE_DURATION / 2);
        assert!((mid_fade - 0.5).abs() < 0.01, "got {mid_fade}");
        assert_eq!(opacity_at(FADE_DELAY + FADE_DURATION), 0.0);
        assert_eq!(opacity_at(Duration::from_secs(3600)), 0.0);
    }
}
