//! acrender: maps of space

use acss::ComputedStyle;
use acss::values::angle::ComputedAngle;
use acss::values::transform::{
    ComputedPerspective, ComputedRotate, ComputedRotateAxis, ComputedScale, ComputedTranslate,
};
use kurbo::{Point, Rect, Vec2};

use super::Homography;
use crate::css_values::position_px;
use crate::layout::offset::Offset;

/// A map of space to itself, for columns: `x`, `y`, `z` and 1 give where a point goes, with its
/// distance from the eye
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix4([[f64; 4]; 4]);

impl std::ops::Mul for Matrix4 {
    type Output = Self;

    /// The map that does `then` first
    fn mul(self, then: Self) -> Self {
        let mut out = [[0.0; 4]; 4];
        for (row, from) in out.iter_mut().zip(&self.0) {
            for (column, cell) in row.iter_mut().enumerate() {
                *cell = (0..4).map(|k| from[k] * then.0[k][column]).sum();
            }
        }
        Self(out)
    }
}

/// Exact for a turn by a quarter
fn sin_cos(degrees: f64) -> (f64, f64) {
    let quarters = degrees / 90.0;
    match quarters.fract() == 0.0 {
        true => match quarters.rem_euclid(4.0) as u8 {
            0 => (0.0, 1.0),
            1 => (1.0, 0.0),
            2 => (0.0, -1.0),
            _ => (-1.0, 0.0),
        },
        false => degrees.to_radians().sin_cos(),
    }
}

impl Matrix4 {
    pub const IDENTITY: Self = Self::diagonal(1.0, 1.0, 1.0);

