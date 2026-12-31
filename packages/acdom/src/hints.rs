//! acrender: an element's presentational hints as CSS declarations for acss
//! (`acss::Engine::set_hints`, cascaded below every author rule).
//!
//! HTML's rendering section maps legacy attributes to CSS properties
//! (<https://html.spec.whatwg.org/multipage/rendering.html>), and SVG presentation attributes are
//! author-level hints parsed as CSS (<https://svgwg.org/svg2-draft/styling.html#PresentationAttributes>).
//! This produces the HTML declaration text, which acss parses in UA mode, and the SVG attribute
//! text, which acss parses as SVG presentation attributes; acss drops what is invalid.

use std::fmt::Write as _;

use markup5ever::{LocalName, local_name, ns};

use crate::node::ElementData;

/// acrender: the presentation attributes every SVG element has (SVG 2 §6.6)
const SVG_PRESENTATION: &[&str] = &[
    "alignment-baseline",
    "baseline-shift",
    "clip-path",
    "clip-rule",
    "color",
    "color-interpolation",
    "color-interpolation-filters",
    "cursor",
    "direction",
    "display",
    "dominant-baseline",
    "fill",
    "fill-opacity",
    "fill-rule",
    "filter",
    "flood-color",
    "flood-opacity",
    "font-family",
    "font-size",
    "font-size-adjust",
    "font-stretch",
    "font-style",
    "font-variant",
    "font-weight",
    "image-rendering",
    "letter-spacing",
    "lighting-color",
    "marker-end",
    "marker-mid",
    "marker-start",
    "mask",
    "mask-type",
    "opacity",
    "overflow",
    "paint-order",
    "pointer-events",
    "shape-rendering",
    "stop-color",
    "stop-opacity",
    "stroke",
    "stroke-dasharray",
    "stroke-dashoffset",
    "stroke-linecap",
    "stroke-linejoin",
    "stroke-miterlimit",
    "stroke-opacity",
    "stroke-width",
    "text-anchor",
    "text-decoration",
    "text-overflow",
    "text-rendering",
    "transform-origin",
    "unicode-bidi",
    "vector-effect",
    "visibility",
    "white-space",
    "word-spacing",
    "writing-mode",
];

/// acrender: the attributes of SVG element `tag` that are presentation attributes on it alone: its
/// geometry, and the transform under the name it has there
fn svg_geometry_attributes(tag: &str) -> &'static [(&'static str, &'static str)] {
    macro_rules! same {
        ($($name:literal),*) => { &[$(($name, $name),)* ("transform", "transform")] };
    }
    macro_rules! shape {
        ($($name:literal),*) => {
            &[$(($name, $name),)* ("path-length", "pathLength"), ("transform", "transform")]
        };
    }
    match tag {
        "path" => shape!("d"),
        "rect" => shape!("x", "y", "width", "height", "rx", "ry"),
        "circle" => shape!("cx", "cy", "r"),
        "ellipse" => shape!("cx", "cy", "rx", "ry"),
        "line" | "polyline" | "polygon" => shape!(),
        "svg" | "image" | "foreignObject" => same!("x", "y", "width", "height"),
        "use" | "symbol" => same!("x", "y"),
        "linearGradient" | "radialGradient" => &[("transform", "gradientTransform")],
        "pattern" => &[("transform", "patternTransform")],
        _ => &[("transform", "transform")],
    }
}

/// The property that the attribute `name` of any SVG element is
#[cfg(feature = "svg")]
pub(crate) fn svg_property(name: &str) -> Option<&'static str> {
    SVG_PRESENTATION.iter().copied().find(|own| *own == name)
}

/// The property that the attribute `name`, which is of the geometry of SVG element `tag`, is
#[cfg(feature = "svg")]
pub(crate) fn svg_geometry_property(tag: &str, name: &str) -> Option<&'static str> {
    let own = svg_geometry_attributes(tag).iter();
    own.filter(|(property, _)| !matches!(*property, "transform" | "path-length"))
        .find_map(|(property, attribute)| (*attribute == name).then_some(*property))
}

/// Whether the attribute `name` of the SVG element `tag` is a property
#[cfg(feature = "svg")]
pub(crate) fn is_svg_presentation(tag: &str, name: &str) -> bool {
    let mut own = svg_geometry_attributes(tag).iter();
    svg_property(name).is_some() || own.any(|(_, attribute)| *attribute == name)
}

/// A length or percentage from an HTML attribute, as CSS
enum Dimension {
    Px(f64),
    Percent(f64),
}

