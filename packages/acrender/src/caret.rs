//! acrender: the text caret (css-ui-4 §6): its colours and its shape. Measured in Chrome 159: a block is as
//! wide as the character after the caret and as high as the font there, with half of the text's colour under
//! the character unless the page gives it one, an underscore is as thick as a bar at the bottom of that, and
//! after the last character of a line both are as wide as a "0".

use acdom::acss::ComputedStyle;
pub use acdom::acss::properties::keywords::CaretShape;
use acdom::acss::values::outline::AutoOr;
use kurbo::Rect;

use crate::color::Color;
use crate::values;

/// How the caret in a text looks
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CaretLook {
    pub shape: CaretShape,
    pub color: Color,
    /// The colour of the character on a block, `None` for its own
    pub text: Option<Color>,
}

impl CaretLook {
    /// That of the caret in the text of an element
    pub fn of(style: &ComputedStyle) -> Self {
        let shape = *style.groups.caret_shape();
        let colors = style.groups.caret_color();
        let is_block = shape == CaretShape::Block;
        let color = match &colors.caret {
            AutoOr::Auto => {
                let half = if is_block { 0.5 } else { 1.0 };
                values::current_color(style).multiply_alpha(half)
            }
            AutoOr::Color(color) => values::color(style, color),
        };
        let text = match &colors.text {
            Some(AutoOr::Color(color)) if is_block => Some(values::color(style, color)),
            _ => None,
        };
        Self { shape, color, text }
    }

    /// Where it is: `bar`, where a bar is, and what is after it on the line, from one side to the other: the
    /// next character, or the width of a "0" there
    pub fn place(&self, bar: Rect, (x0, x1): (f64, f64), thickness: f64) -> Rect {
        match self.shape {
            CaretShape::Block => Rect::new(x0, bar.y0, x1, bar.y1),
            CaretShape::Underscore => Rect::new(x0, bar.y1 - thickness, x1, bar.y1),
            _ => bar,
        }
    }
}
