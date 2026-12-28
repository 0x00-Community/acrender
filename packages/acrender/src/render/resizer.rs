//! acrender: the corner by which the user resizes a box (`resize`): the box of `::-webkit-resizer`
//! where the page styles it, else the lines that Chrome draws there.

#![cfg(feature = "scrollbars")]

use acdom::ResizerLook;
use kurbo::Shape as _;

use crate::render::*;

/// The dark lines from the bottom right corner, up to the right end and down to the left end of each
/// (px of the screen)
const DARK: [((f64, f64), (f64, f64)); 2] = [((2.0, 9.0), (9.0, 2.0)), ((2.0, 5.0), (5.0, 2.0))];

/// The light ones, each a pixel below a dark one
const LIGHT: [((f64, f64), (f64, f64)); 2] = [((2.0, 8.0), (8.0, 2.0)), ((2.0, 4.0), (4.0, 2.0))];

const DARK_COLOR: Color = Color::from_rgba8(0, 0, 0, 153);
const LIGHT_COLOR: Color = Color::from_rgba8(255, 255, 255, 153);

/// The device pixels of `lines` drawn a pixel wide at `scale`, from the bottom right corner of
/// `corner` (the bottom left one if `at_left`) and none past it: Chrome does not smooth them, so they
/// stay thin and sharp at any scale
fn pixels(
    lines: [((f64, f64), (f64, f64)); 2],
    corner: Rect,
    at_left: bool,
    scale: f64,
) -> BezPath {
    let mut path = BezPath::new();
    let (wide, tall) = (corner.width(), corner.height());
    for ((x0, y0), (x1, y1)) in lines {
        // how far a pixel is from the line, and how far along it: `x` and `y` grow away from the corner
        let from = ((x0 + y0) * scale, (y0 - x0) * scale);
        let length = (y0 - x0 + x1 - y1) * scale;
        let reach = std::f64::consts::FRAC_1_SQRT_2 * scale + 1e-6;
        let rows = ((y1 - 1.0) * scale).floor().max(0.0) as i32..((y0 + 1.0) * scale).ceil() as i32;
        for row in rows {
            let y = f64::from(row) + 0.5;
            let is_on = |x: f64| {
                let along = from.1 - (y - x);
                (x + y - from.0).abs() <= reach && along > -1e-6 && along < length - 1e-6
            };
            let columns = 0..((x1 + 1.0) * scale).ceil() as i32;
            let mut on = columns.filter(|&column| is_on(f64::from(column) + 0.5));
            let Some(first) = on.next() else {
                continue;
            };
            let last = on.next_back().unwrap_or(first);
            let (near, far) = (f64::from(first), f64::from(last + 1).min(wide));
            let (low, high) = (f64::from(row), f64::from(row + 1).min(tall));
            if near >= far || low >= high {
                continue;
            }
            let across = match at_left {
                true => (corner.x0 + near, corner.x0 + far),
                false => (corner.x1 - far, corner.x1 - near),
            };
            let piece = Rect::new(across.0, corner.y1 - high, across.1, corner.y1 - low);
            path.extend(piece.path_elements(0.1));
        }
    }
    path
}

impl ElementCx<'_, '_> {
    /// acrender: the corner by which the user resizes this box, over what is in it and beside its
    /// scrollbars
    pub(in crate::render) fn draw_resizer(&self, scene: &mut Scene, transform: Affine) {
        let Some(place) = self.node.resizer_place() else {
            return;
        };
        match self.node.resizer_look() {
            ResizerLook::Styled(Some(id)) => self.context.draw_bar_box(scene, id, transform),
            ResizerLook::Styled(None) => {}
            ResizerLook::Plain => {
                let place = place.scale_from_origin(self.scale);
                let at_left = self.node.has_bar_at_left();
                let scale = self.context.dom.viewport().scale_f64();
                for (lines, color) in [(DARK, DARK_COLOR), (LIGHT, LIGHT_COLOR)] {
                    let shape = pixels(lines, place, at_left, scale);
                    scene.fill(Fill::NonZero, transform, color, None, &shape);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The pixels as rows of text, as they are on a screen of `scale`
    fn drawn(scale: f64, size: (f64, f64), at_left: bool) -> Vec<String> {
        let corner = Rect::new(0.0, 0.0, size.0 * scale, size.1 * scale);
        let dark = pixels(DARK, corner, at_left, scale);
        let light = pixels(LIGHT, corner, at_left, scale);
        let row = |y: i32| -> String {
            let at = |x: i32| Point::new(f64::from(x) + 0.5, f64::from(y) + 0.5);
            let mark = |x| match (dark.contains(at(x)), light.contains(at(x))) {
                (true, true) => '?',
                (true, false) => '#',
                (false, true) => 'o',
                (false, false) => '.',
            };
            (0..corner.width() as i32).map(mark).collect()
        };
        (0..corner.height() as i32).map(row).collect()
    }

    /// Chrome 159
    #[test]
    fn the_lines_of_a_corner_are_those_of_chrome() {
        let plain = drawn(1.0, (10.0, 10.0), false);
        assert_eq!(
            plain,
            [
                "..........",
                ".......#..",
                "......#o..",
                ".....#o...",
                "....#o....",
                "...#o..#..",
                "..#o..#o..",
                ".#o..#o...",
                "..........",
                "..........",
            ]
        );
        let mirrored = drawn(1.0, (10.0, 10.0), true);
        let turned: Vec<String> = plain
            .iter()
            .map(|row| row.chars().rev().collect())
            .collect();
        assert_eq!(mirrored, turned);
        assert_eq!(
            drawn(1.5, (10.0, 10.0), false),
            [
                "...............",
                "...........#...",
                "..........#?...",
                ".........#?oo..",
                "........#?oo...",
                ".......#?oo....",
                "......#?oo.....",
                ".....#?oo..#...",
                "....#?oo..#?...",
                "...#?oo..#?oo..",
                "..#?oo..#?oo...",
                ".##oo..##oo....",
                "...............",
                "...............",
                "...............",
            ]
        );
        assert_eq!(
            drawn(2.0, (10.0, 5.0), false),
            [
                "......##?oo...###...",
                ".....##?oo...##?....",
                "....##?oo...##?oo...",
                "...##?oo...##?oo....",
                "..##?oo...##?oo.....",
                "..##oo....##oo......",
                "....................",
                "....................",
                "....................",
                "....................",
            ]
        );
    }
}