impl Dimension {
    fn css(&self) -> String {
        match self {
            Dimension::Px(v) => format!("{v}px"),
            Dimension::Percent(v) => format!("{v}%"),
        }
    }
}

fn is_html_space(c: char) -> bool {
    matches!(c, '\t' | '\n' | '\x0c' | '\r' | ' ')
}

/// HTML's "rules for parsing dimension values" (and, with `nonzero`, the "nonzero" variant used
/// by the "(ignoring zero)" mappings)
fn parse_dimension(input: &str, nonzero: bool) -> Option<Dimension> {
    let rest = input.trim_start_matches(is_html_space);
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let mut value: f64 = rest.get(..digits)?.parse().ok()?;
    let mut rest = &rest[digits..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let fraction = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if fraction > 0 {
            let text = format!("0.{}", &after_dot[..fraction]);
            value += text.parse::<f64>().ok()?;
            rest = &after_dot[fraction..];
        } else {
            rest = after_dot;
        }
    }
    if nonzero && value == 0.0 {
        return None;
    }
    match rest.chars().next() {
        Some('%') => Some(Dimension::Percent(value)),
        // a share of what is left over, which only the columns of a `<frameset>` know
        Some('*') => None,
        _ => Some(Dimension::Px(value)),
    }
}

/// HTML's "rules for parsing non-negative integers" (`-0` is 0, a negative number an error)
pub(crate) fn parse_non_negative_integer(input: &str) -> Option<u32> {
    parse_integer(input).and_then(|value| u32::try_from(value).ok())
}

/// HTML's "rules for parsing integers"
fn parse_integer(input: &str) -> Option<i32> {
    let rest = input.trim_start_matches(is_html_space);
    let (negative, rest) = match rest.as_bytes().first() {
        Some(b'-') => (true, &rest[1..]),
        Some(b'+') => (false, &rest[1..]),
        _ => (false, rest),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let magnitude: i64 = rest.get(..digits)?.parse().ok()?;
    i32::try_from(if negative { -magnitude } else { magnitude }).ok()
}

/// HTML's "rules for parsing a legacy colour value", as `#rrggbb`
fn parse_legacy_color(input: &str) -> Option<String> {
    let input = input.trim_matches(is_html_space);
    if input.is_empty() || input.eq_ignore_ascii_case("transparent") {
        return None;
    }
    let lower = input.to_ascii_lowercase();
    if let Some((_, rgb)) = acss::values::color::named::NAMED
        .iter()
        .find(|(name, _)| *name == lower)
    {
        return Some(format!("#{rgb:06x}"));
    }
    let chars: Vec<char> = input.chars().collect();
    if chars.len() == 4 && chars[0] == '#' && chars[1..].iter().all(char::is_ascii_hexdigit) {
        let mut out = String::from("#");
        for c in &chars[1..] {
            out.push(*c);
            out.push(*c);
        }
        return Some(out);
    }
    let mut s: String = chars
        .iter()
        .map(|&c| {
            if (c as u32) > 0xffff {
                "00".to_owned()
            } else {
                c.to_string()
            }
        })
        .collect();
    if s.chars().count() > 128 {
        s = s.chars().take(128).collect();
    }
    if let Some(stripped) = s.strip_prefix('#') {
        s = stripped.to_owned();
    }
    let mut hex: Vec<char> = s
        .chars()
        .map(|c| if c.is_ascii_hexdigit() { c } else { '0' })
        .collect();
    while hex.is_empty() || !hex.len().is_multiple_of(3) {
        hex.push('0');
    }
    let mut length = hex.len() / 3;
    let mut parts: Vec<Vec<char>> = hex.chunks(length).map(<[char]>::to_vec).collect();
    if length > 8 {
        for part in &mut parts {
            part.drain(..length - 8);
        }
        length = 8;
    }
    while length > 2 && parts.iter().all(|p| p.first() == Some(&'0')) {
        for part in &mut parts {
            part.remove(0);
        }
        length -= 1;
    }
    let mut out = String::from("#");
    for part in &parts {
        let two: String = part.iter().take(2).collect();
        let byte = u8::from_str_radix(&two, 16).ok()?;
        let _ = write!(out, "{byte:02x}");
    }
    Some(out)
}

/// HTML's "rules for parsing a legacy font size", as the `font-size` keyword it maps to
fn parse_legacy_font_size(input: &str) -> Option<&'static str> {
    const KEYWORDS: [&str; 7] = [
        "x-small",
        "small",
        "medium",
        "large",
        "x-large",
        "xx-large",
        "xxx-large",
    ];
    let rest = input.trim_start_matches(is_html_space);
    let (sign, rest) = match rest.as_bytes().first() {
        Some(b'+') => (1, &rest[1..]),
        Some(b'-') => (-1, &rest[1..]),
        _ => (0, rest),
    };
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let value: i64 = rest[..digits].parse().unwrap_or(i64::MAX);
    let value = match sign {
        1 => value.saturating_add(3),
        -1 => 3i64.saturating_sub(value),
        _ => value,
    };
    let index = usize::try_from(value.clamp(1, 7) - 1).ok()?;
    Some(KEYWORDS[index])
}

