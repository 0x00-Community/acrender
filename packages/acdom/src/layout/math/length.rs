//! acrender: the lengths in attributes of MathML elements that are of no CSS property (`lspace`, `linethickness`).

use crate::node::Node;

/// What `text` is long for an element `node`, with percentages of `basis` (when they mean something); none
/// when it is no length. A number is one only when it is zero, as in CSS
pub(super) fn resolve(
    fonts: &mut parley::FontContext,
    (node, root): (&Node, Option<&Node>),
    text: &str,
    (basis, viewport): (Option<f32>, (f32, f32)),
) -> Option<f32> {
    let text = text.trim_matches(|c: char| c.is_ascii_whitespace());
    let digits = text
        .char_indices()
        .find(|&(at, c)| !(c.is_ascii_digit() || c == '.' || at == 0 && matches!(c, '+' | '-')))
        .map_or(text.len(), |(at, _)| at);
    let (number, unit) = text.split_at(digits);
    let number: f32 = number.parse().ok().filter(|_| !number.ends_with('.'))?;
    let style = node.style()?;
    let zoom = style.effective_zoom();
    let (width, height) = viewport;
    let one = match unit.to_ascii_lowercase().as_str() {
        "" if number == 0.0 => 0.0,
        "%" => basis? / 100.0,
        "px" => zoom,
        "in" => 96.0 * zoom,
        "cm" => 96.0 / 2.54 * zoom,
        "mm" => 96.0 / 25.4 * zoom,
        "q" => 96.0 / 101.6 * zoom,
        "pt" => 96.0 / 72.0 * zoom,
        "pc" => 16.0 * zoom,
        "em" => crate::acss_to_parley::font_size(style),
        "rem" => crate::acss_to_parley::font_size(root?.style()?),
        "ex" => super::MathFont::of(fonts, style)?.x_height(),
        "ch" => crate::font_metrics::zero_advance_in(fonts, style) as f32 * zoom,
        "vw" => width / 100.0,
        "vh" => height / 100.0,
        "vmin" => width.min(height) / 100.0,
        "vmax" => width.max(height) / 100.0,
        _ => return None,
    };
    Some(number * one)
}
