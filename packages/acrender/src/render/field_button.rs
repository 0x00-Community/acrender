//! acrender: the theme's buttons beside the text of `<input type=number>` and `<input type=search>`, as
//! Chrome draws them: two halves with an arrow each, and a cross.

use acdom::{ElementState, FieldButton};
use kurbo::Shape as _;
use peniko::Gradient;

use crate::render::*;

/// The face of half a spin button and its arrow: at rest, under the pointer, held down, disabled
type SpinColors = [(Color, Color); 4];

const fn grey(v: u8) -> Color {
    Color::from_rgb8(v, v, v)
}

const LIGHT: SpinColors = [
    (grey(0xf1), grey(0x50)),
    (grey(0xd2), grey(0)),
    (grey(0x78), grey(0xff)),
    (grey(0xf1), grey(0xc0)),
];
const DARK: SpinColors = [
    (grey(0x42), grey(0xff)),
    (grey(0x4f), grey(0xff)),
    (grey(0xb2), grey(0)),
    (grey(0x36), grey(0xaf)),
];

/// The colours down a cross that is not on a dark page
const CROSS: [Color; 3] = [
    Color::from_rgb8(0x40, 0x7a, 0xbc),
    Color::from_rgb8(0x3b, 0x64, 0xa8),
    Color::from_rgb8(0x20, 0x3c, 0x68),
];

/// From where to where, in tenths of a percent of a cross, its arms are: the middle of their ends from
/// its edge, and half their thickness along an edge
const ARM_END: f64 = 0.0955;
const ARM_HALF: f64 = 0.165;

/// How many device rows of an arrow are drawn one by one: a page can make the button as large as it
/// likes, and no steps are seen on the sides of an arrow this high
const MOST_ROWS: f64 = 256.0;
/// The largest sides (CSS px) of a button an arrow is worked out for
const LARGEST: i32 = 1 << 24;

/// The arrow in half a spin button of `width` by `height` CSS px, at `scale` device px each: its device
/// rows, which Chrome does not smooth
fn arrow(width: i32, height: i32, up: bool, scale: f64) -> BezPath {
    let (width, height) = (width.min(LARGEST), height.min(LARGEST));
    let longer = width.max(height);
    let side = width.min(longer - 2 * (longer + 3).div_euclid(4));
    if side <= 0 {
        return BezPath::new();
    }
    let (x, y) = ((width - side + 1) / 2, (height - side + 1).div_euclid(2));
    let tall = side / 2 + 1;
    let base = y + side + 1 - tall / 2;
    let base = if up { base } else { 2 * y + side - base };
    let (base, tall, middle) = (
        f64::from(base) * scale,
        f64::from(tall) * scale,
        (f64::from(x) + f64::from(side) / 2.0) * scale,
    );
    let (from, to) = if up {
        (base - tall, base)
    } else {
        (base, base + tall)
    };
    if tall > MOST_ROWS {
        let half = f64::from(side) * scale / 2.0;
        let (base, tip) = if up { (to, from) } else { (from, to) };
        let corners = [(middle - half, base), (middle, tip), (middle + half, base)];
        let [first, rest @ ..] = corners.map(|(x, y)| Point::new(x / scale, y / scale));
        let mut whole = BezPath::new();
        whole.move_to(first);
        rest.into_iter().for_each(|corner| whole.line_to(corner));
        whole.close_path();
        return whole;
    }
    let rows = from.floor() as i32..to.ceil() as i32;
    let row = |row: i32| {
        let at = f64::from(row) + 0.5;
        let along = if up { at - from } else { to - at };
        let half = along / tall * f64::from(side) * scale / 2.0;
        let (x0, x1) = ((middle - half - 0.5).ceil(), (middle + half - 0.5).ceil());
        let row = Rect::new(x0, f64::from(row), x1, f64::from(row + 1));
        (along > 0.0 && along < tall && x1 > x0).then(|| row.scale_from_origin(1.0 / scale))
    };
    let mut path = BezPath::new();
    for row in rows.filter_map(row) {
        path.extend(row.path_elements(0.1));
    }
    path
}

/// A cross in the square `place`
fn cross(place: Rect) -> BezPath {
    let size = place.width();
    let (near, far) = (ARM_END, 1.0 - ARM_END);
    let half = ARM_HALF / 2.0;
    let notch = ARM_HALF;
    let outline = [
        (near + half, near - half),
        (0.5, 0.5 - notch),
        (far - half, near - half),
        (far + half, near + half),
        (0.5 + notch, 0.5),
        (far + half, far - half),
        (far - half, far + half),
        (0.5, 0.5 + notch),
        (near + half, far + half),
        (near - half, far - half),
        (0.5 - notch, 0.5),
        (near - half, near + half),
    ];
    let at = |(x, y): (f64, f64)| place.origin() + Vec2::new(x * size, y * size);
    let mut path = BezPath::new();
    for (index, point) in outline.into_iter().enumerate() {
        match index {
            0 => path.move_to(at(point)),
            _ => path.line_to(at(point)),
        }
    }
    path.close_path();
    path
}