/// The generic families a `<font face>` name stands for as a keyword rather than a family name
const GENERIC_FAMILIES: &[&str] = &[
    "serif",
    "sans-serif",
    "monospace",
    "cursive",
    "fantasy",
    "system-ui",
    "ui-serif",
    "ui-sans-serif",
    "ui-monospace",
    "ui-rounded",
    "math",
    "emoji",
    "fangsong",
];

/// `text` as a CSS string, which it can never close
fn push_css_string(out: &mut String, text: &str) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' | '\\' => {
                out.push('\\');
                out.push(c);
            }
            '\0' => out.push('\u{fffd}'),
            c if c.is_control() => {
                let _ = write!(out, "\\{:x} ", u32::from(c));
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

/// `<font face>` as a `font-family` list: each comma-separated name a CSS string (a quoted name
/// unquoted first) and the generic families keywords, so the attribute text can never close the
/// declaration
fn font_face_families(input: &str) -> Option<String> {
    let mut out = String::new();
    for name in input.split(',') {
        let mut name = name.trim_matches(is_html_space);
        for quote in ['"', '\''] {
            if name.len() >= 2 && name.starts_with(quote) && name.ends_with(quote) {
                name = &name[1..name.len() - 1];
            }
        }
        if name.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push(',');
        }
        let lower = name.to_ascii_lowercase();
        if GENERIC_FAMILIES.contains(&lower.as_str()) {
            out.push_str(&lower);
            continue;
        }
        push_css_string(&mut out, name);
    }
    (!out.is_empty()).then_some(out)
}

