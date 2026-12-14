//! Serialization of nodes to HTML, and of inline `<svg>` subtrees to SVG source for usvg.

use html_escape::{encode_quoted_attribute_to_string, encode_text_to_string};
use markup5ever::{QualName, ns};

use super::{Node, NodeData};

#[derive(Clone, Copy)]
enum OutputStyle {
    Normal,
    Pretty,
}

#[derive(Clone, Copy)]
struct SerializeOpts {
    style: OutputStyle,
    /// Replace `currentColor` in attribute values with the element's computed `color`
    resolve_current_color: bool,
    /// Declare the `xlink` prefix on the root element so that the output is well-formed XML
    declare_xlink_ns: bool,
}

impl SerializeOpts {
    const fn html(style: OutputStyle) -> Self {
        Self {
            style,
            resolve_current_color: false,
            declare_xlink_ns: false,
        }
    }
}

const XLINK_NS: &str = "http://www.w3.org/1999/xlink";

/// Writes an attribute's serialized name, per the HTML fragment serialization algorithm
fn write_attr_name(name: &QualName, writer: &mut String) {
    match name.ns {
        ns!() | ns!(html) => {}
        ns!(xml) => writer.push_str("xml:"),
        ns!(xmlns) if name.local.as_str() == "xmlns" => {}
        ns!(xmlns) => writer.push_str("xmlns:"),
        ns!(xlink) => writer.push_str("xlink:"),
        _ => {
            if let Some(prefix) = &name.prefix {
                writer.push_str(prefix);
                writer.push(':');
            }
        }
    }
    writer.push_str(&name.local);
}

fn is_xlink_ns_decl(name: &QualName) -> bool {
    (name.ns == ns!(xmlns) && name.local.as_str() == "xlink")
        || name.local.as_str() == "xmlns:xlink"
}

impl Node {
    /// Renders the HTML of this node and all its children as a `String` without extra whitespace.
    ///
    /// Example output:
    ///
    /// ```text
    /// <html><head /><body><main id="main"><div class="arbitrary-class" /></main></body></html>
    /// ```
    pub fn outer_html(&self) -> String {
        let mut output = String::new();
        self.write_outer_html(&mut output);
        output
    }

    /// Renders the HTML of this node and all its children as a `String` with whitespace for human
    /// readability.
    ///
    /// Example output:
    ///
    /// ```text
    /// <html>
    ///   <head />
    ///   <body>
    ///     <main id="main">
    ///       <div class="arbitrary-class" />
    ///     </main>
    ///   </body>
    /// </html>
    /// ```
    pub fn outer_html_pretty(&self) -> String {
        let mut output = String::new();
        self.write_outer_html_pretty(&mut output);
        output
    }

    pub fn write_outer_html(&self, writer: &mut String) {
        self.write_outer_html_in_style(writer, SerializeOpts::html(OutputStyle::Normal), 0);
    }

    pub fn write_outer_html_pretty(&self, writer: &mut String) {
        self.write_outer_html_in_style(writer, SerializeOpts::html(OutputStyle::Pretty), 0);
    }

    /// Serializes this `<svg>` subtree as a standalone SVG document for usvg, with
    /// `currentColor` resolved against each element's computed `color`.
    ///
    /// acrender: page CSS for the SVG's children (`.icon .stroke { fill: none; stroke: currentColor }`)
    /// and inline `style="font: 700 30px var(--mono)"` used to be lost (usvg sees neither the page's
    /// stylesheets nor `var()`): icons came out as black blocks and `<text>` disappeared. Each
    /// element's computed SVG paint and font properties are now written into the serialized `style`
    /// (replacing the authored one, which acss has already folded in), and `display: none` children
    /// are left out. A property equal to the parent's is inherited (or comes from a presentation
    /// attribute, which usvg reads too) and is not written; the root writes every property it has no
    /// attribute for.
    #[cfg(feature = "svg")]
    pub(crate) fn svg_source(&self) -> String {
        let mut output = String::new();
        self.write_svg(&mut output, true, self.svg_viewport());
        output
    }

