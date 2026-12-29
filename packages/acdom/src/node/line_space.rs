//! acrender: where the lines of an inline root are in its box. Lines are laid out, painted and looked
//! up in a space of their own, whose x axis goes along them, from their left (css-writing-modes-4
//! "line-relative" directions) and whose y axis goes from the side the text's tops are at to the other:
//! that of the page for horizontal text, turned clockwise for `vertical-rl`, `vertical-lr` and
//! `sideways-rl`, and the other way for `sideways-lr`. In `vertical-lr` that has the last line first,
//! which inline layout puts there (`layout::inline`), so that one turn is that of all the lines.

use std::ops::Neg;

use acss_taffy::Frame;
use kurbo::Affine;
use taffy::{Point, Rect, Size};

/// The place of the lines of an inline root in its content box (CSS px, from the corner of that)
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct LineSpace {
    frame: Frame,
    /// The size of the box, in the frame's axes
    content: Size<f32>,
    /// How far past the start of the block axis the first line is
    offset: f32,
    /// How high all the lines are, where the last one is the first in their space
    height: f32,
}

impl LineSpace {
    /// That of lines in `frame`, in a content box as large as `content` (in the frame's axes), the first
    /// one `offset` past where the block axis starts, `height` high altogether
    pub(crate) fn new(frame: Frame, content: Size<f32>, (offset, height): (f32, f32)) -> Self {
        Self {
            frame,
            content,
            offset,
            height,
        }
    }

    /// Whether the last line is the first in the space of the lines in `frame`
    pub(crate) fn is_upside_down(frame: Frame) -> bool {
        frame.swaps_axes() && frame.is_vertical_lr() && !frame.line_left_is_bottom()
    }

    /// From where to where down the lines is what goes from `from` to `to` in the block axis, from where that
    /// starts in the box (CSS px)
    pub fn down_the_lines(self, (from, to): (f64, f64)) -> (f64, f64) {
        match Self::is_upside_down(self.frame) {
            true => (f64::from(self.height) - to, f64::from(self.height) - from),
            false => (from, to),
        }
    }

    /// Whether what comes later in the block axis is over what is there before
    pub fn goes_up(self) -> bool {
        Self::is_upside_down(self.frame)
    }

    /// How far across the box, from its left (its top, for horizontal text), the space starts
    fn over(self) -> f32 {
        match (self.is_turned(), self.frame.is_vertical_lr()) {
            (true, true) if self.frame.line_left_is_bottom() => self.offset,
            (true, true) => self.offset + self.height,
            (true, false) => self.content.height - self.offset,
            (false, _) => self.offset,
        }
    }

    /// `rect` of the lines in the axes of the frame, from the corner of the content box where they start
    pub(crate) fn rect_to_flow(self, rect: Rect<f32>) -> Rect<f32> {
        let (left, right) = match self.is_turned() && self.frame.line_left_is_bottom() {
            true => (
                self.content.width - rect.right,
                self.content.width - rect.left,
            ),
            false => (rect.left, rect.right),
        };
        let (top, bottom) = match Self::is_upside_down(self.frame) {
            true => (self.height - rect.bottom, self.height - rect.top),
            false => (rect.top, rect.bottom),
        };
        Rect {
            left,
            right,
            top: self.offset + top,
            bottom: self.offset + bottom,
        }
    }

    /// The point in the axes of the frame that `point` of the lines is (see [`Self::rect_to_flow`])
    pub(crate) fn to_flow(self, point: Point<f32>) -> Point<f32> {
        let rect = self.rect_to_flow(Rect {
            left: point.x,
            right: point.x,
            top: point.y,
            bottom: point.y,
        });
        Point {
            x: rect.left,
            y: rect.top,
        }
    }

    /// Whether the lines go down or up the page
    pub fn is_turned(self) -> bool {
        self.frame.swaps_axes()
    }

    /// The point of the content box that `point` of the lines is
    pub fn to_box(self, point: Point<f32>) -> Point<f32> {
        let Point { x, y } = point;
        match (self.is_turned(), self.frame.line_left_is_bottom()) {
            (false, _) => Point {
                x,
                y: y + self.over(),
            },
            (true, false) => Point {
                x: self.over() - y,
                y: x,
            },
            (true, true) => Point {
                x: self.over() + y,
                y: self.content.width - x,
            },
        }
    }

    /// The point of the lines that `point` of the content box is
    pub fn from_box(self, point: Point<f32>) -> Point<f32> {
        let Point { x, y } = point;
        match (self.is_turned(), self.frame.line_left_is_bottom()) {
            (false, _) => Point {
                x,
                y: y - self.over(),
            },
            (true, false) => Point {
                x: y,
                y: self.over() - x,
            },
            (true, true) => Point {
                x: self.content.width - y,
                y: x - self.over(),
            },
        }
    }

    /// The part of the content box that `rect` of the lines is
    pub fn rect_to_box(self, rect: Rect<f32>) -> Rect<f32> {
        let from = self.to_box(Point {
            x: rect.left,
            y: rect.top,
        });
        let to = self.to_box(Point {
            x: rect.right,
            y: rect.bottom,
        });
        Rect {
            left: from.x.min(to.x),
            right: from.x.max(to.x),
            top: from.y.min(to.y),
            bottom: from.y.max(to.y),
        }
    }

    /// The part of the lines that `rect` of the content box is
    pub(crate) fn rect_from_box(self, rect: Rect<f32>) -> Rect<f32> {
        let from = self.from_box(Point {
            x: rect.left,
            y: rect.top,
        });
        let to = self.from_box(Point {
            x: rect.right,
            y: rect.bottom,
        });
        Rect {
            left: from.x.min(to.x),
            right: from.x.max(to.x),
            top: from.y.min(to.y),
            bottom: from.y.max(to.y),
        }
    }

