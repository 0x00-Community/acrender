//! acrender: conversion functions from acss computed values to Parley types.
//!
//! The functions give Parley the text style the specs say for acss's computed values (they were
//! judged equal to the earlier Stylo conversion on page sets, acss `docs/host-interface.md`). Lengths
//! are computed (unzoomed) in acss; Parley gets them multiplied by the element's effective zoom.

use std::borrow::Cow;

use crate::traits::node_id::NodeId;
use acss::ComputedStyle;
use acss::properties::keywords;
use acss::values::calc::ComputedLp;
use acss::values::font::{ComputedFontStyle, ComputedLineHeight, Family};
use acss::values::font_features::{FontVariantEastAsian, FontVariantLigatures, SettingsOf};
use acss::values::svg::BaselineShiftOf;
use acss::values::text::SpacingOf;

use crate::node::TextBrush;
use crate::small_caps::Caps;
use crate::text_fonts::Shown;

/// The Parley types the conversions produce
pub(crate) mod parley {
    pub(crate) use parley::BaseDirection;
    pub(crate) use parley::FontFeature;
    pub(crate) use parley::FontVariation;
    pub(crate) use parley::fontique::QueryFamily;
    pub(crate) use parley::layout::Alignment;
    pub(crate) use parley::setting::*;
    pub(crate) use parley::style::*;
}

/// The angle of `oblique` without one (css-fonts-4 `font-style`)
const DEFAULT_OBLIQUE_DEGREES: f32 = 14.0;

pub(crate) fn generic_font_family(name: &str) -> parley::GenericFamily {
    match name {
        "serif" => parley::GenericFamily::Serif,
        "monospace" => parley::GenericFamily::Monospace,
        "cursive" => parley::GenericFamily::Cursive,
        "fantasy" => parley::GenericFamily::Fantasy,
        "system-ui" => parley::GenericFamily::SystemUi,
        "ui-serif" => parley::GenericFamily::UiSerif,
        "ui-sans-serif" => parley::GenericFamily::UiSansSerif,
        "ui-monospace" => parley::GenericFamily::UiMonospace,
        "ui-rounded" => parley::GenericFamily::UiRounded,
        "emoji" => parley::GenericFamily::Emoji,
        "math" => parley::GenericFamily::Math,
        "fangsong" => parley::GenericFamily::FangSong,
        _ => parley::GenericFamily::SansSerif,
    }
}

/// A named family the platform spells as a generic (legacy web compatibility)
fn system_alias(name: &str) -> Option<parley::GenericFamily> {
    #[cfg(target_vendor = "apple")]
    if name == "-apple-system" {
        return Some(parley::GenericFamily::SystemUi);
    }
    #[cfg(target_os = "macos")]
    if name == "BlinkMacSystemFont" {
        return Some(parley::GenericFamily::SystemUi);
    }
    let _ = name;
    None
}

pub(crate) fn query_font_family(input: &Family) -> parley::QueryFamily<'_> {
    match input {
        Family::Named(name) => match system_alias(name) {
            Some(generic) => parley::QueryFamily::Generic(generic),
            None => parley::QueryFamily::Named(name),
        },
        Family::Generic(generic) => parley::QueryFamily::Generic(generic_font_family(generic)),
    }
}

fn font_family_name(input: &Family) -> parley::FontFamilyName<'static> {
    match input {
        Family::Named(name) => match system_alias(name) {
            Some(generic) => parley::FontFamilyName::Generic(generic),
            None => parley::FontFamilyName::Named(Cow::Owned(name.to_string())),
        },
        Family::Generic(generic) => parley::FontFamilyName::Generic(generic_font_family(generic)),
    }
}

/// css-fonts-4 font matching: when no family in the list has the face, the user agent's default
/// font, which is serif in Chrome and Firefox (Times on macOS), not the system's fallback for the
/// script (Helvetica); so a list without a generic family ends in serif
fn with_default_family(
    mut families: Vec<parley::FontFamilyName<'static>>,
) -> Vec<parley::FontFamilyName<'static>> {
    if !families
        .iter()
        .any(|f| matches!(f, parley::FontFamilyName::Generic(_)))
    {
        families.push(parley::FontFamilyName::Generic(
            parley::GenericFamily::Serif,
        ));
    }
    families
}

