//! acrender: which face of a family text is shown in, and how a font that can be more than its face says is
//! shown as that (<https://drafts.csswg.org/css-fonts-4/#font-style-matching>,
//! <https://drafts.csswg.org/css-fonts-4/#apply-font-matching-variations>).
use acss::FontFaceStyle;
use parley::fontique::{FontStyle, FontWeight, FontWidth};
use skrifa::raw::TableProvider as _;
use skrifa::{FontRef, Tag};

use crate::web_fonts::FaceDescriptors;

/// The slope of an italic face, in degrees
const ITALIC: f32 = 14.0;
/// The least weight that is bold
const BOLD: f32 = 600.0;

/// What text asks of a font
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FaceQuery {
    pub(crate) weight: FontWeight,
    pub(crate) style: FontStyle,
    pub(crate) width: FontWidth,
}

impl FaceQuery {
    pub(crate) fn of(style: &acss::ComputedStyle) -> Self {
        Self {
            weight: crate::acss_to_parley::font_weight(style),
            style: crate::acss_to_parley::font_style(style),
            width: crate::acss_to_parley::font_width(style),
        }
    }

    fn slope(&self) -> f32 {
        match self.style {
            FontStyle::Normal => 0.0,
            FontStyle::Italic => ITALIC,
            FontStyle::Oblique(angle) => angle.unwrap_or(ITALIC),
        }
    }
}

/// How far a style is from a face: the smallest is taken, first by width, then by style, then by weight
pub(crate) type Distance = [(u8, f32); 3];

fn width_distance(asked: f32, (low, high): (f32, f32)) -> (u8, f32) {
    let goes_narrower = asked <= 100.0;
    match () {
        () if low <= asked && asked <= high => (0, 0.0),
        () if high < asked => (if goes_narrower { 1 } else { 2 }, asked - high),
        () => (if goes_narrower { 2 } else { 1 }, low - asked),
    }
}

fn style_distance(asked: FontStyle, face: FontFaceStyle) -> (u8, f32) {
    let (low, high) = match (asked, face) {
        (FontStyle::Italic, FontFaceStyle::Italic) => return (0, 0.0),
        (FontStyle::Normal, FontFaceStyle::Italic) => return (2, 0.0),
        (FontStyle::Oblique(_), FontFaceStyle::Italic) => return (5, 0.0),
        (_, FontFaceStyle::Normal) => (0.0, 0.0),
        (_, FontFaceStyle::Oblique(low, high)) => (low, high),
    };
    let asked = match asked {
        FontStyle::Normal => {
            return if low <= 0.0 && high >= 0.0 {
                (0, 0.0)
            } else if low > 0.0 {
                (1, low)
            } else {
                (3, -high)
            };
        }
        // (as those of its slope, but for italic faces before all of them)
        FontStyle::Italic => ITALIC,
        FontStyle::Oblique(angle) => angle.unwrap_or(ITALIC),
    };
    let is_there = low <= asked && asked <= high;
    let is_italic = matches!(face, FontFaceStyle::Oblique(..)) || asked == 0.0;
    if is_there && is_italic {
        return (0, f32::from(u8::from(asked == ITALIC)));
    }
    // the other way for angles below zero
    let (asked, low, high) = match asked < 0.0 {
        true => (-asked, -high, -low),
        false => (asked, low, high),
    };
    let goes_up = asked >= ITALIC;
    match () {
        () if low >= asked => (if goes_up { 1 } else { 2 }, low - asked),
        () if high > 0.0 => (if goes_up { 2 } else { 1 }, asked - high),
        () => (4, -high),
    }
}

fn weight_distance(asked: f32, (low, high): (f32, f32)) -> (u8, f32) {
    match () {
        () if low <= asked && asked <= high => (0, 0.0),
        () if (400.0..=500.0).contains(&asked) => match () {
            () if low > asked && low <= 500.0 => (1, low - asked),
            () if high < asked => (2, asked - high),
            () => (3, low - asked),
        },
        () if (high < asked) == (asked < 400.0) => (1, (asked - high).max(low - asked)),
        () => (2, (asked - high).max(low - asked)),
    }
}

impl FaceDescriptors {
    pub(crate) fn distance(&self, asked: &FaceQuery) -> Distance {
        [
            width_distance(
                asked.width.percentage(),
                self.width.unwrap_or((100.0, 100.0)),
            ),
            style_distance(asked.style, self.style.unwrap_or(FontFaceStyle::Normal)),
            weight_distance(asked.weight.value(), self.weight.unwrap_or((400.0, 400.0))),
        ]
    }

    /// Whether text is not as near to this face as to `other` whatever it asks for
    pub(crate) fn is_matched_apart(&self, other: &Self) -> bool {
        (self.weight, self.style, self.width) != (other.weight, other.style, other.width)
    }
}

/// The axes of a font that have to do with what its face is
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Axes {
    weight: Option<(f32, f32)>,
    width: Option<(f32, f32)>,
    slant: Option<(f32, f32)>,
    italic: bool,
    optical: bool,
    /// Whether the font is bold by itself, and whether it is slanted
    is_bold: bool,
    is_slanted: bool,
}