    /// The part of the content box that `rect` of the lines is
    pub fn kurbo_rect_to_box(self, rect: kurbo::Rect) -> kurbo::Rect {
        self.transform(1.0).transform_rect_bbox(rect)
    }

    /// What puts the lines, laid out at `scale` device pixels a CSS pixel, in the content box (in
    /// device pixels)
    pub fn transform(self, scale: f64) -> Affine {
        let along = f64::from(self.content.width) * scale;
        let over = f64::from(self.over()) * scale;
        match (self.is_turned(), self.frame.line_left_is_bottom()) {
            (false, _) => Affine::translate((0.0, over)),
            (true, false) => Affine::new([0.0, 1.0, -1.0, 0.0, over, 0.0]),
            (true, true) => Affine::new([0.0, -1.0, 1.0, 0.0, over, along]),
        }
    }

    /// The sides of a box in the lines, as those have them: `sides` are those of the page
    pub fn sides_of_lines<T>(self, sides: Rect<T>) -> Rect<T> {
        line_sides(self.frame, sides)
    }

    /// The sides of the page that `sides` of a box in the lines are
    pub fn sides_of_page<T>(self, sides: Rect<T>) -> Rect<T> {
        page_sides(self.frame, sides)
    }

    /// How far `moved` of the page moves what is in the lines
    pub fn shift(self, moved: Point<f32>) -> Point<f32> {
        line_shift(self.frame, moved)
    }
}

/// How far `moved` of the page moves what is in lines of `frame`
pub(crate) fn line_shift<T: Neg<Output = T>>(frame: Frame, moved: Point<T>) -> Point<T> {
    match (frame.swaps_axes(), frame.line_left_is_bottom()) {
        (false, _) => moved,
        (true, false) => Point {
            x: moved.y,
            y: -moved.x,
        },
        (true, true) => Point {
            x: -moved.y,
            y: moved.x,
        },
    }
}

/// How far what moves by `moved` in lines of `frame` does on the page, the other way round of [`line_shift`]
pub(crate) fn page_shift<T: Neg<Output = T>>(frame: Frame, moved: Point<T>) -> Point<T> {
    match (frame.swaps_axes(), frame.line_left_is_bottom()) {
        (false, _) => moved,
        (true, false) => Point {
            x: -moved.y,
            y: moved.x,
        },
        (true, true) => Point {
            x: moved.y,
            y: -moved.x,
        },
    }
}

/// How far `moved` of the page moves what is in lines of text styled `style`
pub fn shift_in_lines(style: &acss::ComputedStyle, moved: Point<f32>) -> Point<f32> {
    line_shift(Frame(style.axes), moved)
}

/// How far `moved` of the axes of `frame` moves what is in its lines, and the other way round
pub(crate) fn flow_shift(frame: Frame, moved: Point<f32>) -> Point<f32> {
    let turned = frame.swaps_axes();
    Point {
        x: match turned && frame.line_left_is_bottom() {
            true => -moved.x,
            false => moved.x,
        },
        y: match LineSpace::is_upside_down(frame) {
            true => -moved.y,
            false => moved.y,
        },
    }
}

/// The sides of a box in lines of `frame`, as they are in the space of the lines: `sides` are those
/// of the page
pub(crate) fn line_sides<T>(frame: Frame, sides: Rect<T>) -> Rect<T> {
    match (frame.swaps_axes(), frame.line_left_is_bottom()) {
        (false, _) => sides,
        (true, false) => Rect {
            left: sides.top,
            right: sides.bottom,
            top: sides.right,
            bottom: sides.left,
        },
        (true, true) => Rect {
            left: sides.bottom,
            right: sides.top,
            top: sides.left,
            bottom: sides.right,
        },
    }
}

/// The sides of the page that `sides` of a box in lines of `frame` are, the other way round of
/// [`line_sides`]
pub(crate) fn page_sides<T>(frame: Frame, sides: Rect<T>) -> Rect<T> {
    match (frame.swaps_axes(), frame.line_left_is_bottom()) {
        (false, _) => sides,
        (true, false) => Rect {
            left: sides.bottom,
            right: sides.top,
            top: sides.left,
            bottom: sides.right,
        },
        (true, true) => Rect {
            left: sides.top,
            right: sides.bottom,
            top: sides.right,
            bottom: sides.left,
        },
    }
}

#[cfg(all(test, feature = "writing-mode"))]
mod tests {
    use super::*;
    use acss::properties::WritingAxes;

    fn frame(vertical_lr: bool, sideways_lr: bool) -> Frame {
        Frame(WritingAxes {
            vertical: true,
            vertical_lr,
            sideways_lr,
            ..WritingAxes::default()
        })
    }

    /// A point goes to the box and back, as the transform has it
    #[test]
    fn a_point_of_the_lines_goes_to_the_box_and_back() {
        let content = Size {
            width: 200.0,
            height: 90.0,
        };
        let at = Point { x: 30.0, y: 7.0 };
        let cases = [
            (Frame::default(), (30.0, 12.0)),
            (frame(false, false), (78.0, 30.0)),
            (frame(true, false), (38.0, 30.0)),
            (frame(true, true), (12.0, 170.0)),
        ];
        for (frame, (x, y)) in cases {
            let space = LineSpace::new(frame, content, (5.0, 40.0));
            assert_eq!(space.to_box(at), Point { x, y });
            assert_eq!(space.from_box(Point { x, y }), at);
            let turned = space.transform(2.0) * kurbo::Point::new(60.0, 14.0);
            let (x, y) = (f64::from(x) * 2.0, f64::from(y) * 2.0);
            assert_eq!(turned, kurbo::Point::new(x, y));
        }
    }
}