/// The families of text styled `style`
pub(crate) fn font_families(style: &ComputedStyle) -> Vec<parley::FontFamilyName<'static>> {
    let families = style.groups.font_family().0.iter();
    with_default_family(families.map(font_family_name).collect())
}

/// The families of a canvas `font`'s family list (CSS text) as element text has them: system
/// aliases as generics, serif at the end; unparsable entries are skipped
pub(crate) fn canvas_families(list: &str) -> Vec<parley::FontFamilyName<'static>> {
    let families = parley::FontFamilyName::parse_css_list(list)
        .filter_map(Result::ok)
        .map(|name| match name {
            parley::FontFamilyName::Named(name) => match system_alias(&name) {
                Some(generic) => parley::FontFamilyName::Generic(generic),
                None => parley::FontFamilyName::Named(Cow::Owned(name.into_owned())),
            },
            generic => generic.into_owned(),
        })
        .collect();
    with_default_family(families)
}

/// The `opsz` axis at the used font size, as `font-optical-sizing: auto` sets it
pub(crate) fn optical_size(size: f32) -> parley::FontVariation {
    parley::FontVariation {
        tag: parley::Tag::from_bytes(*b"opsz"),
        value: size,
    }
}

pub(crate) fn font_weight(style: &ComputedStyle) -> parley::FontWeight {
    parley::FontWeight::new(style.groups.font_weight().0)
}

pub(crate) fn font_width(style: &ComputedStyle) -> parley::FontWidth {
    parley::FontWidth::from_percentage(style.groups.font_width().0)
}

pub(crate) fn font_style(style: &ComputedStyle) -> parley::FontStyle {
    match *style.groups.font_style() {
        ComputedFontStyle::Normal => parley::FontStyle::Normal,
        ComputedFontStyle::Italic => parley::FontStyle::Italic,
        ComputedFontStyle::Oblique(angle) => {
            parley::FontStyle::Oblique(Some(angle.unwrap_or(DEFAULT_OBLIQUE_DEGREES)))
        }
    }
}

fn tag(name: &str) -> Option<parley::Tag> {
    let bytes: [u8; 4] = name.as_bytes().try_into().ok()?;
    Some(parley::Tag::from_bytes(bytes))
}

/// css-fonts-4: `font-variation-settings`, after the `opsz` axis that `font-optical-sizing: auto`
/// sets to the used font size in px (as Chrome does; a font without the axis ignores it). macOS's
/// system font has the axis: without it, 15px text drew with the display cut, 15% narrower.
pub(crate) fn font_variations(style: &ComputedStyle) -> Vec<parley::FontVariation> {
    let mut out = font_variation_settings(style);
    if let Some(opsz) = optical_size_at(style, font_size(style))
        && !out.iter().any(|v| v.tag == opsz.tag)
    {
        out.insert(0, opsz);
    }
    out
}

/// acrender: the optical size of text in a font of `size`, unless the style has none
pub(crate) fn optical_size_at(style: &ComputedStyle, size: f32) -> Option<parley::FontVariation> {
    let is_auto = *style.groups.font_optical_sizing() == keywords::FontOpticalSizing::Auto;
    is_auto.then(|| optical_size(size))
}

pub(crate) fn font_variation_settings(style: &ComputedStyle) -> Vec<parley::FontVariation> {
    let out: Vec<parley::FontVariation> = match &style.groups.font_variation_settings().0 {
        SettingsOf::Normal => Vec::new(),
        SettingsOf::List(list) => list
            .iter()
            .filter_map(|(name, value)| {
                Some(parley::FontVariation {
                    tag: tag(name)?,
                    value: *value,
                })
            })
            .collect(),
    };
    out
}

#[inline]
pub(crate) fn feature(tag: &[u8; 4], value: u16) -> parley::FontFeature {
    parley::FontFeature {
        tag: parley::Tag::from_bytes(*tag),
        value,
    }
}