/// What acss gets for an element below every author rule: an HTML element's presentational hints
/// as declaration text (`Engine::set_hints`), or an SVG element's presentation attributes as
/// (property, attribute text) pairs that acss parses the SVG way (`Engine::set_presentation_attributes`)
#[derive(PartialEq)]
pub(crate) enum Hints {
    Html(String),
    Svg(Vec<(&'static str, String)>),
}

impl Hints {
    pub(crate) fn is_empty(&self) -> bool {
        match self {
            Hints::Html(text) => text.is_empty(),
            Hints::Svg(attributes) => attributes.is_empty(),
        }
    }
}

/// The hints of `element`; `table` is the table a `<td>` / `<th>` is a cell of (its `cellpadding`
/// maps to the cell's padding), `source` the `<source>` whose `width` and `height` an `<img>` takes
/// instead of its own
pub(crate) fn presentational_hints(
    element: &ElementData,
    table: Option<&ElementData>,
    source: Option<&ElementData>,
) -> Hints {
    if element.name.ns == ns!(svg) {
        Hints::Svg(svg_presentation_attributes(element))
    } else if element.name.ns == ns!(mathml) {
        Hints::Html(math_hints(element))
    } else {
        Hints::Html(html_hints(element, table, source))
    }
}

/// acrender: what the attributes of the MathML element `element` say of its style (MathML Core §2.1.3)
fn math_hints(element: &ElementData) -> String {
    let mut out = String::new();
    let tag = &*element.name.local;
    let attribute = |name: &str| {
        let mut attrs = element.attrs().iter();
        let attr = attrs.find(|a| a.name.ns == ns!() && &*a.name.local == name)?;
        Some(attr.value.trim_matches(is_html_space))
    };
    for attr in element.attrs() {
        if attr.name.ns != ns!() {
            continue;
        }
        let value = attr.value.trim_matches(is_html_space);
        let flag = value.to_ascii_lowercase();
        match &*attr.name.local {
            "mathcolor" if is_one_value(value) => {
                let _ = write!(out, "color:{value};");
            }
            "mathbackground" if is_one_value(value) => {
                let _ = write!(out, "background-color:{value};");
            }
            "mathsize" if is_math_length(value) || is_math_percentage(value) => {
                let _ = write!(out, "font-size:{value};");
            }
            "dir" if matches!(&*flag, "ltr" | "rtl") => {
                let _ = write!(out, "direction:{flag};");
            }
            "displaystyle" if flag == "true" => out.push_str("math-style:normal;"),
            "displaystyle" if flag == "false" => out.push_str("math-style:compact;"),
            "scriptlevel" => {
                let digits = value.strip_prefix(['+', '-']).unwrap_or(value);
                if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                    continue;
                }
                let _ = match digits.len() == value.len() {
                    true => write!(out, "math-depth:{value};"),
                    false => write!(out, "math-depth:add({value});"),
                };
            }
            "mathvariant" if tag == "mi" && flag == "normal" => {
                out.push_str("text-transform:none;");
            }
            "width" if matches!(tag, "mspace" | "mpadded") && is_math_length(value) => {
                let _ = write!(out, "width:{value};");
            }
            _ => {}
        }
    }
    if tag == "mspace" {
        let length = |name| attribute(name).filter(|value| is_math_length(value));
        match (length("height"), length("depth")) {
            (Some(height), Some(depth)) => {
                let _ = write!(out, "height:calc({height} + {depth});");
            }
            (Some(one), None) | (None, Some(one)) => {
                let _ = write!(out, "height:{one};");
            }
            (None, None) => {}
        }
    }
    out
}

/// Whether `value` stays one value in a declaration
fn is_one_value(value: &str) -> bool {
    !value.is_empty() && !value.contains([';', '{', '}', '!', '\\', '/', '"', '\''])
}

/// Whether `value` is a `<length>` with a unit, or zero
fn is_math_length(value: &str) -> bool {
    let number = value.strip_prefix(['+', '-']).unwrap_or(value);
    let unit = number.trim_start_matches(|c: char| c.is_ascii_digit() || c == '.');
    let digits = &number[..number.len() - unit.len()];
    let is_number = digits.parse::<f32>().is_ok() && !digits.ends_with('.');
    let is_unit = !unit.is_empty() && unit.bytes().all(|b| b.is_ascii_alphabetic());
    is_number && (is_unit || unit.is_empty() && digits.parse() == Ok(0.0))
}

fn is_math_percentage(value: &str) -> bool {
    value.strip_suffix('%').is_some_and(|number| {
        number.parse::<f32>().is_ok_and(f32::is_finite)
            && number
                .bytes()
                .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'+' | b'-'))
            && !number.ends_with('.')
    })
}

/// acrender: the presentation attributes of SVG element `element`
fn svg_presentation_attributes(element: &ElementData) -> Vec<(&'static str, String)> {
    let own = svg_geometry_attributes(&element.name.local);
    let named = |attr: &str| {
        let shared = SVG_PRESENTATION.iter().copied().find(|name| *name == attr);
        shared.or_else(|| {
            let mut own = own.iter();
            own.find(|(_, name)| *name == attr).map(|(css, _)| *css)
        })
    };
    let animated = element.animated.as_deref().unwrap_or_default();
    let is_animated = |name: &markup5ever::LocalName| animated.iter().any(|(n, _)| n == name);
    let attrs = element.attrs().iter();
    let attrs = attrs.filter(|a| a.name.ns == ns!() && !is_animated(&a.name.local));
    let shown = animated
        .iter()
        .filter_map(|(name, value)| Some((named(name)?, value.clone())));
    let mut out: Vec<_> = attrs
        .filter_map(|a| Some((named(&a.name.local)?, a.value.to_string())))
        .chain(shown)
        .collect();
    out.extend(svg_space_attribute(element));
    out
}

/// What `xml:space` on an SVG element stands for (SVG 2 §6.6)
fn svg_space_attribute(element: &ElementData) -> Option<(&'static str, String)> {
    let attr = element.attrs().iter().find(|attr| {
        (attr.name.ns == ns!(xml) && &*attr.name.local == "space")
            || (attr.name.ns == ns!() && &*attr.name.local == "xml:space")
    })?;
    let value = match attr.value.as_str() {
        "preserve" => "preserve-spaces",
        _ => "collapse",
    };
    Some(("white-space-collapse", value.to_string()))
}

/// Whether `tag` is a part of a table that `align` and `valign` line up what is in
fn is_table_part(tag: &str) -> bool {
    matches!(
        tag,
        "thead" | "tbody" | "tfoot" | "tr" | "td" | "th" | "col" | "colgroup"
    )
}