    /// user units of a root `<svg>`: its viewBox, else its laid-out size (for percentages in CSS geometry)
    #[cfg(feature = "svg")]
    pub(crate) fn svg_viewport(&self) -> (f32, f32) {
        self.element_data()
            .and_then(|e| {
                e.attrs()
                    .iter()
                    .find(|a| &*a.name.local == "viewBox")
                    .map(|a| a.value.clone())
            })
            .and_then(|v| {
                let n: Vec<f32> = v
                    .split(|c: char| c == ',' || c.is_whitespace())
                    .filter(|s| !s.is_empty())
                    .filter_map(|s| s.parse().ok())
                    .collect();
                (n.len() == 4).then(|| (n[2], n[3]))
            })
            .unwrap_or((
                self.final_layout().size.width,
                self.final_layout().size.height,
            ))
    }

    /// acrender: SVG2 geometry given in CSS (`.dash rect { width: calc(100% - 3px) }`) is invisible to usvg,
    /// which only reads attributes: the computed values, resolved against the SVG viewport, in user units.
    /// Only properties CSS actually set (not their initial values) are returned.
    #[cfg(feature = "svg")]
    fn svg_geometry(
        &self,
        tag: &str,
        style: &acss::ComputedStyle,
        viewport: (f32, f32),
    ) -> Vec<(&'static str, f32)> {
        use acss::values::calc::ComputedLp;
        use acss::values::length::SizeOf;
        use acss::values::svg::RadiusOf;
        let (w, h) = viewport;
        let diagonal = ((w * w + h * h) / 2.0).sqrt();
        let lp = |v: &ComputedLp, basis: f32| v.resolve(basis);
        let zero =
            |v: &ComputedLp| matches!(v, ComputedLp::Px(n) | ComputedLp::Percent(n) if *n == 0.0);
        let svg = &style.groups;
        let mut out = Vec::new();
        let mut put = |name: &'static str, value: f32, initial: bool| {
            if !initial {
                out.push((name, value));
            }
        };
        let auto = |v: &RadiusOf<ComputedLp>, basis: f32| match v {
            RadiusOf::Length(v) => Some(lp(v, basis)),
            RadiusOf::Auto => None,
        };
        let size = |v: &SizeOf<ComputedLp>, basis: f32| match v {
            SizeOf::Lp(v) => Some(lp(v, basis)),
            _ => None,
        };
        match tag {
            "circle" | "ellipse" => {
                put("cx", lp(svg.cx(), w), zero(svg.cx()));
                put("cy", lp(svg.cy(), h), zero(svg.cy()));
                if tag == "circle" {
                    put("r", lp(svg.r(), diagonal), zero(svg.r()));
                }
            }
            "rect" | "image" | "foreignObject" | "use" => {
                put("x", lp(svg.x(), w), zero(svg.x()));
                put("y", lp(svg.y(), h), zero(svg.y()));
                if let Some(v) = size(svg.width(), w) {
                    put("width", v, false);
                }
                if let Some(v) = size(svg.height(), h) {
                    put("height", v, false);
                }
            }
            _ => {}
        }
        if matches!(tag, "rect" | "ellipse") {
            if let Some(v) = auto(svg.rx(), w) {
                put("rx", v, false);
            }
            if let Some(v) = auto(svg.ry(), h) {
                put("ry", v, false);
            }
        }
        out
    }

    /// acrender: one SVG element as `svg_source` writes it: its attributes (currentColor resolved), the geometry CSS
    /// gives it, and the `style` declarations (computed values not inherited unchanged from the parent).
    /// `None` when it is left out (no style, display: none, a shape with zero size). The simple-SVG builder
    /// (simple_svg.rs) reads the same pairs straight from here instead of parsing the text.
    #[cfg(feature = "svg")]
    pub(crate) fn svg_element(&self, root: bool, viewport: (f32, f32)) -> Option<SvgElement<'_>> {
        use acss::ComputedStyle;
        // acrender: (name, the computed value as CSS, whether two styles have the same computed value): the
        // values are compared as values and only the ones written get formatted (animated icons rebuild
        // every frame; formatting all of them twice was most of the build)
        type Prop = (
            &'static str,
            fn(&ComputedStyle) -> String,
            fn(&ComputedStyle, &ComputedStyle) -> bool,
        );
        macro_rules! props {
            ($($name:literal => $field:ident),* $(,)?) => { [$((
                $name,
                (|s: &ComputedStyle| s.value($name).unwrap_or_default()) as fn(&ComputedStyle) -> String,
                (|a: &ComputedStyle, b: &ComputedStyle| a.groups.$field() == b.groups.$field()) as fn(&ComputedStyle, &ComputedStyle) -> bool,
            )),*] };
        }
        const COUNT: usize = 19;
        let mut props: [Prop; COUNT] = props! {
            "fill" => fill, "fill-opacity" => fill_opacity, "fill-rule" => fill_rule,
            "stroke" => stroke, "stroke-width" => stroke_width, "stroke-opacity" => stroke_opacity,
            "stroke-linecap" => stroke_linecap, "stroke-linejoin" => stroke_linejoin,
            "stroke-miterlimit" => stroke_miterlimit, "stroke-dasharray" => stroke_dasharray,
            "stroke-dashoffset" => stroke_dashoffset, "opacity" => opacity, "visibility" => visibility,
            "color" => color, "font-family" => font_family, "font-size" => font_size,
            "font-weight" => font_weight, "font-style" => font_style, "mask-type" => mask_type,
        };
        // acrender: colors as sRGB rgb() / rgba(): usvg reads no oklch(), lab(), color-mix() ... (Tailwind 4's palette)
        for prop in props.iter_mut() {
            prop.1 = match prop.0 {
                "color" => |s: &ComputedStyle| srgb_css(s.groups.color()),
                "fill" => |s: &ComputedStyle| svg_paint_css(s.groups.fill(), s),
                "stroke" => |s: &ComputedStyle| svg_paint_css(s.groups.stroke(), s),
                _ => continue,
            };
        }
        let NodeData::Element(e) = &self.data else {
            return None;
        };
        let style = self.style()?;
        if style.is_display_none() {
            return None;
        }
        let parent = self.parent.and_then(|p| self.tree()[p].style());
        // usvg only knows `currentColor`; CSS writes `currentcolor` (formatted only when a value uses it)
        let color = std::cell::OnceCell::new();
        let resolve = |v: &str| match v.contains("urrent")
            && (v.contains("currentColor") || v.contains("currentcolor"))
        {
            true => {
                let color = color.get_or_init(|| srgb_css(style.groups.color()));
                v.replace("currentColor", color)
                    .replace("currentcolor", color)
            }
            false => v.to_owned(),
        };
        let tag = &*e.name.local;
        let geometry: Vec<(&str, f32)> = self
            .svg_geometry(tag, style, viewport)
            .into_iter()
            .filter(|(name, _)| !e.attrs().iter().any(|a| &*a.name.local == *name))
            .collect();
        // a shape with zero size draws nothing: leave it out instead of letting usvg warn about it
        // (a hidden highlight circle with no r yet, an empty bar)
        let number = |name: &str| {
            geometry
                .iter()
                .find(|(n, _)| *n == name)
                .map(|(_, v)| Some(*v))
                .unwrap_or_else(|| {
                    let a = e.attrs().iter().find(|a| &*a.name.local == name)?;
                    a.value
                        .trim()
                        .trim_end_matches("px")
                        .parse::<f32>()
                        .ok()
                        .or(Some(f32::NAN))
                })
        };
        let empty = |name: &str| number(name).is_none_or(|v| v == 0.0);
        if (tag == "circle" && empty("r")) || (tag == "rect" && (empty("width") || empty("height")))
        {
            return None;
        }
        // acrender: a CSS transform (a class, an animation) wins over the `transform` attribute, as in
        // browsers; usvg only reads the attribute, so the computed one is written in its place. The root's
        // transform is its box's and is painted with the box
        let css_transform = (!root)
            .then(|| {
                let (w, h) = viewport;
                crate::acss_to_kurbo::resolve_2d_transform(style, w, h)
            })
            .flatten();
        let mut attrs = Vec::new();
        for attr in e.attrs().iter().filter(|a| {
            &*a.name.local != "style"
                && &*a.name.local != "xmlns"
                && !(css_transform.is_some() && &*a.name.local == "transform")
        }) {
            let mut name = String::new();
            write_attr_name(&attr.name, &mut name);
            // acrender: usvg refuses a root of no width or height
            let empty_side =
                root && matches!(name.as_str(), "width" | "height") && number(&name) == Some(0.0);
            let value = if empty_side {
                "1".to_owned()
            } else {
                resolve(&attr.value)
            };
            attrs.push((name, value));
        }
        for (name, value) in &geometry {
            attrs.push(((*name).to_owned(), format!("{value}")));
        }
        if let Some(t) = css_transform {
            let [a, b, c, d, e, f] = t.as_coeffs();
            attrs.push((
                "transform".to_owned(),
                format!("matrix({a} {b} {c} {d} {e} {f})"),
            ));
        }
        let has_attr = |name: &str| e.attrs().iter().any(|a| &*a.name.local == name);
        let mut css = Vec::new();
        for (name, value, same) in props {
            let inherited = parent.as_ref().is_some_and(|p| same(p, &style));
            if !inherited || (root && !has_attr(name)) {
                css.push((name, resolve(&value(&style))));
            }
        }
        Some(SvgElement {
            tag,
            xlink_declared: e.attrs().iter().any(|a| is_xlink_ns_decl(&a.name)),
            attrs,
            css,
        })
    }

    #[cfg(feature = "svg")]
    pub(crate) fn write_svg(&self, out: &mut String, root: bool, viewport: (f32, f32)) {
        self.write_svg_grouped(out, root, viewport, SvgMark::None);
    }

    /// acrender: `write_svg` with the element `mark` wrapped in `<g id="{SVG_BOX_ID}">`, whose box usvg then gives
    /// (see BaseDocument::svg_box)
    #[cfg(feature = "svg")]
    pub(crate) fn write_svg_marked(
        &self,
        out: &mut String,
        root: bool,
        viewport: (f32, f32),
        mark: Option<crate::traits::node_id::NodeId>,
    ) {
        self.write_svg_grouped(
            out,
            root,
            viewport,
            mark.map_or(SvgMark::None, SvgMark::Box),
        );
    }

    // acrender
    #[cfg(feature = "svg")]
    pub(crate) fn write_svg_grouped(
        &self,
        out: &mut String,
        root: bool,
        viewport: (f32, f32),
        mark: SvgMark,
    ) {
        let group = match mark {
            _ if root => None,
            SvgMark::Box(id) if id == self.id => Some(String::from(SVG_BOX_ID)),
            SvgMark::Hits if self.svg_hit_target() => {
                Some(format!("{SVG_HIT_ID}{}", self.id.as_u64()))
            }
            _ => None,
        };
        if let Some(id) = &group {
            out.push_str("<g id=\"");
            out.push_str(id);
            out.push_str("\">");
        }
        self.write_svg_node(out, root, viewport, mark);
        if group.is_some() {
            out.push_str("</g>");
        }
    }

    // acrender
    #[cfg(feature = "svg")]
    fn svg_hit_target(&self) -> bool {
        const TARGETS: [&str; 13] = [
            "a", "circle", "ellipse", "g", "image", "line", "path", "polygon", "polyline", "rect",
            "svg", "text", "use",
        ];
        const RESOURCES: [&str; 9] = [
            "clipPath",
            "defs",
            "filter",
            "linearGradient",
            "marker",
            "mask",
            "pattern",
            "radialGradient",
            "symbol",
        ];
        fn in_svg(n: &Node) -> Option<&str> {
            n.element_data()
                .filter(|e| e.name.ns == ns!(svg))
                .map(|e| &*e.name.local)
        }
        if !in_svg(self).is_some_and(|tag| TARGETS.contains(&tag)) {
            return false;
        }
        let mut current = self.parent;
        while let Some(tag) = current.and_then(|p| in_svg(&self.tree()[p])) {
            if RESOURCES.contains(&tag) {
                return false;
            }
            current = current.and_then(|p| self.tree()[p].parent);
        }
        true
    }

    /// acrender: an SVG subtree as authored (attributes, no computed style), for one that was never styled (inside a
    /// `display: none` <svg>, like most sprite sheets); usvg reads the presentation attributes itself
    pub(crate) fn write_svg_raw(&self, out: &mut String) {
        match &self.data {
            NodeData::Text(t) => {
                encode_text_to_string(&t.content, out);
            }
            NodeData::Element(e) => {
                let tag = &*e.name.local;
                out.push('<');
                out.push_str(tag);
                for attr in e.attrs().iter() {
                    out.push(' ');
                    if attr.name.ns == ns!(xlink) {
                        out.push_str("xlink:");
                    }
                    out.push_str(&attr.name.local);
                    out.push_str("=\"");
                    encode_quoted_attribute_to_string(&attr.value, out);
                    out.push('"');
                }
                out.push('>');
                for &child in &self.children {
                    self.tree()[child].write_svg_raw(out);
                }
                out.push_str("</");
                out.push_str(tag);
                out.push('>');
            }
            _ => {}
        }
    }

    #[cfg(feature = "svg")]
    fn write_svg_node(&self, out: &mut String, root: bool, viewport: (f32, f32), mark: SvgMark) {
        match &self.data {
            NodeData::Text(t) => {
                encode_text_to_string(&t.content, out);
            }
            NodeData::Element(_) => {
                let Some(el) = self.svg_element(root, viewport) else {
                    return;
                };
                if el.tag == "foreignObject" {
                    return self.write_svg_foreign_object(out, &el);
                }
                out.push('<');
                out.push_str(el.tag);
                if root {
                    out.push_str(" xmlns=\"http://www.w3.org/2000/svg\"");
                    if !el.xlink_declared {
                        out.push_str(" xmlns:xlink=\"");
                        out.push_str(XLINK_NS);
                        out.push('"');
                    }
                }
                for (name, value) in &el.attrs {
                    out.push(' ');
                    out.push_str(name);
                    out.push_str("=\"");
                    encode_quoted_attribute_to_string(value, out);
                    out.push('"');
                }
                let css: String = el
                    .css
                    .iter()
                    .map(|(name, value)| format!("{name}:{value};"))
                    .collect();
                if !css.is_empty() {
                    out.push_str(" style=\"");
                    encode_quoted_attribute_to_string(&css, out);
                    out.push('"');
                }
                out.push('>');
                for &child in &self.children {
                    self.tree()[child].write_svg_grouped(out, false, viewport, mark);
                }
                out.push_str("</");
                out.push_str(el.tag);
                out.push('>');
            }
            _ => {}
        }
    }

    // acrender
    #[cfg(feature = "svg")]
    fn write_svg_foreign_object(&self, out: &mut String, el: &SvgElement) {
        let attr = |out: &mut String, name: &str, written: &[&str]| {
            let Some((_, value)) = el.attrs.iter().find(|(n, _)| n == name) else {
                return;
            };
            for written in written {
                out.push_str(&format!(" {written}=\""));
                encode_quoted_attribute_to_string(value, out);
                out.push('"');
            }
        };
        out.push_str(&format!(
            "<g id=\"{SVG_FOREIGN_ID}{}\" visibility=\"hidden\"",
            self.id.as_u64()
        ));
        attr(out, "transform", &["transform"]);
        out.push_str("><line");
        attr(out, "x", &["x1", "x2"]);
        attr(out, "y", &["y1", "y2"]);
        out.push_str("/><rect");
        for name in ["x", "y", "width", "height"] {
            attr(out, name, &[name]);
        }
        out.push_str("/></g>");
    }

    fn write_outer_html_in_style(&self, writer: &mut String, opts: SerializeOpts, nesting: usize) {
        const INDENT: &str = "  ";
        let style = opts.style;
        let has_children = !self.children.is_empty();
        let current_color = opts
            .resolve_current_color
            .then(|| self.style())
            .flatten()
            .map(|style| srgb_css(style.groups.color()));

        match &self.data {
            NodeData::Document(_) => {}
            NodeData::Comment { .. } => {}
            NodeData::AnonymousBlock(_) => {}
            // NodeData::Doctype { name, .. } => write!(s, "DOCTYPE {name}"),
            NodeData::Text(data) => {
                if matches!(style, OutputStyle::Pretty) {
                    for _ in 0..nesting {
                        writer.push_str(INDENT);
                    }
                }
                let in_raw_text_element = self
                    .parent
                    .and_then(|id| self.tree()[id].data.downcast_element())
                    .is_some_and(|el| {
                        // Documents are parsed with scripting disabled, so `<noscript>` is not raw text
                        el.name.ns == ns!(html)
                            && matches!(
                                el.name.local.as_ref(),
                                "style"
                                    | "script"
                                    | "xmp"
                                    | "iframe"
                                    | "noembed"
                                    | "noframes"
                                    | "plaintext"
                            )
                    });
                if in_raw_text_element {
                    writer.push_str(data.content.as_str());
                } else {
                    encode_text_to_string(data.content.as_str(), writer);
                }
                if matches!(style, OutputStyle::Pretty) {
                    writer.push('\n');
                }
            }
            NodeData::Element(data) => {
                if matches!(style, OutputStyle::Pretty) {
                    for _ in 0..nesting {
                        writer.push_str(INDENT);
                    }
                }
                writer.push('<');
                writer.push_str(&data.name.local);

                if opts.declare_xlink_ns
                    && nesting == 0
                    && !data.attrs().iter().any(|attr| is_xlink_ns_decl(&attr.name))
                {
                    writer.push_str(" xmlns:xlink=\"");
                    writer.push_str(XLINK_NS);
                    writer.push('"');
                }

                for attr in data.attrs() {
                    writer.push(' ');
                    write_attr_name(&attr.name, writer);
                    writer.push_str("=\"");
                    #[allow(clippy::unnecessary_unwrap)] // Convert to if-let chain once stabilised
                    if current_color.is_some() && attr.value.contains("currentColor") {
                        let value = attr
                            .value
                            .replace("currentColor", current_color.as_ref().unwrap());
                        encode_quoted_attribute_to_string(&value, writer);
                    } else {
                        encode_quoted_attribute_to_string(&attr.value, writer);
                    }
                    writer.push('"');
                }
                if !has_children {
                    writer.push_str(" /");
                }
                writer.push('>');
                if matches!(style, OutputStyle::Pretty) {
                    writer.push('\n');
                }

                if has_children {
                    for &child_id in &self.children {
                        self.tree()[child_id].write_outer_html_in_style(writer, opts, nesting + 1);
                    }

                    if matches!(style, OutputStyle::Pretty) {
                        for _ in 0..nesting {
                            writer.push_str(INDENT);
                        }
                    }
                    writer.push_str("</");
                    writer.push_str(&data.name.local);
                    writer.push('>');
                    if matches!(style, OutputStyle::Pretty) {
                        writer.push('\n');
                    }
                }
            }
        }
    }
}