fn font_feature_settings(style: &ComputedStyle, out: &mut Vec<parley::FontFeature>) {
    if let SettingsOf::List(list) = &style.groups.font_feature_settings().0 {
        out.extend(list.iter().filter_map(|(name, value)| {
            Some(parley::FontFeature {
                tag: tag(name)?,
                value: u16::try_from(*value).unwrap_or(u16::MAX),
            })
        }));
    }
}

fn font_variant_ligatures(input: &FontVariantLigatures, out: &mut Vec<parley::FontFeature>) {
    let (common, discretionary, historical, contextual) = match *input {
        FontVariantLigatures::Normal => return,
        FontVariantLigatures::None => {
            for tag in [b"liga", b"clig", b"dlig", b"hlig", b"calt"] {
                out.push(feature(tag, 0));
            }
            return;
        }
        FontVariantLigatures::Some {
            common,
            discretionary,
            historical,
            contextual,
        } => (common, discretionary, historical, contextual),
    };
    if let Some(on) = common {
        out.push(feature(b"liga", on.into()));
        out.push(feature(b"clig", on.into()));
    }
    if let Some(on) = discretionary {
        out.push(feature(b"dlig", on.into()));
    }
    if let Some(on) = historical {
        out.push(feature(b"hlig", on.into()));
    }
    if let Some(on) = contextual {
        out.push(feature(b"calt", on.into()));
    }
}

/// css-fonts-4 `font-variant-caps`: the OpenType features each value turns on
fn font_variant_caps(
    input: keywords::FontVariantCaps,
    caps: Caps,
    out: &mut Vec<parley::FontFeature>,
) {
    out.extend(caps.features(input).iter().map(|t| feature(t, 1)));
}

fn font_variant_position(input: keywords::FontVariantPosition, out: &mut Vec<parley::FontFeature>) {
    match input {
        keywords::FontVariantPosition::Normal => {}
        keywords::FontVariantPosition::Sub => out.push(feature(b"subs", 1)),
        keywords::FontVariantPosition::Super => out.push(feature(b"sups", 1)),
    }
}

fn font_variant_numeric(style: &ComputedStyle, out: &mut Vec<parley::FontFeature>) {
    for word in style.groups.font_variant_numeric().0.iter().flatten() {
        let tag = match *word {
            "lining-nums" => b"lnum",
            "oldstyle-nums" => b"onum",
            "proportional-nums" => b"pnum",
            "tabular-nums" => b"tnum",
            "diagonal-fractions" => b"frac",
            "stacked-fractions" => b"afrc",
            "ordinal" => b"ordn",
            "slashed-zero" => b"zero",
            _ => continue,
        };
        out.push(feature(tag, 1));
    }
}

fn font_variant_east_asian(input: &FontVariantEastAsian, out: &mut Vec<parley::FontFeature>) {
    let variant = input.variant.and_then(|v| match v {
        "jis78" => Some(b"jp78"),
        "jis83" => Some(b"jp83"),
        "jis90" => Some(b"jp90"),
        "jis04" => Some(b"jp04"),
        "simplified" => Some(b"smpl"),
        "traditional" => Some(b"trad"),
        _ => None,
    });
    out.extend(variant.map(|t| feature(t, 1)));
    let width = input.width.and_then(|w| match w {
        "full-width" => Some(b"fwid"),
        "proportional-width" => Some(b"pwid"),
        _ => None,
    });
    out.extend(width.map(|t| feature(t, 1)));
    if input.ruby {
        out.push(feature(b"ruby", 1));
    }
}

fn font_kerning(input: keywords::FontKerning, out: &mut Vec<parley::FontFeature>) {
    if input == keywords::FontKerning::None {
        out.extend([feature(b"kern", 0), feature(b"vkrn", 0)]);
    }
}

/// acrender: as Chrome, which leaves the ligatures out when asked for speed
fn text_rendering(input: keywords::TextRendering, out: &mut Vec<parley::FontFeature>) {
    if input == keywords::TextRendering::Optimizespeed {
        out.extend([feature(b"liga", 0), feature(b"clig", 0)]);
    }
}