/// Whether `align` says something of its own of the elements `tag`, or nothing
fn is_box_with_own_align(tag: &str) -> bool {
    matches!(
        tag,
        "table"
            | "caption"
            | "hr"
            | "img"
            | "embed"
            | "iframe"
            | "object"
            | "marquee"
            | "input"
            | "textarea"
            | "select"
            | "button"
    )
}

/// The colour, the thickness and the filling of an `<hr>`
/// (<https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2>), as Chrome 159 has it:
/// a colour that is none makes the line solid too
fn hr_hints(element: &ElementData, out: &mut String) {
    let color = element.attr(local_name!("color"));
    if color.is_some() || element.attr(local_name!("noshade")).is_some() {
        out.push_str("border-style:solid;");
    }
    let color = match color {
        Some(written) => parse_legacy_color(written),
        None => element
            .attr(local_name!("noshade"))
            .map(|_| "#808080".to_owned()),
    };
    if let Some(color) = color {
        let _ = write!(out, "border-color:{color};background-color:{color};");
    }
    if let Some(size) = element.attr(local_name!("size")) {
        match parse_integer(size).unwrap_or(0) {
            ..=1 => out.push_str("border-bottom-width:0;"),
            size => {
                let _ = write!(out, "height:{}px;", size - 2);
            }
        }
    }
}

/// The colours that `<body link>` and `<body alink>` give links, as rules of the browser's own
pub(crate) fn link_rules(body: &ElementData) -> String {
    let mut out = String::new();
    for (name, selector) in [("link", "a[href]"), ("alink", "a[href]:active")] {
        let color = body
            .attr(LocalName::from(name))
            .and_then(parse_legacy_color);
        if let Some(color) = color {
            let _ = write!(out, "{selector} {{ color: {color} }}");
        }
    }
    out
}