const WEIGHT: Tag = Tag::new(b"wght");
const WIDTH: Tag = Tag::new(b"wdth");
const SLANT: Tag = Tag::new(b"slnt");
const ITAL: Tag = Tag::new(b"ital");

fn covers(face: (f32, f32), axis: (f32, f32)) -> bool {
    face.0 <= axis.0 && axis.1 <= face.1
}

fn within(value: f32, (low, high): (f32, f32)) -> f32 {
    value.min(high).max(low)
}

impl Axes {
    pub(crate) fn of(font: &FontRef<'_>) -> Self {
        let own = skrifa::MetadataProvider::attributes(font);
        let mut axes = Self {
            is_bold: own.weight.value() >= BOLD,
            is_slanted: own.style != skrifa::attribute::Style::Normal,
            ..Self::default()
        };
        let known = font.fvar().and_then(|table| table.axes());
        for axis in known.into_iter().flatten() {
            let range = Some((axis.min_value().to_f32(), axis.max_value().to_f32()));
            match axis.axis_tag() {
                WEIGHT => axes.weight = range,
                WIDTH => axes.width = range,
                SLANT => axes.slant = range,
                ITAL => axes.italic = true,
                tag if tag == Tag::new(b"opsz") => axes.optical = true,
                _ => {}
            }
        }
        axes
    }

    /// Whether the face `face` of the font may keep one of the axes from what text asks for
    pub(crate) fn are_kept_by(&self, face: &FaceDescriptors) -> bool {
        let keeps = |face: Option<(f32, f32)>, axis: Option<(f32, f32)>| {
            face.zip(axis)
                .is_some_and(|(face, axis)| !covers(face, axis))
        };
        keeps(face.weight, self.weight)
            || keeps(face.width, self.width)
            || (face.style.is_some() && (self.slant.is_some() || self.italic))
            || (self.optical && face.metrics.size.is_some())
    }

    /// Where the axes are in the face `face` for text that asks for `asked`
    pub(crate) fn places(&self, face: &FaceDescriptors, asked: &FaceQuery) -> Vec<(Tag, f32)> {
        let mut places = Vec::new();
        if let Some(axis) = self.weight {
            let range = face.weight.unwrap_or(axis);
            places.push((WEIGHT, within(asked.weight.value(), range)));
        }
        if let Some(axis) = self.width {
            let range = face.width.unwrap_or(axis);
            places.push((WIDTH, within(asked.width.percentage(), range)));
        }
        let slope = asked.slope();
        let is_italic = self.italic
            && match face.style {
                Some(style) => style == FontFaceStyle::Italic,
                None => asked.style == FontStyle::Italic || (slope > 0.0 && self.slant.is_none()),
            };
        if self.italic {
            places.push((ITAL, f32::from(u8::from(is_italic))));
        }
        if self.slant.is_some() {
            let slope = match face.style {
                _ if is_italic => 0.0,
                None => slope,
                Some(FontFaceStyle::Normal) => 0.0,
                Some(FontFaceStyle::Italic) => ITALIC,
                Some(FontFaceStyle::Oblique(low, high)) => within(slope, (low, high)),
            };
            places.push((SLANT, -slope));
        }
        places
    }