/// The full list of OpenType font features for a computed font style. css-fonts-4 feature
/// precedence: the `font-variant-*` features first, `font-feature-settings` last so it wins. The
/// list is sorted by tag keeping, for a tag given more than once, the last (highest precedence)
/// value. `shown` is how the font has it
pub(crate) fn font_features(style: &ComputedStyle, shown: Shown<'_>) -> Vec<parley::FontFeature> {
    let mut features = shown.features_of_face().to_vec();
    let groups = &style.groups;
    text_rendering(*groups.text_rendering(), &mut features);
    font_kerning(*groups.font_kerning(), &mut features);
    font_variant_ligatures(groups.font_variant_ligatures(), &mut features);
    font_variant_caps(*groups.font_variant_caps(), shown.caps, &mut features);
    font_variant_numeric(style, &mut features);
    font_variant_east_asian(groups.font_variant_east_asian(), &mut features);
    font_variant_position(*groups.font_variant_position(), &mut features);
    features.extend_from_slice(shown.alternates());
    font_feature_settings(style, &mut features);

    let mut last: Vec<parley::FontFeature> = Vec::with_capacity(features.len());
    for f in features.into_iter().rev() {
        if !last.iter().any(|kept| kept.tag == f.tag) {
            last.push(f);
        }
    }
    last.sort_by_key(|feature| feature.tag);
    last
}

/// acrender: `font-variant-numeric: tabular-nums` for text whose style does not ask for a feature `tnum`
pub(crate) fn use_tabular_digits<B: parley::Brush>(style: &mut parley::TextStyle<'_, '_, B>) {
    let parley::FontFeatures::List(features) = &mut style.font_features else {
        return;
    };
    let digits = feature(b"tnum", 1);
    if !features.iter().any(|feature| feature.tag == digits.tag) {
        features.to_mut().push(digits);
        features.to_mut().sort_by_key(|feature| feature.tag);
    }
}

pub(crate) fn base_direction(style: &ComputedStyle) -> parley::BaseDirection {
    if *style.groups.unicode_bidi() == keywords::UnicodeBidi::Plaintext {
        return parley::BaseDirection::Auto;
    }
    match style.groups.direction() {
        keywords::Direction::Ltr => parley::BaseDirection::Ltr,
        keywords::Direction::Rtl => parley::BaseDirection::Rtl,
    }
}

/// acrender: the control characters `unicode-bidi` stands for around the content of an inline element (CSS
/// Writing Modes 4 §2.4.2)
pub(crate) fn bidi_controls(style: &ComputedStyle) -> (&'static str, &'static str) {
    let rtl = *style.groups.direction() == keywords::Direction::Rtl;
    let pick = |ltr, rtl_one| if rtl { rtl_one } else { ltr };
    match style.groups.unicode_bidi() {
        keywords::UnicodeBidi::Normal => ("", ""),
        keywords::UnicodeBidi::Embed => (pick("\u{202a}", "\u{202b}"), "\u{202c}"),
        keywords::UnicodeBidi::Isolate => (pick("\u{2066}", "\u{2067}"), "\u{2069}"),
        keywords::UnicodeBidi::BidiOverride => (pick("\u{202d}", "\u{202e}"), "\u{202c}"),
        keywords::UnicodeBidi::IsolateOverride => (
            pick("\u{2068}\u{202d}", "\u{2068}\u{202e}"),
            "\u{202c}\u{2069}",
        ),
        keywords::UnicodeBidi::Plaintext => ("\u{2068}", "\u{2069}"),
    }
}

/// acrender: the same for a block or a `<text>` itself, whose direction is the paragraph's
pub(crate) fn own_bidi_controls(style: &ComputedStyle) -> (&'static str, &'static str) {
    match style.groups.unicode_bidi() {
        keywords::UnicodeBidi::BidiOverride | keywords::UnicodeBidi::IsolateOverride => {
            match style.groups.direction() {
                keywords::Direction::Ltr => ("\u{202d}", "\u{202c}"),
                keywords::Direction::Rtl => ("\u{202e}", "\u{202c}"),
            }
        }
        _ => ("", ""),
    }
}