/// The presentational hints of HTML element `element`, a cell of `table` if that is given, with the
/// `width` and `height` of `source` if that is
fn html_hints(
    element: &ElementData,
    table: Option<&ElementData>,
    source: Option<&ElementData>,
) -> String {
    let mut out = String::new();
    let tag = &*element.name.local;

    if element.name.ns != ns!(html) {
        return out;
    }

    let is_image_input = tag == "input"
        && element
            .attr(local_name!("type"))
            .is_some_and(|t| t.eq_ignore_ascii_case("image"));
    let is_embedded = matches!(
        tag,
        "iframe" | "embed" | "video" | "object" | "img" | "marquee"
    ) || is_image_input;

    let sides = source.unwrap_or(element);
    if let Some(source) = source {
        for name in [local_name!("width"), local_name!("height")] {
            if let Some(size) = source
                .attr(name.clone())
                .and_then(|v| parse_dimension(v, false))
            {
                let _ = write!(out, "{name}:{};", size.css());
            }
        }
    }
    // https://html.spec.whatwg.org/multipage/rendering.html#attributes-for-embedded-content-and-images:
    // the ratio a picture has room kept in before it is here
    if matches!(tag, "img" | "video" | "canvas") || is_image_input {
        let side = |name| match tag {
            // (it has so many pixels)
            "canvas" => parse_non_negative_integer(sides.attr(name)?).map(f64::from),
            _ => match parse_dimension(sides.attr(name)?, false)? {
                Dimension::Px(px) => Some(px),
                Dimension::Percent(_) => None,
            },
        };
        if let Some((width, height)) = side(local_name!("width")).zip(side(local_name!("height"))) {
            let _ = write!(out, "aspect-ratio:auto {width}/{height};");
        }
    }

    for attr in element.attrs() {
        if attr.name.ns != ns!() {
            continue;
        }
        let name = &*attr.name.local;
        let value = attr.value.as_str();
        match name {
            // https://html.spec.whatwg.org/multipage/rendering.html#alignment: these elements move
            // the blocks in them too
            "align" if is_table_part(tag) || matches!(tag, "div" | "p") => {
                let keyword = match value.to_ascii_lowercase().as_str() {
                    "left" => "-webkit-left",
                    "right" => "-webkit-right",
                    "center" | "middle" => "-webkit-center",
                    "absmiddle" if is_table_part(tag) => "center",
                    "justify" => "justify",
                    _ => continue,
                };
                let _ = write!(out, "text-align:{keyword};");
            }
            // as Chrome maps it (the spec's `bottom` is not its)
            "align" if is_image_input || matches!(tag, "embed" | "iframe" | "img" | "object") => {
                let (float, align) = match value.to_ascii_lowercase().as_str() {
                    "left" => ("float:left;", "top"),
                    "right" => ("float:right;", "top"),
                    "top" => ("", "top"),
                    "middle" | "center" => ("", "-webkit-baseline-middle"),
                    "absmiddle" | "abscenter" => ("", "middle"),
                    "bottom" => ("", "baseline"),
                    "absbottom" => ("", "bottom"),
                    "texttop" => ("", "text-top"),
                    _ => continue,
                };
                let _ = write!(out, "{float}vertical-align:{align};");
            }
            // https://html.spec.whatwg.org/multipage/rendering.html#the-hr-element-2
            "align" if tag == "hr" => {
                let (left, right) = match value.to_ascii_lowercase().as_str() {
                    "left" => ("0", "auto"),
                    "right" => ("auto", "0"),
                    "center" => ("auto", "auto"),
                    _ => continue,
                };
                let _ = write!(out, "margin-left:{left};margin-right:{right};");
            }
            // of a `<legend>` it is where the box is; any other element (but a table, a caption
            // and a form control) takes it as Chrome does
            "align" if tag == "legend" => {
                let value = value.to_ascii_lowercase();
                if matches!(value.as_str(), "left" | "right" | "center") {
                    let _ = write!(out, "justify-self:{value};");
                }
            }
            "align" if !is_box_with_own_align(tag) => {
                let keyword = match value.to_ascii_lowercase().as_str() {
                    "left" => "left",
                    "right" => "right",
                    "center" => "center",
                    "middle" => "center",
                    "justify" => "justify",
                    _ => continue,
                };
                let _ = write!(out, "text-align:{keyword};");
            }
            "valign" if is_table_part(tag) || matches!(tag, "table" | "img") => {
                let value = value.to_ascii_lowercase();
                if matches!(value.as_str(), "top" | "middle" | "bottom" | "baseline") {
                    let _ = write!(out, "vertical-align:{value};");
                }
            }
            "width" | "height" if source.is_none() => {
                let width = name == "width";
                let maps = if width {
                    is_embedded
                        || matches!(
                            tag,
                            "table" | "col" | "colgroup" | "tr" | "td" | "th" | "hr"
                        )
                } else {
                    is_embedded
                        || matches!(
                            tag,
                            "table" | "thead" | "tbody" | "tfoot" | "tr" | "td" | "th"
                        )
                };
                let ignoring_zero = matches!(tag, "td" | "th") || (width && tag == "table");
                if maps && let Some(size) = parse_dimension(value, ignoring_zero) {
                    let _ = write!(out, "{name}:{};", size.css());
                }
            }
            "hspace" | "vspace"
                if matches!(tag, "embed" | "img" | "object" | "marquee" | "input") =>
            {
                if let Some(size) = parse_dimension(value, false) {
                    let size = size.css();
                    if name == "hspace" {
                        let _ = write!(out, "margin-left:{size};margin-right:{size};");
                    } else {
                        let _ = write!(out, "margin-top:{size};margin-bottom:{size};");
                    }
                }
            }
            // https://html.spec.whatwg.org/multipage/rendering.html#tables-2: the widths only; the
            // outset / inset styles come from the UA sheet's :-moz-table-border-nonzero rules, which
            // the frame and rules attributes override there
            "border" if tag == "table" => {
                let px = parse_non_negative_integer(value).unwrap_or(1);
                let _ = write!(out, "border-width:{px}px;");
            }
            "cellspacing" if tag == "table" => {
                if let Some(Dimension::Px(px)) = parse_dimension(value, false) {
                    let _ = write!(out, "border-spacing:{}px;", px.trunc());
                }
            }
            "bordercolor" if matches!(tag, "table" | "frameset") => {
                if let Some(color) = parse_legacy_color(value) {
                    let _ = write!(out, "border-color:{color};");
                }
            }
            // width alone would compute back to zero against border-style: none
            "border" if matches!(tag, "img" | "object") || is_image_input => {
                let px = parse_non_negative_integer(value).unwrap_or(0);
                let _ = write!(out, "border-width:{px}px;border-style:solid;");
            }
            "frameborder" if tag == "iframe" => {
                if parse_integer(value).unwrap_or(0) == 0 {
                    out.push_str("border-width:0;");
                }
            }
            // no rightmargin / bottommargin: the spec has none and browsers ignore them
            // (those named for a side are of that and the opposite one, and give way to the others)
            "marginwidth" | "marginheight" | "leftmargin" | "topmargin" if tag == "body" => {
                let is_valid = |attr| {
                    let value = element.attr(LocalName::from(attr));
                    value.and_then(parse_non_negative_integer).is_some()
                };
                let (sides, over) = match name {
                    "marginwidth" => (["left", "right"], None),
                    "marginheight" => (["top", "bottom"], None),
                    "leftmargin" => (["left", "right"], Some("marginwidth")),
                    _ => (["top", "bottom"], Some("marginheight")),
                };
                if let Some(px) = parse_non_negative_integer(value)
                    && !over.is_some_and(is_valid)
                {
                    for side in sides {
                        let _ = write!(out, "margin-{side}:{px}px;");
                    }
                }
            }
            // https://html.spec.whatwg.org/multipage/rendering.html#phrasing-content-3
            "color" if tag == "font" => {
                if let Some(color) = parse_legacy_color(value) {
                    let _ = write!(out, "color:{color};");
                }
            }
            "face" if tag == "font" => {
                if let Some(families) = font_face_families(value) {
                    let _ = write!(out, "font-family:{families};");
                }
            }
            "size" if tag == "font" => {
                if let Some(size) = parse_legacy_font_size(value) {
                    let _ = write!(out, "font-size:{size};");
                }
            }
            "text" if tag == "body" => {
                if let Some(color) = parse_legacy_color(value) {
                    let _ = write!(out, "color:{color};");
                }
            }
            "background" if is_table_part(tag) || matches!(tag, "body" | "table") => {
                let url = value.trim_matches(is_html_space);
                if !url.is_empty() {
                    out.push_str("background-image:url(");
                    push_css_string(&mut out, url);
                    out.push_str(");");
                }
            }
            "wrap" if tag == "pre" => out.push_str("white-space:pre-wrap;"),
            // the host of the editing lets a word go on in the next line rather than out of the box
            "contenteditable" => match value.to_ascii_lowercase().as_str() {
                "" | "true" => out.push_str("overflow-wrap:break-word;"),
                "plaintext-only" => {
                    out.push_str("overflow-wrap:break-word;white-space-collapse:preserve;");
                }
                _ => {}
            },
            "draggable" => match value.to_ascii_lowercase().as_str() {
                "true" => out.push_str("-webkit-user-drag:element;user-select:none;"),
                "false" => out.push_str("-webkit-user-drag:none;"),
                _ => {}
            },
            "bgcolor" if is_table_part(tag) || matches!(tag, "body" | "table" | "marquee") => {
                if let Some(color) = parse_legacy_color(value) {
                    let _ = write!(out, "background-color:{color};");
                }
            }
            // https://html.spec.whatwg.org/multipage/rendering.html#hidden-elements
            "hidden" if tag == "embed" => out.push_str("width:0;height:0;"),
            "hidden" if value.eq_ignore_ascii_case("until-found") => {
                out.push_str("content-visibility:hidden;")
            }
            "hidden" => out.push_str("display:none;"),
            "clear" if tag == "br" => {
                let sides = match value.to_ascii_lowercase().as_str() {
                    "left" => Some("left"),
                    "right" => Some("right"),
                    "all" | "both" => Some("both"),
                    _ => None,
                };
                if let Some(sides) = sides {
                    let _ = write!(out, "clear:{sides};");
                }
            }
            "type" => {
                if let Some(style) = list_type(tag, value) {
                    let _ = write!(out, "list-style-type:{style};");
                }
            }
            _ => {}
        }
    }

    match tag {
        "td" | "th" => {
            let padding = table
                .and_then(|t| t.attr(local_name!("cellpadding")))
                .filter(|written| !written.is_empty())
                .map(|written| parse_non_negative_integer(written).unwrap_or(0));
            if let Some(px) = padding {
                let _ = write!(out, "padding:{px}px;");
            }
        }
        "hr" => hr_hints(element, &mut out),
        "li" => {
            if let Some(value) = element.attr(local_name!("value")).and_then(parse_integer) {
                let _ = write!(out, "counter-set:list-item {value};");
            }
        }
        "ol" => {
            let start = element.attr(local_name!("start")).and_then(parse_integer);
            let reversed = element.attr(local_name!("reversed")).is_some();
            match (reversed, start) {
                (true, Some(start)) => {
                    let _ = write!(
                        out,
                        "counter-reset:reversed(list-item) {};",
                        i64::from(start) + 1
                    );
                }
                (true, None) => out.push_str("counter-reset:reversed(list-item);"),
                (false, Some(start)) => {
                    let _ = write!(out, "counter-reset:list-item {};", i64::from(start) - 1);
                }
                (false, None) => {}
            }
        }
        _ => {}
    }
    out
}