impl ElementCx<'_, '_> {
    /// Draws the button beside the text of `field` that this element is, its spin button if it `spins`
    pub(super) fn draw_field_button(&self, scene: &mut impl PaintScene, field: &Node, spins: bool) {
        let disabled = field.element_state().contains(ElementState::DISABLED);
        let (hovered, held) = self.context.dom.field_button_state(self.node.id);
        let place = self.frame.border_box;
        if !spins {
            return self.draw_cross(scene, place, held.is_some());
        }
        // (in whole CSS px, as the theme is asked to)
        let scale = self.scale * f64::from(self.style.effective_zoom());
        let size = place.size() / scale;
        let space = self.node.border_box_space();
        let size = match space.is_turned() {
            true => Size::new(size.height, size.width),
            false => size,
        };
        let (width, half) = (size.width.round() as i32, (size.height / 2.0 + 1e-3) as i32);
        let colors = if self.dark_scheme() { DARK } else { LIGHT };
        let device = self.context.dom.viewport().scale_f64();
        let device = scale / self.scale * device;
        for (index, does) in [FieldButton::Up, FieldButton::Down].into_iter().enumerate() {
            let look = match (disabled, held, hovered) {
                (true, ..) => 3,
                (_, Some(held), _) if held == does => 2,
                (_, None, Some(hovered)) if hovered == does => 1,
                _ => 0,
            };
            let (face, ink) = colors[look];
            let top = f64::from(index as i32 * half) * scale;
            let at = self.transform
                * Affine::translate(place.origin().to_vec2())
                * space.transform(self.scale)
                * Affine::translate((0.0, top));
            let area = Size::new(f64::from(width), f64::from(half)).to_rect();
            scene.fill(
                Fill::NonZero,
                at,
                face,
                None,
                &area.scale_from_origin(scale),
            );
            let arrow = Affine::scale(scale) * arrow(width, half, does == FieldButton::Up, device);
            scene.fill(Fill::NonZero, at, ink, None, &arrow);
        }
    }

    fn draw_cross(&self, scene: &mut impl PaintScene, place: Rect, held: bool) {
        let size = place.width().min(place.height());
        let shape = cross(Rect::from_center_size(place.center(), (size, size)));
        if self.dark_scheme() {
            let color = grey(if held { 0xf8 } else { 0xff });
            return scene.fill(Fill::NonZero, self.transform, color, None, &shape);
        }
        let shade = if held { 0.8 } else { 1.0 };
        let colors = CROSS.map(|color| {
            let [r, g, b, a] = color.components;
            Color::new([r * shade, g * shade, b * shade, a])
        });
        let down = Gradient::new_linear((0.0, place.y0), (0.0, place.y1)).with_stops(colors);
        scene.fill(Fill::NonZero, self.transform, &down, None, &shape);
    }
}

#[cfg(test)]
mod tests {
    use super::arrow;

    /// From where each row of an arrow is and how many pixels, as measured in Chrome 159
    fn rows(height: i32, up: bool, scale: f64) -> Vec<(i32, i32, i32)> {
        let row = |row: kurbo::BezPath| {
            let row = kurbo::Shape::bounding_box(&row).scale_from_origin(scale);
            let (x, width) = (row.x0.round() as i32, row.width().round() as i32);
            (row.y0.round() as i32, x, width)
        };
        let arrow = arrow(11, height, up, scale);
        let rows = arrow.elements().chunk_by(|_, next| !is_start(next));
        rows.map(|rows| row(rows.iter().copied().collect()))
            .collect()
    }

    fn is_start(element: &kurbo::PathEl) -> bool {
        matches!(element, kurbo::PathEl::MoveTo(_))
    }

    #[test]
    fn a_huge_arrow_is_one_triangle() {
        for (width, height) in [
            (3000, 3000),
            (i32::MAX, i32::MAX),
            (11, i32::MAX),
            (i32::MAX, 5),
        ] {
            for up in [true, false] {
                let arrow = arrow(width, height, up, 3.0);
                assert!(arrow.elements().len() <= 6 * 257, "{width} {height}");
            }
        }
        let up = kurbo::Shape::bounding_box(&arrow(3000, 3000, true, 1.0));
        assert_eq!((up.width(), up.height()), (1500.0, 751.0));
    }

    #[test]
    fn arrows_have_the_pixels_of_chrome() {
        let small = |y: i32| vec![(y, 5, 1), (y + 1, 4, 3), (y + 2, 3, 5)];
        let below = |y: i32| vec![(y, 3, 5), (y + 1, 4, 3), (y + 2, 5, 1)];
        for (height, up, down) in [(7, 3, 1), (8, 4, 2), (9, 4, 2), (10, 5, 3), (11, 5, 3)] {
            assert_eq!(rows(height, true, 1.0), small(up), "{height}");
            assert_eq!(rows(height, false, 1.0), below(down), "{height}");
        }
        assert_eq!(rows(12, true, 1.0), [(5, 5, 2), (6, 4, 4), (7, 3, 6)]);
        assert_eq!(rows(12, false, 1.0), [(4, 3, 6), (5, 4, 4), (6, 5, 2)]);
        let wide = [
            (10, 5, 1),
            (11, 4, 3),
            (12, 3, 5),
            (13, 2, 7),
            (14, 1, 9),
            (15, 0, 11),
        ];
        assert_eq!(rows(25, true, 1.0), wide);
        let sharp = [(7, 10, 2), (8, 9, 4), (9, 8, 6), (10, 7, 8), (11, 6, 10)];
        assert_eq!(rows(7, true, 2.0), sharp);
    }
}