pub(crate) fn text_align(style: &ComputedStyle) -> parley::Alignment {
    use keywords::TextAlign as T;
    match style.groups.text_align() {
        T::Start | T::MatchParent => parley::Alignment::Start,
        T::End => parley::Alignment::End,
        T::Left | T::WebkitLeft => parley::Alignment::Left,
        T::Right | T::WebkitRight => parley::Alignment::Right,
        T::Center | T::WebkitCenter | T::MozCenterOrInherit => parley::Alignment::Center,
        T::Justify | T::JustifyAll => parley::Alignment::Justify,
    }
}

/// `None` for `text-align-last: auto` (css-text-3: `text-align-all: justify-all` justifies the
/// last line too)
pub(crate) fn text_align_last(style: &ComputedStyle) -> Option<parley::Alignment> {
    use keywords::TextAlignLast as L;
    match style.groups.text_align_last() {
        L::Auto | L::MatchParent => (*style.groups.text_align() == keywords::TextAlign::JustifyAll)
            .then_some(parley::Alignment::Justify),
        L::Start => Some(parley::Alignment::Start),
        L::End => Some(parley::Alignment::End),
        L::Left => Some(parley::Alignment::Left),
        L::Right => Some(parley::Alignment::Right),
        L::Center => Some(parley::Alignment::Center),
        L::Justify => Some(parley::Alignment::Justify),
    }
}

pub(crate) fn overflow_wrap(style: &ComputedStyle) -> parley::OverflowWrap {
    // css-text-3: `word-break: break-word` is `normal` with `overflow-wrap: anywhere`
    let break_word = *style.groups.word_break() == keywords::WordBreak::BreakWord;
    match style.groups.overflow_wrap() {
        _ if break_word => parley::OverflowWrap::Anywhere,
        keywords::OverflowWrap::Normal => parley::OverflowWrap::Normal,
        keywords::OverflowWrap::BreakWord => parley::OverflowWrap::BreakWord,
        keywords::OverflowWrap::Anywhere => parley::OverflowWrap::Anywhere,
    }
}

pub(crate) fn text_wrap_mode(style: &ComputedStyle) -> parley::TextWrapMode {
    // acrender: what stands in one square of a vertical line is not broken
    if crate::layout::inline::combines(style) {
        return parley::TextWrapMode::NoWrap;
    }
    match style.groups.text_wrap_mode() {
        keywords::TextWrapMode::Wrap => parley::TextWrapMode::Wrap,
        keywords::TextWrapMode::Nowrap => parley::TextWrapMode::NoWrap,
    }
}

/// css-text-4 `white-space-collapse`; Parley has no `discard` or `preserve-spaces`, which map to
/// the nearest value it has
pub(crate) fn white_space_collapse(style: &ComputedStyle) -> parley::WhiteSpaceCollapse {
    use keywords::WhiteSpaceCollapse as W;
    match style.groups.white_space_collapse() {
        W::Collapse | W::Discard => parley::WhiteSpaceCollapse::Collapse,
        W::Preserve | W::PreserveSpaces => parley::WhiteSpaceCollapse::Preserve,
        W::PreserveBreaks => parley::WhiteSpaceCollapse::PreserveBreaks,
        W::BreakSpaces => parley::WhiteSpaceCollapse::BreakSpaces,
    }
}

/// The used `line-height` in px on a screen of `scale`; `None` if it is `normal`, the font's
pub(crate) fn line_height(style: &ComputedStyle, scale: f32) -> Option<f32> {
    let normal = matches!(style.groups.line_height(), ComputedLineHeight::Normal);
    (!normal).then(|| used_line_height(style, font_size(style), style.effective_zoom(), scale))
}

/// The used `line-height` in px on a screen of `scale` (`normal` approximated as 1.2em, as Stylo's
/// conversion did). As in Chrome 159 it is in layout units of device pixels: a length and the font size
/// come to the nearest, and what a number of times that font size makes is rounded down
pub(crate) fn used_line_height(
    style: &ComputedStyle,
    font_size: f32,
    zoom: f32,
    scale: f32,
) -> f32 {
    let nearest = |px: f32| (px * scale * 64.0).round() / 64.0;
    match *style.groups.line_height() {
        ComputedLineHeight::Normal => font_size * 1.2,
        ComputedLineHeight::Number(num) => {
            acss_taffy::in_layout_units(nearest(font_size) * num) / scale
        }
        ComputedLineHeight::Length(px) => nearest(px * zoom) / scale,
    }
}