/// acrender: see [`Node::svg_element`]
#[cfg(feature = "svg")]
pub(crate) struct SvgElement<'a> {
    pub(crate) tag: &'a str,
    /// the element itself declares the xlink namespace
    pub(crate) xlink_declared: bool,
    /// attributes as written (namespaced ones with their prefix), then geometry from CSS
    pub(crate) attrs: Vec<(String, String)>,
    /// the `style` declarations
    pub(crate) css: Vec<(&'static str, String)>,
}

/// acrender: a color as `rgb()` / `rgba()` in sRGB, components clipped to its gamut
pub(crate) fn srgb_css(color: &acss::values::color::AbsoluteColor) -> String {
    let [r, g, b, a] = color.to_srgb();
    let channel = |v: f32| {
        if v.is_nan() {
            0
        } else {
            (v.clamp(0.0, 1.0) * 255.0).round() as u8
        }
    };
    let (r, g, b) = (channel(r), channel(g), channel(b));
    let alpha = if a.is_nan() { 0.0 } else { a.clamp(0.0, 1.0) };
    match alpha >= 1.0 {
        true => format!("rgb({r},{g},{b})"),
        false => format!("rgba({r},{g},{b},{alpha})"),
    }
}

/// acrender: an SVG paint with its color (currentColor and color-mix() resolved) written as sRGB
fn svg_paint_css(paint: &acss::values::svg::ComputedPaint, style: &acss::ComputedStyle) -> String {
    use acss::values::svg::{Fallback, PaintOf};
    let current = style.groups.color();
    match paint {
        PaintOf::Color(color) => srgb_css(&color.resolve(current)),
        PaintOf::Url(url, Some(Fallback::Color(color))) => {
            format!(
                "url(\"{}\") {}",
                url.href,
                srgb_css(&color.resolve(current))
            )
        }
        PaintOf::Url(url, Some(Fallback::None)) => format!("url(\"{}\") none", url.href),
        PaintOf::Url(url, None) => format!("url(\"{}\")", url.href),
        PaintOf::None => "none".to_owned(),
        PaintOf::ContextFill => "context-fill".to_owned(),
        PaintOf::ContextStroke => "context-stroke".to_owned(),
    }
}

/// acrender: the id of the group `write_svg_marked` wraps the measured element in
#[cfg(feature = "svg")]
pub(crate) const SVG_BOX_ID: &str = "__acrender_box";

// acrender
#[cfg(feature = "svg")]
pub(crate) const SVG_HIT_ID: &str = "__acrender_hit_";

// acrender
#[cfg(feature = "svg")]
pub(crate) const SVG_FOREIGN_ID: &str = "__acrender_fo_";

// acrender
#[cfg(feature = "svg")]
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum SvgMark {
    None,
    Box(crate::traits::node_id::NodeId),
    Hits,
}