    const fn diagonal(x: f64, y: f64, z: f64) -> Self {
        Self([
            [x, 0.0, 0.0, 0.0],
            [0.0, y, 0.0, 0.0],
            [0.0, 0.0, z, 0.0],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    pub fn translate(x: f64, y: f64, z: f64) -> Self {
        let mut out = Self::IDENTITY;
        (out.0[0][3], out.0[1][3], out.0[2][3]) = (x, y, z);
        out
    }

    fn rotate(axis: [f64; 3], degrees: f64) -> Self {
        let length = axis.iter().map(|v| v * v).sum::<f64>().sqrt();
        if length == 0.0 || !length.is_finite() {
            return Self::IDENTITY;
        }
        let [x, y, z] = axis.map(|v| v / length);
        let (sin, cos) = sin_cos(degrees);
        let rest = 1.0 - cos;
        Self([
            [
                cos + x * x * rest,
                x * y * rest - z * sin,
                x * z * rest + y * sin,
                0.0,
            ],
            [
                y * x * rest + z * sin,
                cos + y * y * rest,
                y * z * rest - x * sin,
                0.0,
            ],
            [
                z * x * rest - y * sin,
                z * y * rest + x * sin,
                cos + z * z * rest,
                0.0,
            ],
            [0.0, 0.0, 0.0, 1.0],
        ])
    }

    /// The same map with every length `by` times as long
    pub(super) fn zoomed(mut self, by: f64) -> Self {
        for row in &mut self.0[..3] {
            row[3] *= by;
        }
        for cell in &mut self.0[3][..3] {
            *cell /= by;
        }
        self
    }

    /// The same map with `origin` for the origin
    fn about(self, origin: [f64; 3]) -> Self {
        let [x, y, z] = origin;
        Self::translate(x, y, z) * self * Self::translate(-x, -y, -z)
    }

    /// What the plane `z` = 0 looks like from the front
    pub fn flattened(&self) -> Homography {
        let row = |[x, y, _, w]: [f64; 4]| [x, y, w];
        Homography([row(self.0[0]), row(self.0[1]), row(self.0[3])])
    }

    /// Where a point of the plane `z` = 0 is, in front of the eye
    fn place(&self, x: f64, y: f64) -> Option<[f64; 3]> {
        let [px, py, pz, w] = self.0.map(|row| row[0] * x + row[1] * y + row[3]);
        (w > 0.0).then(|| [px / w, py / w, pz / w])
    }

    /// Where the polygon `points` of the plane `z` = 0 is seen, with how near it is, without what
    /// is behind the eye
    pub(super) fn polygon(&self, points: &[Point]) -> Vec<[f64; 3]> {
        let map = self.flattened();
        (map.seen_part(points).into_iter())
            .filter_map(|p| self.place(p.x, p.y))
            .collect()
    }

    fn determinant(&self) -> f64 {
        let m = &self.0;
        let minor = |row: usize| {
            let kept: Vec<_> = (0..4).filter(|r| *r != row).map(|r| m[r]).collect();
            Homography([0, 1, 2].map(|r| [kept[r][0], kept[r][1], kept[r][2]])).determinant()
        };
        // along the last column
        (0..4)
            .map(|row| m[row][3] * minor(row) * if row % 2 == 0 { -1.0 } else { 1.0 })
            .sum()
    }

    /// Whether it has no way back
    pub fn is_singular(&self) -> bool {
        self.determinant().abs() < 1e-12
    }

    /// Whether the plane `z` = 0 is seen from behind
    pub fn shows_back(&self) -> bool {
        self.flattened().determinant() * self.determinant() < 0.0
    }

    /// Whether it keeps the plane `z` = 0 where it is, with all in front of it and behind it
    /// where it was
    pub fn is_flat(&self) -> bool {
        let [x, y, z, w] = &self.0;
        x[2] == 0.0 && y[2] == 0.0 && w[2] == 0.0 && z[..2] == [0.0; 2] && z[3] == 0.0
    }

    /// The transform of a box styled `style` whose reference box is `reference`, from where that
    /// one is measured from; none without one. Lengths are `scale` times those of the style before
    /// zoom
    pub(super) fn of_box(
        style: &ComputedStyle,
        reference: Rect,
        offset: Option<Offset>,
        scale: f64,
    ) -> Option<Self> {
        let reference = reference.scale_from_origin(1.0 / scale);
        Self::of_reference(style, reference, offset).map(|matrix| matrix.zoomed(scale))
    }

    /// The transform `style` gives in the reference box `reference`, when `offset` is where the box is on its
    /// `offset-path`; none without one
    pub(crate) fn of_reference(
        style: &ComputedStyle,
        reference: Rect,
        offset: Option<Offset>,
    ) -> Option<Self> {
        let groups = &style.groups;
        let (w, h) = (reference.width() as f32, reference.height() as f32);
        let mut out = Self::IDENTITY;
        let mut any = false;
        let mut then = |next: Self| {
            out = out * next;
            any = true;
        };
        if let ComputedTranslate::Offsets(x, y, z) = groups.translate() {
            then(Self::translate(
                x.resolve(w).into(),
                y.resolve(h).into(),
                (*z).into(),
            ));
        }
        if let ComputedRotate::Around(axis, ComputedAngle::Deg(degrees)) = groups.rotate() {
            let axis = match axis {
                ComputedRotateAxis::X => [1.0, 0.0, 0.0],
                ComputedRotateAxis::Y => [0.0, 1.0, 0.0],
                ComputedRotateAxis::Z => [0.0, 0.0, 1.0],
                ComputedRotateAxis::Vector(x, y, z) => [(*x).into(), (*y).into(), (*z).into()],
            };
            then(Self::rotate(axis, *degrees));
        }
        if let ComputedScale::Factors(x, y, z) = *groups.scale() {
            then(Self::diagonal(x.into(), y.into(), z.into()));
        }
        let origin = groups.transform_origin();
        let origin = [
            reference.x0 + f64::from(origin.x.resolve(w)),
            reference.y0 + f64::from(origin.y.resolve(h)),
            origin.z.into(),
        ];
        if let Some(offset) = offset {
            let [x, y, _] = origin;
            let anchor = offset.anchor.unwrap_or(Vec2::new(x, y));
            then(Self::translate(offset.at.x - x, offset.at.y - y, 0.0));
            then(Self::rotate([0.0, 0.0, 1.0], offset.degrees));
            then(Self::translate(x - anchor.x, y - anchor.y, 0.0));
        }
        let list = groups.transform();
        if !list.0.is_empty()
            && let Some(m) = list.to_matrix(w.into(), h.into())
        {
            // it comes a column after another
            let cell = |row: usize, column: usize| m[column * 4 + row];
            then(Self(
                [0, 1, 2, 3].map(|row| [0, 1, 2, 3].map(|column| cell(row, column))),
            ));
        }
        any.then(|| out.about(origin))
    }

    /// What `perspective` of a box of `width` × `height` styled `style` does to its children; lengths
    /// are `scale` times those of the style before zoom
    pub(super) fn perspective(
        style: &ComputedStyle,
        (width, height): (f64, f64),
        scale: f64,
    ) -> Option<Self> {
        let ComputedPerspective::Px(distance) = style.groups.perspective() else {
            return None;
        };
        let origin = style.groups.perspective_origin();
        let at = |position, size: f64| position_px(style, position, size / scale, 1.0);
        let origin = [at(&origin.x, width), at(&origin.y, height), 0.0];
        let mut out = Self::IDENTITY;
        out.0[3][2] = -1.0 / f64::from(distance.max(1.0));
        Some(out.about(origin).zoomed(scale))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_box_turned_half_round_shows_its_back() {
        let turn = |degrees: f64| Matrix4::rotate([0.0, 1.0, 0.0], degrees);
        assert!(!turn(0.0).shows_back() && !turn(89.0).shows_back());
        assert!(turn(91.0).shows_back() && turn(180.0).shows_back());
        assert!(!(turn(180.0) * turn(180.0)).shows_back());
        assert!(!Matrix4::diagonal(-1.0, 1.0, 1.0).shows_back());
        assert!(Matrix4::diagonal(1.0, 1.0, -1.0).shows_back());
    }

    #[test]
    fn a_nearer_box_looks_larger() {
        let mut perspective = Matrix4::IDENTITY;
        perspective.0[3][2] = -1.0 / 100.0;
        let near = (perspective * Matrix4::translate(0.0, 0.0, 50.0)).flattened();
        let affine = near.as_affine().unwrap();
        assert_eq!(affine.as_coeffs()[0], 2.0);
        // twice the lengths, seen the same
        let zoomed = perspective.zoomed(2.0) * Matrix4::translate(0.0, 0.0, 100.0);
        assert_eq!(zoomed.flattened().as_affine(), Some(affine));
    }
}