/// The used font size in px: the computed size times the effective zoom
pub(crate) fn font_size(style: &ComputedStyle) -> f32 {
    style.groups.font_size().px * style.effective_zoom()
}

/// css-inline-3 `alignment-baseline` and `baseline-shift` as Parley's `VerticalAlign`.
/// Percentages resolve against the element's own `line-height`.
pub(crate) fn vertical_align(style: &ComputedStyle, scale: f32) -> parley::VerticalAlign {
    use keywords::AlignmentBaseline as A;
    let alignment = match style.groups.alignment_baseline() {
        // (what an atomic box with it or with `middle` has on the baseline is its middle, see
        // `size_inline_boxes`)
        A::Baseline | A::Alphabetic | A::Mathematical | A::WebkitBaselineMiddle => {
            parley::AlignmentBaseline::Baseline
        }
        A::TextBottom | A::Ideographic => parley::AlignmentBaseline::TextBottom,
        A::Middle | A::Central => parley::AlignmentBaseline::Middle,
        A::TextTop | A::Hanging => parley::AlignmentBaseline::TextTop,
    };
    let shift = match style.groups.baseline_shift() {
        BaselineShiftOf::Sub => parley::BaselineShift::Sub,
        BaselineShiftOf::Super => parley::BaselineShift::Super,
        BaselineShiftOf::Top => parley::BaselineShift::Top,
        BaselineShiftOf::Bottom => parley::BaselineShift::Bottom,
        // Parley cannot align the subtree's centre with the line box's centre yet; `middle` is
        // the nearest it has
        BaselineShiftOf::Center => return parley::VerticalAlign::MIDDLE,
        BaselineShiftOf::Length(lp) => {
            let zoom = style.effective_zoom();
            let line_height = used_line_height(style, font_size(style), zoom, scale);
            parley::BaselineShift::Length(used_lp(lp, line_height, zoom))
        }
    };
    parley::VerticalAlign::new(alignment, shift)
}

/// css-inline-3 `vertical-align` of an inline box in a line (a span or an atomic inline), whose
/// parent box in the line has the used font size `parent_font_size` (px), in a layout of `scale`
/// device pixels a px: as [`vertical_align`], but `sub` and `super` shift the box as Blink does,
/// by a fifth and a third of the parent's font size and a device pixel more, in 64ths of a device
/// pixel (its `LayoutUnit`, the font size rounded to one and the division truncated). Parley's
/// `Sub` and `Super` leave out the pixel: a `<sup>` sat a pixel lower than in Chrome, and its
/// line was a pixel shorter (Chrome 159: 35.328125px for `x<sup>cc</sup>` in 16px/30px Go Mono at
/// 1x, 34.828125 at 2x, where acdom's was 34)
pub(crate) fn vertical_align_in(
    style: &ComputedStyle,
    parent_font_size: f32,
    scale: f32,
) -> parley::VerticalAlign {
    let align = vertical_align(style, scale);
    let (divisor, sign) = match align.shift {
        parley::BaselineShift::Sub => (5, -1.0),
        parley::BaselineShift::Super => (3, 1.0),
        _ => return align,
    };
    const UNIT: f32 = 64.0;
    let font_size = (parent_font_size * scale * UNIT).round() as i64;
    let device = (font_size / divisor) as f32 / UNIT + 1.0;
    // a length is in px, which the layout scales
    parley::VerticalAlign::new(
        align.alignment,
        parley::BaselineShift::Length(sign * device / scale),
    )
}

/// Whether a box in a line has its middle half the height of an `x` over the baseline of what it is in
pub(crate) fn is_on_middle(style: &ComputedStyle) -> bool {
    let align = vertical_align(style, 1.0);
    align.alignment == parley::AlignmentBaseline::Middle
        && matches!(align.shift, parley::BaselineShift::Length(_))
}