    /// Whether text that asks for `asked` is made bold in the face `face`, and whether it is slanted
    pub(crate) fn lack(&self, face: &FaceDescriptors, asked: &FaceQuery) -> (bool, bool) {
        let is_light = !self.is_bold
            && match face.weight {
                Some((_, high)) => high < BOLD,
                None => self.weight.is_none(),
            };
        let is_upright = !self.is_slanted
            && match face.style {
                Some(FontFaceStyle::Italic) => false,
                Some(FontFaceStyle::Normal) => true,
                Some(FontFaceStyle::Oblique(_, high)) => high < ITALIC,
                None => self.slant.is_none() && !self.italic,
            };
        let is_bold = asked.weight.value() >= BOLD;
        (is_light && is_bold, is_upright && asked.slope() >= ITALIC)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn face(weight: Option<(f32, f32)>, style: Option<FontFaceStyle>) -> FaceDescriptors {
        FaceDescriptors {
            weight,
            style,
            ..FaceDescriptors::default()
        }
    }

    fn asked(weight: f32, style: FontStyle, width: f32) -> FaceQuery {
        FaceQuery {
            weight: FontWeight::new(weight),
            style,
            width: FontWidth::from_percentage(width),
        }
    }

    fn nearest(faces: &[FaceDescriptors], asked: &FaceQuery) -> usize {
        let distance = |at: &usize| faces[*at].distance(asked);
        let less = |a: &usize, b: &usize| distance(a).partial_cmp(&distance(b)).unwrap();
        (0..faces.len()).min_by(less).unwrap()
    }

    /// <https://drafts.csswg.org/css-fonts-4/#font-style-matching>, the third step
    #[test]
    fn the_nearest_weight_is_looked_for_on_its_side_first() {
        let ranges = [
            (100.0, 200.0),
            (350.0, 350.0),
            (480.0, 480.0),
            (600.0, 800.0),
        ];
        let faces = ranges.map(|range| face(Some(range), None));
        let weights = [
            150.0, 300.0, 380.0, 400.0, 490.0, 500.0, 550.0, 700.0, 900.0,
        ];
        let taken = weights.map(|weight| nearest(&faces, &asked(weight, FontStyle::Normal, 100.0)));
        assert_eq!(taken, [0, 0, 1, 2, 2, 2, 3, 3, 3]);
        // above 500 where nothing up to it is there, and below where nothing is
        let faces = [
            face(Some((700.0, 700.0)), None),
            face(Some((900.0, 900.0)), None),
        ];
        let of = |weight| nearest(&faces, &asked(weight, FontStyle::Normal, 100.0));
        assert_eq!([400.0, 800.0, 950.0].map(of), [0, 1, 1]);
    }

    /// The second step: widths go before styles, and those before weights
    #[test]
    fn the_nearest_style_is_looked_for_in_the_nearest_width() {
        use FontFaceStyle::{Italic, Normal, Oblique};
        let faces = [
            Normal,
            Italic,
            Oblique(10.0, 12.0),
            Oblique(30.0, 40.0),
            Oblique(-20.0, -20.0),
        ];
        let faces = faces.map(|style| face(None, Some(style)));
        let styles = [
            FontStyle::Normal,
            FontStyle::Italic,
            FontStyle::Oblique(None),
            FontStyle::Oblique(Some(5.0)),
            FontStyle::Oblique(Some(13.0)),
            FontStyle::Oblique(Some(35.0)),
            FontStyle::Oblique(Some(-15.0)),
        ];
        let of = |style| nearest(&faces, &asked(400.0, style, 100.0));
        assert_eq!(styles.map(of), [0, 1, 3, 2, 2, 3, 4]);
        // text that is oblique is upright rather than italic
        let of = |style| nearest(&faces[..2], &asked(400.0, style, 100.0));
        assert_eq!(
            styles[..3]
                .iter()
                .map(|style| of(*style))
                .collect::<Vec<_>>(),
            [0, 1, 0]
        );

        let narrow = FaceDescriptors {
            width: Some((50.0, 75.0)),
            ..face(Some((900.0, 900.0)), Some(Italic))
        };
        let faces = [face(None, None), narrow];
        let of = |width| nearest(&faces, &asked(400.0, FontStyle::Normal, width));
        assert_eq!([60.0, 80.0, 100.0, 125.0].map(of), [1, 1, 0, 0]);
    }

    #[test]
    fn a_font_that_is_bold_or_slanted_is_not_made_so_again() {
        let bold = asked(700.0, FontStyle::Italic, 100.0);
        let regular = Axes::default();
        let lack = |weight, style| regular.lack(&face(weight, style), &bold);
        assert_eq!(lack(None, None), (true, true));
        assert_eq!(
            lack(Some((100.0, 500.0)), Some(FontFaceStyle::Normal)),
            (true, true)
        );
        assert_eq!(
            lack(Some((100.0, 650.0)), Some(FontFaceStyle::Italic)),
            (false, false)
        );
        assert_eq!(
            regular.lack(&face(None, None), &asked(500.0, FontStyle::Normal, 100.0)),
            (false, false)
        );
        let own = Axes {
            is_bold: true,
            is_slanted: true,
            ..regular
        };
        assert_eq!(own.lack(&face(None, None), &bold), (false, false));
        let varies = Axes {
            weight: Some((100.0, 900.0)),
            slant: Some((-15.0, 0.0)),
            ..regular
        };
        assert_eq!(varies.lack(&face(None, None), &bold), (false, false));
        assert_eq!(
            varies.lack(&face(Some((400.0, 400.0)), None), &bold),
            (true, false)
        );
    }

    #[test]
    fn the_axes_of_a_font_stay_in_what_its_face_says() {
        let axes = Axes {
            weight: Some((100.0, 900.0)),
            slant: Some((-20.0, 0.0)),
            italic: true,
            ..Axes::default()
        };
        let whole = face(None, None);
        assert!(!axes.are_kept_by(&whole));
        let some = face(
            Some((300.0, 500.0)),
            Some(FontFaceStyle::Oblique(0.0, 10.0)),
        );
        assert!(axes.are_kept_by(&some));
        let of = |face: &FaceDescriptors, asked: &FaceQuery| {
            Vec::from_iter(axes.places(face, asked).into_iter().map(|(_, value)| value))
        };
        let bold = asked(700.0, FontStyle::Oblique(None), 100.0);
        assert_eq!(of(&some, &bold), [500.0, 0.0, -10.0]);
        assert_eq!(of(&whole, &bold), [700.0, 0.0, -14.0]);
        let italic = face(None, Some(FontFaceStyle::Italic));
        assert_eq!(of(&italic, &bold), [700.0, 1.0, 0.0]);
    }
}