/// acrender: what `type` says of the markers of a list or an item
/// (<https://html.spec.whatwg.org/multipage/rendering.html#lists>)
fn list_type(tag: &str, value: &str) -> Option<&'static str> {
    let of_ordered = || {
        Some(match value {
            "1" => "decimal",
            "a" => "lower-alpha",
            "A" => "upper-alpha",
            "i" => "lower-roman",
            "I" => "upper-roman",
            _ => return None,
        })
    };
    let of_unordered = || {
        let names = ["none", "disc", "circle", "square"];
        (names.into_iter()).find(|name| value.eq_ignore_ascii_case(name))
    };
    match tag {
        "ol" => of_ordered(),
        "ul" => of_unordered(),
        "li" => of_ordered().or_else(of_unordered),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dimensions_follow_the_html_rules() {
        assert!(matches!(parse_dimension("  100", false), Some(Dimension::Px(v)) if v == 100.0));
        assert!(matches!(parse_dimension("50%", false), Some(Dimension::Percent(v)) if v == 50.0));
        assert!(matches!(parse_dimension("12.5px", false), Some(Dimension::Px(v)) if v == 12.5));
        assert!(matches!(parse_dimension("10xyz", false), Some(Dimension::Px(v)) if v == 10.0));
        assert!(parse_dimension("0", true).is_none());
        assert!(parse_dimension("-5", false).is_none());
        assert!(parse_dimension("abc", false).is_none());
    }

    #[test]
    fn html_integers_parse_like_the_spec() {
        let p = parse_integer;
        assert_eq!(p("10"), Some(10));
        assert_eq!(p("  10xyz"), Some(10));
        assert_eq!(p("10e10"), Some(10));
        assert_eq!(p("-3"), Some(-3));
        assert_eq!(p("+7"), Some(7));
        assert_eq!(p("x10"), None);
        assert_eq!(p(""), None);
        assert_eq!(p("-"), None);
        assert_eq!(p("99999999999"), None);
        let n = parse_non_negative_integer;
        assert_eq!(n("7px"), Some(7));
        assert_eq!(n("-0"), Some(0));
        assert_eq!(n("+3"), Some(3));
        assert_eq!(n("-1"), None);
        assert_eq!(n("abc"), None);
    }

    #[test]
    fn legacy_font_sizes_follow_the_html_rules() {
        assert_eq!(parse_legacy_font_size("5"), Some("x-large"));
        assert_eq!(parse_legacy_font_size("  +2"), Some("x-large"));
        assert_eq!(parse_legacy_font_size("-1"), Some("small"));
        assert_eq!(parse_legacy_font_size("-9"), Some("x-small"));
        assert_eq!(parse_legacy_font_size("10"), Some("xxx-large"));
        assert_eq!(parse_legacy_font_size("0"), Some("x-small"));
        assert_eq!(parse_legacy_font_size("2.6"), Some("small"));
        assert_eq!(
            parse_legacy_font_size("99999999999999999999"),
            Some("xxx-large")
        );
        assert_eq!(parse_legacy_font_size("abc"), None);
        assert_eq!(parse_legacy_font_size("+"), None);
        assert_eq!(parse_legacy_font_size(""), None);
    }

    #[test]
    fn font_faces_become_quoted_families() {
        assert_eq!(font_face_families("Arial").as_deref(), Some("\"Arial\""));
        assert_eq!(
            font_face_families(" Times New Roman , SERIF,,").as_deref(),
            Some("\"Times New Roman\",serif")
        );
        assert_eq!(
            font_face_families("'Courier'").as_deref(),
            Some("\"Courier\"")
        );
        assert_eq!(
            font_face_families("a\";b\\").as_deref(),
            Some("\"a\\\";b\\\\\"")
        );
        assert_eq!(font_face_families(" , ").as_deref(), None);
    }

    #[test]
    fn legacy_colors_follow_the_html_rules() {
        assert_eq!(parse_legacy_color("red").as_deref(), Some("#ff0000"));
        assert_eq!(parse_legacy_color("#abc").as_deref(), Some("#aabbcc"));
        assert_eq!(parse_legacy_color("#123456").as_deref(), Some("#123456"));
        assert_eq!(
            parse_legacy_color("chucknorris").as_deref(),
            Some("#c00000")
        );
        assert_eq!(parse_legacy_color("transparent"), None);
        assert_eq!(parse_legacy_color(""), None);
        assert_eq!(parse_legacy_color("fff").as_deref(), Some("#0f0f0f"));
    }
}