/// A length-percentage's used px: percentages of `basis` (already used px), lengths zoomed
pub(crate) fn used_lp(lp: &ComputedLp, basis: f32, zoom: f32) -> f32 {
    lp.zoomed(zoom).resolve(basis)
}

fn spacing(value: &SpacingOf<ComputedLp>, font_size: f32, zoom: f32) -> f32 {
    match value {
        SpacingOf::Normal => 0.0,
        SpacingOf::Lp(lp) => used_lp(lp, font_size, zoom),
    }
}

/// The used `word-spacing` in px
pub(crate) fn word_spacing(style: &ComputedStyle) -> f32 {
    spacing(
        style.groups.word_spacing(),
        font_size(style),
        style.effective_zoom(),
    )
}

/// The used `letter-spacing` in px
pub(crate) fn letter_spacing(style: &ComputedStyle) -> f32 {
    spacing(
        style.groups.letter_spacing(),
        font_size(style),
        style.effective_zoom(),
    )
}

/// Where the text of a style may break in general
pub(crate) fn line_break_config(
    style: &ComputedStyle,
    lang: Option<&str>,
) -> parley_engine::LineBreakConfig {
    parley_engine::LineBreakConfig {
        word_break: match style.groups.word_break() {
            keywords::WordBreak::BreakAll => parley::WordBreak::BreakAll,
            keywords::WordBreak::KeepAll => parley::WordBreak::KeepAll,
            keywords::WordBreak::Normal
            | keywords::WordBreak::Manual
            | keywords::WordBreak::AutoPhrase
            | keywords::WordBreak::BreakWord => parley::WordBreak::Normal,
        },
        line_break: match style.groups.line_break() {
            keywords::LineBreak::Loose => parley::LineBreak::Loose,
            keywords::LineBreak::Normal => parley::LineBreak::Normal,
            keywords::LineBreak::Auto | keywords::LineBreak::Strict => parley::LineBreak::Strict,
            keywords::LineBreak::Anywhere => parley::LineBreak::Anywhere,
        },
        language: lang.and_then(|l| parley::Language::parse(l).ok()),
    }
}

/// The `line-height` of what is styled `style`, on a screen of `scale`
pub(crate) fn parley_line_height(style: &ComputedStyle, scale: f32) -> parley::LineHeight {
    line_height(style, scale).map_or(parley::LineHeight::NORMAL, parley::LineHeight::Absolute)
}

pub(crate) fn style(
    span_id: NodeId,
    style: &ComputedStyle,
    lang: Option<&str>,
    scale: f32,
) -> parley::TextStyle<'static, 'static, TextBrush> {
    let font_size = font_size(style);
    let line_height = parley_line_height(style, scale);
    let families = font_families(style);

    let parley_engine::LineBreakConfig {
        word_break,
        line_break,
        language,
    } = line_break_config(style, lang);

    parley::TextStyle {
        font_family: parley::FontFamily::List(Cow::Owned(families)),
        font_size,
        font_width: font_width(style),
        font_style: font_style(style),
        font_weight: font_weight(style),
        font_variations: parley::FontVariations::List(Cow::Owned(font_variations(style))),
        font_features: parley::FontFeatures::List(Cow::Owned(font_features(
            style,
            Shown::plain(Caps::Own),
        ))),
        locale: language,
        line_height,
        vertical_align: vertical_align(style, scale),
        word_spacing: word_spacing(style),
        letter_spacing: letter_spacing(style),
        text_wrap_mode: text_wrap_mode(style),
        white_space_collapse: white_space_collapse(style),
        collapsed_space: Default::default(),
        overflow_wrap: overflow_wrap(style),
        word_break,
        line_break,

        // Contains NodeId
        brush: TextBrush::from_id(span_id),

        // Decorations do not affect layout: paint reads them through the NodeId in `brush`, so
        // they can change without rebuilding the Parley layout (as with Stylo's conversion)
        has_underline: Default::default(),
        underline_offset: Default::default(),
        underline_size: Default::default(),
        underline_brush: Default::default(),
        has_strikethrough: Default::default(),
        strikethrough_offset: Default::default(),
        strikethrough_size: Default::default(),
        strikethrough_brush: Default::default(),
    }
}
