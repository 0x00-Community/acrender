//! acrender: an SVG used as an image (`<img>`, a CSS image layer) is a document of its own, styled by usvg with
//! simplecss, which knows neither the `:target` pseudo-class nor `light-dark()`. What those two mean for the image is
//! known before the parse, so the source is rewritten into what simplecss and svgtypes do read:
//!
//! - `:target` (Selectors 4) matches the element the URL's fragment indicates (SVG 2 §16.2.4: the first element whose
//!   `id` is the fragment, percent-decoded). That element gets the attribute [`TARGET_MARK`] and every `:target` in
//!   the selectors of the image's style sheets becomes `[acde-target]` (same specificity). Without a fragment, or when
//!   no element has that id, nothing matches `:target`, which is what simplecss does with it already.
//! - `light-dark(a, b)` (CSS Color 5) is `a` when the used color scheme is light, `b` when it is dark. The used
//!   scheme of an element (CSS Color Adjust 1 §2.1) comes from its inherited `color-scheme` (style sheets matched as
//!   usvg matches them, then the `style` attribute) and the preferred scheme, which for an image is the document's
//!   `prefers-color-scheme`. Values in attributes (`style` and presentation attributes) are resolved per element;
//!   values in style sheets with the scheme all elements share, or, when they differ, the root's.
//!
//! - `@media` rules (Media Queries 4), which simplecss skips with a warning: a rule whose queries ask only for media
//!   types (`all`, `screen`, `print`) and `prefers-color-scheme` is decided here, with the document's
//!   `prefers-color-scheme` (an image is a screen): when it matches, its rules take its place; otherwise it goes. Rules
//!   asking for anything else (sizes, hover, …) are left as they are.
//!
//! Sources with none of these (no `light-dark(`, no `:target` with a fragment, no `@media`) are not parsed here at all.

use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use cssparser::{Parser, Token};
use usvg::roxmltree;

/// acrender: the attribute the indicated element gets (see the module docs)
const TARGET_MARK: &str = "acde-target";

/// acrender: what an SVG image's document depends on besides its bytes
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub(crate) struct SvgImageContext {
    /// acrender: the fragment of the URL the image was referenced with, percent-decoded
    pub(crate) fragment: Option<String>,
    /// acrender: the preferred color scheme is dark
    pub(crate) dark: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scheme {
    Light,
    Dark,
}

/// acrender: a computed `color-scheme`: the schemes listed (`normal`: none)
#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct ColorScheme {
    light: bool,
    dark: bool,
}

impl ColorScheme {
    /// acrender: `None`: inherit (`inherit`, `unset`) or an invalid value
    fn parse(value: &str) -> Option<Option<Self>> {
        let words: Vec<String> = value
            .split_ascii_whitespace()
            .map(str::to_ascii_lowercase)
            .collect();
        match words.as_slice() {
            [] => None,
            [one] if one == "inherit" || one == "unset" => Some(None),
            [one] if one == "initial" || one == "normal" => Some(Some(Self::default())),
            _ if words
                .iter()
                .any(|w| matches!(w.as_str(), "normal" | "inherit" | "unset" | "initial")) =>
            {
                None
            }
            _ if !words.iter().all(|w| {
                w.chars()
                    .all(|c| c.is_alphanumeric() || c == '-' || c == '_')
            }) =>
            {
                None
            }
            _ => {
                let listed = |name: &str| words.iter().any(|w| w == name);
                Some(Some(Self {
                    light: listed("light"),
                    dark: listed("dark"),
                }))
            }
        }
    }

    fn used(&self, preferred: Scheme) -> Scheme {
        match (preferred, self.light, self.dark) {
            (Scheme::Dark, _, true) | (_, false, true) => Scheme::Dark,
            _ => Scheme::Light,
        }
    }
}

/// acrender: an element of the image for simplecss's selector matching, as usvg matches it
#[derive(Clone, Copy)]
struct Matched<'a, 'input>(roxmltree::Node<'a, 'input>);

impl simplecss::Element for Matched<'_, '_> {
    fn parent_element(&self) -> Option<Self> {
        self.0.parent_element().map(Matched)
    }

    fn prev_sibling_element(&self) -> Option<Self> {
        self.0.prev_sibling_element().map(Matched)
    }

    fn has_local_name(&self, name: &str) -> bool {
        self.0.tag_name().name() == name
    }

    fn attribute_matches(&self, name: &str, operator: simplecss::AttributeOperator<'_>) -> bool {
        self.0
            .attribute(name)
            .is_some_and(|value| operator.matches(value))
    }

    fn pseudo_class_matches(&self, class: simplecss::PseudoClass<'_>) -> bool {
        matches!(class, simplecss::PseudoClass::FirstChild)
            && self.0.prev_sibling_element().is_none()
    }
}

/// acrender: replacements in the source, applied from the end
#[derive(Default)]
struct Edits(Vec<(Range<usize>, String)>);

impl Edits {
    /// acrender: `None` when a range is out of bounds, not on character boundaries, or overlaps (or is) another
    fn apply(mut self, source: &str) -> Option<String> {
        self.0.sort_by_key(|(range, _)| (range.start, range.end));
        let fits = |r: &Range<usize>| {
            r.start <= r.end && source.is_char_boundary(r.start) && source.is_char_boundary(r.end)
        };
        let apart = self
            .0
            .windows(2)
            .all(|pair| pair[0].0.end <= pair[1].0.start && pair[0].0 != pair[1].0);
        if !apart || !self.0.iter().all(|(range, _)| fits(range)) {
            return None;
        }
        let mut out = String::with_capacity(source.len());
        let mut at = 0;
        for (range, text) in &self.0 {
            out.push_str(&source[at..range.start]);
            out.push_str(text);
            at = range.end;
        }
        out.push_str(&source[at..]);
        Some(out)
    }
}

/// acrender: `raw`, a span of the source holding character data (text, character and predefined entity references,
/// CDATA sections), decoded as an XML parser does (line ends, and in an attribute value white space, normalized);
/// `None` when it holds anything else (markup, a reference to an entity a DTD declares)
fn decode(raw: &str, attribute: bool) -> Option<String> {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(c) = rest.chars().next() {
        if let Some(section) = rest.strip_prefix("<![CDATA[") {
            let end = section.find("]]>")?;
            out.push_str(&section[..end].replace("\r\n", "\n").replace('\r', "\n"));
            rest = &section[end + 3..];
            continue;
        }
        match c {
            '<' => return None,
            '&' => {
                let end = rest.find(';')?;
                let name = &rest[1..end];
                let decoded = match name {
                    "lt" => '<',
                    "gt" => '>',
                    "amp" => '&',
                    "quot" => '"',
                    "apos" => '\'',
                    _ => match name.strip_prefix("#x").or_else(|| name.strip_prefix("#X")) {
                        Some(hex) => char::from_u32(u32::from_str_radix(hex, 16).ok()?)?,
                        None => char::from_u32(name.strip_prefix('#')?.parse().ok()?)?,
                    },
                };
                out.push(decoded);
                rest = &rest[end + 1..];
                continue;
            }
            '\r' => {
                out.push(if attribute { ' ' } else { '\n' });
                rest = rest.strip_prefix("\r\n").unwrap_or(&rest[1..]);
                continue;
            }
            '\n' | '\t' if attribute => out.push(' '),
            c => out.push(c),
        }
        rest = &rest[c.len_utf8()..];
    }
    Some(out)
}

impl SvgImageContext {
    pub(crate) fn new(url: &url::Url, dark: bool) -> Self {
        let fragment = url.fragment().map(|f| {
            percent_encoding::percent_decode_str(f)
                .decode_utf8_lossy()
                .into_owned()
        });
        Self {
            fragment: fragment.filter(|f| !f.is_empty()),
            dark,
        }
    }

    /// acrender: the source as this image's document means it, or `None` when it needs no rewriting (or is not XML)
    pub(crate) fn prepare(&self, source: &str) -> Option<String> {
        let light_dark = contains_ignore_ascii_case(source, "light-dark(");
        let target = self.fragment.is_some() && contains_ignore_ascii_case(source, ":target");
        let media = contains_ignore_ascii_case(source, "@media");
        if !light_dark && !target && !media {
            return None;
        }
        let options = roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        };
        let doc = roxmltree::Document::parse_with_options(source, options).ok()?;
        let mut edits = Edits::default();
        let target = target && self.mark_target(&doc, source, &mut edits);
        let schemes = light_dark.then(|| self.schemes(&doc));
        let sheet_scheme = schemes
            .as_ref()
            .map(|schemes| Self::sheet_scheme(&doc, schemes));
        for node in doc.descendants().filter(|n| n.is_element()) {
            let Some(scheme) = schemes.as_ref().and_then(|s| s.get(&node.id())) else {
                continue;
            };
            for attr in node
                .attributes()
                .filter(|a| contains_ignore_ascii_case(a.value(), "light-dark("))
            {
                if let Cow::Owned(value) = resolve_light_dark(attr.value(), *scheme)
                    && Self::spells(source, &doc, attr.range_value(), attr.value(), true)
                {
                    edits.0.push((attr.range_value(), escape(&value)));
                }
            }
        }
        for style in Self::style_elements(&doc) {
            let original: String = style.children().filter_map(|c| c.text()).collect();
            let mut css = Cow::Borrowed(original.as_str());
            if target {
                css = Cow::Owned(mark_target_selectors(&css).into_owned());
            }
            if media {
                css = Cow::Owned(resolve_scheme_media(&css, self.dark).into_owned());
            }
            if let Some(scheme) = sheet_scheme {
                css = Cow::Owned(resolve_light_dark(&css, scheme).into_owned());
            }
            let content = Self::content(source, style);
            if css != original
                && content
                    .clone()
                    .is_some_and(|range| Self::spells(source, &doc, range, &original, false))
            {
                edits.0.push((content.unwrap_or_default(), escape(&css)));
            }
        }
        if edits.0.is_empty() {
            return None;
        }
        edits.apply(source)
    }

    /// acrender: marks the element the fragment indicates; false when there is none
    fn mark_target(&self, doc: &roxmltree::Document, source: &str, edits: &mut Edits) -> bool {
        let Some(fragment) = self.fragment.as_deref() else {
            return false;
        };
        let Some(element) = doc
            .descendants()
            .find(|n| n.is_element() && n.attribute("id") == Some(fragment))
        else {
            return false;
        };
        let start = element.range().start;
        let Some(tag) = source.get(start..).and_then(|tag| tag.strip_prefix('<')) else {
            return false;
        };
        let name = tag
            .find(|c: char| c.is_ascii_whitespace() || c == '/' || c == '>')
            .unwrap_or(tag.len());
        let local = tag[..name].rsplit(':').next().unwrap_or_default();
        if start < doc.root_element().range().start || local != element.tag_name().name() {
            return false;
        }
        let at = start + 1 + name;
        edits.0.push((at..at, format!(" {TARGET_MARK}=\"\"")));
        true
    }

    /// acrender: where the content of `element` (only text in it: character data, references, CDATA sections) is in the
    /// source: from the end of its start tag to its end tag. roxmltree gives one text node for all of it, but that
    /// node's range covers only its first piece
    fn content(source: &str, element: roxmltree::Node) -> Option<Range<usize>> {
        if element.children().any(|c| !c.is_text()) {
            return None;
        }
        let range = element.range();
        let after_attributes = element
            .attributes()
            .map(|a| a.range().end)
            .max()
            .unwrap_or(range.start);
        let start = after_attributes + source.get(after_attributes..range.end)?.find('>')? + 1;
        let end = range.start + source.get(range.clone())?.rfind("</")?;
        (start <= end).then_some(start..end)
    }

    /// acrender: whether `range` of the source is where the document has `value` (text or an attribute value)
    /// written out, so that it can be written again: in the document element (not a DTD's entity), and decoding to
    /// it
    fn spells(
        source: &str,
        doc: &roxmltree::Document,
        range: Range<usize>,
        value: &str,
        attribute: bool,
    ) -> bool {
        range.start >= doc.root_element().range().start
            && source
                .get(range)
                .and_then(|raw| decode(raw, attribute))
                .is_some_and(|decoded| decoded == value)
    }

    /// acrender: the `<style>` elements usvg reads (no `type`, an empty one or `text/css`)
    fn style_elements<'a, 'input>(
        doc: &'a roxmltree::Document<'input>,
    ) -> impl Iterator<Item = roxmltree::Node<'a, 'input>> {
        doc.descendants()
            .filter(|n| n.has_tag_name("style"))
            .filter(|n| {
                n.attribute("type")
                    .is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("text/css"))
            })
    }

    /// acrender: the used color scheme of every element
    fn schemes(&self, doc: &roxmltree::Document) -> HashMap<roxmltree::NodeId, Scheme> {
        let texts: Vec<String> = Self::style_elements(doc)
            .map(|n| n.children().filter_map(|c| c.text()).collect())
            .collect();
        let mut sheet = simplecss::StyleSheet::new();
        for text in &texts {
            sheet.parse_more(text);
        }
        let rules: Vec<(&simplecss::Selector, &simplecss::Declaration)> = sheet
            .rules
            .iter()
            .flat_map(|rule| {
                rule.declarations
                    .iter()
                    .filter(|d| d.name == "color-scheme")
                    .map(move |d| (&rule.selector, d))
            })
            .collect();
        let preferred = if self.dark {
            Scheme::Dark
        } else {
            Scheme::Light
        };
        let mut out = HashMap::new();
        let mut stack = vec![(doc.root_element(), ColorScheme::default())];
        while let Some((node, inherited)) = stack.pop() {
            let mut specified: Option<(bool, String)> = None;
            let mut cascade = |important: bool, value: &str| {
                if important || !specified.as_ref().is_some_and(|(was, _)| *was) {
                    specified = Some((important, value.to_owned()));
                }
            };
            for (selector, declaration) in &rules {
                if selector.matches(&Matched(node)) {
                    cascade(declaration.important, declaration.value);
                }
            }
            let style = node.attribute("style").unwrap_or_default();
            for declaration in
                simplecss::DeclarationTokenizer::from(style).filter(|d| d.name == "color-scheme")
            {
                cascade(declaration.important, declaration.value);
            }
            let computed = match specified.and_then(|(_, value)| ColorScheme::parse(&value)) {
                Some(Some(own)) => own,
                Some(None) | None => inherited,
            };
            out.insert(node.id(), computed.used(preferred));
            stack.extend(
                node.children()
                    .filter(|c| c.is_element())
                    .map(|c| (c, computed.clone())),
            );
        }
        out
    }

    /// acrender: the scheme for `light-dark()` in style sheets: the one all elements share, else the root's
    fn sheet_scheme(
        doc: &roxmltree::Document,
        schemes: &HashMap<roxmltree::NodeId, Scheme>,
    ) -> Scheme {
        let root = schemes
            .get(&doc.root_element().id())
            .copied()
            .unwrap_or(Scheme::Light);
        if schemes.values().any(|s| *s != root) {
            log::debug!(
                "light-dark() in an SVG image's style sheet resolved with the root's color scheme ({root:?}); its elements' differ"
            );
        }
        root
    }
}

fn contains_ignore_ascii_case(haystack: &str, needle: &str) -> bool {
    haystack
        .as_bytes()
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle.as_bytes()))
}

/// acrender: text for an attribute value or character data: markup characters as references
fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            c => out.push(c),
        }
    }
    out
}

/// acrender: `css` with every `:target` in the preludes of its top-level rules as `[acde-target]`
fn mark_target_selectors(css: &str) -> Cow<'_, str> {
    let mut parser = Parser::new(css);
    let mut edits = Edits::default();
    let mut colon: Option<usize> = None;
    loop {
        let start = parser.position().byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            break;
        };
        let after_colon = colon.take();
        let is_colon = matches!(token, Token::Colon);
        let is_target = matches!(token, Token::Ident(name) if name.eq_ignore_ascii_case("target"));
        if opens_block(token) {
            skip_block(&mut parser);
        }
        if is_colon {
            colon = Some(start);
        } else if let Some(at) = after_colon.filter(|at| is_target && !css[..*at].ends_with(':')) {
            edits.0.push((
                at..parser.position().byte_index(),
                format!("[{TARGET_MARK}]"),
            ));
        }
    }
    match edits.apply(css) {
        Some(out) if out != css => Cow::Owned(out),
        _ => Cow::Borrowed(css),
    }
}

/// acrender: whether `token` opens a block the parser enters with `parse_nested_block`
fn opens_block(token: &Token) -> bool {
    matches!(
        token,
        Token::Function(_)
            | Token::ParenthesisBlock
            | Token::SquareBracketBlock
            | Token::CurlyBracketBlock
    )
}

/// acrender: consumes the block the last token opened, so that positions after it are exact
fn skip_block(parser: &mut Parser) {
    let _ = parser.parse_nested_block(|nested| {
        while nested.next_including_whitespace_and_comments().is_ok() {}
        Ok::<(), cssparser::ParseError<()>>(())
    });
}

/// acrender: `css` with every `light-dark(a, b)` (at any depth, nested ones too) replaced by `a` or `b` for `scheme`
fn resolve_light_dark(css: &str, scheme: Scheme) -> Cow<'_, str> {
    resolve_light_dark_at(css, scheme, 0)
}

/// acrender: blocks and `light-dark()` nested deeper than this are left as they are (the walk recurses per level)
const MAX_CSS_DEPTH: usize = 32;

/// acrender: [`resolve_light_dark`] for `css` found `depth` blocks deep
fn resolve_light_dark_at(css: &str, scheme: Scheme, depth: usize) -> Cow<'_, str> {
    let mut parser = Parser::new(css);
    let mut edits = Edits::default();
    light_dark_edits(css, &mut parser, scheme, &mut edits, depth);
    match edits.apply(css) {
        Some(out) if out != css => Cow::Owned(out),
        _ => Cow::Borrowed(css),
    }
}

fn light_dark_edits(
    css: &str,
    parser: &mut Parser,
    scheme: Scheme,
    edits: &mut Edits,
    depth: usize,
) {
    loop {
        let start = parser.position().byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            break;
        };
        let light_dark =
            matches!(token, Token::Function(name) if name.eq_ignore_ascii_case("light-dark"));
        if !opens_block(token) {
            continue;
        }
        if depth >= MAX_CSS_DEPTH {
            skip_block(parser);
            continue;
        }
        let mut arguments: Option<(Range<usize>, Range<usize>)> = None;
        let _ = parser.parse_nested_block(|nested| {
            if !light_dark {
                light_dark_edits(css, nested, scheme, edits, depth + 1);
                return Ok::<(), cssparser::ParseError<()>>(());
            }
            let begin = nested.position().byte_index();
            let mut comma: Option<(usize, usize)> = None;
            let mut commas = 0;
            loop {
                let at = nested.position().byte_index();
                match nested.next_including_whitespace_and_comments() {
                    Ok(Token::Comma) => {
                        commas += 1;
                        comma = Some((at, nested.position().byte_index()));
                    }
                    Ok(token) if opens_block(token) => skip_block(nested),
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            let end = nested.position().byte_index();
            if let (1, Some((first_end, second_begin))) = (commas, comma) {
                arguments = Some((begin..first_end, second_begin..end));
            }
            Ok(())
        });
        let end = parser.position().byte_index();
        let Some((light, dark)) = arguments else {
            continue;
        };
        let chosen = match scheme {
            Scheme::Light => light,
            Scheme::Dark => dark,
        };
        let text = css[chosen].trim().to_owned();
        let resolved = resolve_light_dark_at(&text, scheme, depth + 1).into_owned();
        edits.0.push((start..end, resolved));
    }
}

/// acrender: `css` with every `@media` rule that asks only for media types and `prefers-color-scheme` decided for
/// `dark` (see the module docs), at any depth
fn resolve_scheme_media(css: &str, dark: bool) -> Cow<'_, str> {
    resolve_scheme_media_at(css, dark, 0)
}

fn resolve_scheme_media_at(css: &str, dark: bool, depth: usize) -> Cow<'_, str> {
    let mut parser = Parser::new(css);
    let mut edits = Edits::default();
    loop {
        let start = parser.position().byte_index();
        let Ok(token) = parser.next_including_whitespace_and_comments() else {
            break;
        };
        let media = matches!(token, Token::AtKeyword(name) if name.eq_ignore_ascii_case("media"));
        if opens_block(token) {
            skip_block(&mut parser);
            continue;
        }
        if !media {
            continue;
        }
        let prelude = parser.position().byte_index();
        let mut rule: Option<(Range<usize>, Range<usize>)> = None;
        loop {
            let at = parser.position().byte_index();
            match parser.next_including_whitespace_and_comments() {
                Ok(Token::CurlyBracketBlock) => {
                    let mut body = at..at;
                    let _ = parser.parse_nested_block(|nested| {
                        let begin = nested.position().byte_index();
                        while nested.next_including_whitespace_and_comments().is_ok() {}
                        body = begin..nested.position().byte_index();
                        Ok::<(), cssparser::ParseError<()>>(())
                    });
                    rule = Some((prelude..at, body));
                    break;
                }
                Ok(Token::Semicolon) | Err(_) => break,
                Ok(token) if opens_block(token) => skip_block(&mut parser),
                Ok(_) => {}
            }
        }
        let Some((query, body)) = rule else { continue };
        let end = parser.position().byte_index();
        match media_list_matches(&css[query], dark) {
            Some(true) if depth < MAX_CSS_DEPTH => edits.0.push((
                start..end,
                resolve_scheme_media_at(&css[body], dark, depth + 1).into_owned(),
            )),
            Some(true) => edits.0.push((start..end, css[body].to_owned())),
            Some(false) => edits.0.push((start..end, String::new())),
            None => {}
        }
    }
    match edits.apply(css) {
        Some(out) if out != css => Cow::Owned(out),
        _ => Cow::Borrowed(css),
    }
}

/// acrender: whether a media query list matches an image with the preferred scheme `dark`; `None` when a query asks
/// for something other than a media type or `prefers-color-scheme`
fn media_list_matches(list: &str, dark: bool) -> Option<bool> {
    if list.trim().is_empty() {
        return Some(true);
    }
    let mut parser = Parser::new(list);
    let mut any = false;
    let mut query: Vec<Piece> = Vec::new();
    loop {
        match parser.next() {
            Ok(Token::Comma) => {
                any |= query_matches(&query)?;
                query.clear();
            }
            Ok(Token::Ident(word)) => query.push(Piece::Word(word.to_ascii_lowercase())),
            Ok(Token::ParenthesisBlock) => {
                let feature = parser
                    .parse_nested_block(|nested| {
                        Ok::<_, cssparser::ParseError<()>>(scheme_feature(nested, dark))
                    })
                    .ok()?;
                query.push(Piece::Feature(feature?));
            }
            Ok(_) => return None,
            Err(_) => return Some(any | query_matches(&query)?),
        }
    }
}

#[derive(Debug)]
enum Piece {
    Word(String),
    Feature(bool),
}

/// acrender: `(prefers-color-scheme: light | dark)` inside the parentheses: whether it matches; `None` for any other feature
fn scheme_feature(parser: &mut Parser, dark: bool) -> Option<bool> {
    let name = match parser.next() {
        Ok(Token::Ident(name)) if name.eq_ignore_ascii_case("prefers-color-scheme") => true,
        _ => false,
    };
    if !name || !matches!(parser.next(), Ok(Token::Colon)) {
        return None;
    }
    let value = match parser.next() {
        Ok(Token::Ident(value)) if value.eq_ignore_ascii_case("dark") => true,
        Ok(Token::Ident(value)) if value.eq_ignore_ascii_case("light") => false,
        _ => return None,
    };
    parser.is_exhausted().then_some(value == dark)
}

/// acrender: `[not | only] [<type>] [and <feature>]...` or `[not] <feature> [and <feature>]...`
fn query_matches(query: &[Piece]) -> Option<bool> {
    let (negate, rest) = match query.first() {
        Some(Piece::Word(word)) if word == "not" => (true, &query[1..]),
        Some(Piece::Word(word)) if word == "only" => (false, &query[1..]),
        _ => (false, query),
    };
    let mut matched = true;
    let mut want_and = false;
    for (at, piece) in rest.iter().enumerate() {
        match piece {
            Piece::Word(word) if at == 0 && matches!(word.as_str(), "all" | "screen") => {
                want_and = true
            }
            Piece::Word(word) if at == 0 && word == "print" => (matched, want_and) = (false, true),
            Piece::Word(word) if want_and && word == "and" => want_and = false,
            Piece::Feature(feature) if !want_and => {
                (matched, want_and) = (matched && *feature, true)
            }
            _ => return None,
        }
    }
    (want_and && !rest.is_empty()).then_some(matched != negate)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn context(fragment: Option<&str>, dark: bool) -> SvgImageContext {
        SvgImageContext {
            fragment: fragment.map(str::to_owned),
            dark,
        }
    }

    #[test]
    fn light_dark_resolves_by_scheme_and_nests() {
        assert_eq!(
            resolve_light_dark("light-dark(#f00, #0f0)", Scheme::Light),
            "#f00"
        );
        assert_eq!(
            resolve_light_dark("light-dark(#f00, #0f0)", Scheme::Dark),
            "#0f0"
        );
        assert_eq!(
            resolve_light_dark(
                "stroke: LIGHT-DARK(rgb(1, 2, 3), red) ; fill: blue",
                Scheme::Light
            ),
            "stroke: rgb(1, 2, 3) ; fill: blue"
        );
        assert_eq!(
            resolve_light_dark(
                "a{fill:light-dark(light-dark(red,blue),green)}",
                Scheme::Light
            ),
            "a{fill:red}"
        );
        assert_eq!(
            resolve_light_dark("a{fill:light-dark(red,green)}", Scheme::Dark),
            "a{fill:green}"
        );
        assert_eq!(
            resolve_light_dark("light-dark(red)", Scheme::Light),
            "light-dark(red)",
            "not two arguments: left as it is"
        );
        assert_eq!(
            resolve_light_dark("content: 'light-dark(a, b)'", Scheme::Light),
            "content: 'light-dark(a, b)'"
        );
    }

    #[test]
    fn scheme_media_rules_are_decided_and_others_left() {
        let sheet = ".p{fill:#000}@media (prefers-color-scheme:dark){.p{fill:#fff}}";
        assert_eq!(resolve_scheme_media(sheet, false), ".p{fill:#000}");
        assert_eq!(
            resolve_scheme_media(sheet, true),
            ".p{fill:#000}.p{fill:#fff}"
        );
        assert_eq!(
            resolve_scheme_media(
                "@media screen and (prefers-color-scheme: light){a{b:c}}",
                false
            ),
            "a{b:c}"
        );
        assert_eq!(
            resolve_scheme_media(
                "@media not all and (prefers-color-scheme: light){a{b:c}}",
                false
            ),
            ""
        );
        assert_eq!(
            resolve_scheme_media("@media print, (prefers-color-scheme: dark){a{b:c}}", true),
            "a{b:c}"
        );
        assert_eq!(resolve_scheme_media("@media print{a{b:c}}", true), "");
        assert_eq!(
            resolve_scheme_media("@MEDIA ONLY SCREEN {a{b:c}}", true),
            "a{b:c}"
        );
        assert_eq!(
            resolve_scheme_media(
                "@media (prefers-color-scheme:dark){@media (prefers-color-scheme:light){a{}}b{}}",
                true
            ),
            "b{}"
        );
        for kept in [
            "@media (min-width: 30px){a{}}",
            "@media (prefers-color-scheme: dark) and (hover){a{}}",
            "@media (prefers-color-scheme){a{}}",
        ] {
            assert_eq!(
                resolve_scheme_media(kept, true),
                kept,
                "asks for more than the scheme: left as it is"
            );
        }
        assert_eq!(
            resolve_scheme_media("a{content:'@media (prefers-color-scheme:dark){}'}", true),
            "a{content:'@media (prefers-color-scheme:dark){}'}"
        );
    }

    #[test]
    fn an_svg_image_with_a_scheme_media_rule_follows_the_document() {
        const ICON: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="4" height="4"><style>.p{fill:#000}@media (prefers-color-scheme:dark){.p{fill:#fff}}</style><rect class="p" width="4" height="4"/></svg>"#;
        let light = context(None, false).prepare(ICON).unwrap();
        assert!(light.contains("<style>.p{fill:#000}</style>"), "{light}");
        let dark = context(None, true).prepare(ICON).unwrap();
        assert!(
            dark.contains("<style>.p{fill:#000}.p{fill:#fff}</style>"),
            "{dark}"
        );
        let tree = usvg::Tree::from_str(&dark, &usvg::Options::default()).unwrap();
        let usvg::Node::Path(rect) = &tree.root().children()[0] else {
            panic!("a rect")
        };
        assert_eq!(
            rect.fill().map(|f| f.paint().clone()),
            Some(usvg::Paint::Color(usvg::Color::white()))
        );
    }

    #[test]
    fn target_selectors_become_the_mark() {
        assert_eq!(
            mark_target_selectors("svg>[id]{display:none}svg>[id]:target{display:inline}"),
            "svg>[id]{display:none}svg>[id][acde-target]{display:inline}"
        );
        assert_eq!(
            mark_target_selectors(":TARGET, a::target-text {}"),
            "[acde-target], a::target-text {}"
        );
        assert_eq!(
            mark_target_selectors("a { b:target }"),
            "a { b:target }",
            "not in declarations"
        );
        assert_eq!(
            mark_target_selectors("/* :target */ a {}"),
            "/* :target */ a {}"
        );
    }

    #[test]
    fn color_scheme_picks_the_used_scheme() {
        let used = |value: &str, dark: bool| {
            let preferred = if dark { Scheme::Dark } else { Scheme::Light };
            ColorScheme::parse(value)
                .flatten()
                .map(|c| c.used(preferred))
        };
        assert_eq!(used("light dark", false), Some(Scheme::Light));
        assert_eq!(used("light dark", true), Some(Scheme::Dark));
        assert_eq!(used("dark", false), Some(Scheme::Dark));
        assert_eq!(used("only dark", false), Some(Scheme::Dark));
        assert_eq!(used("light", true), Some(Scheme::Light));
        assert_eq!(used("normal", true), Some(Scheme::Light));
        assert_eq!(used("dark light", false), Some(Scheme::Light));
        assert_eq!(ColorScheme::parse("inherit"), Some(None));
        assert_eq!(ColorScheme::parse("normal dark"), None);
    }

    const LD: &str = r##"<svg xmlns="http://www.w3.org/2000/svg" style="color-scheme: light dark" width="40" height="40"><path d="M40 0L0 0 0 40" fill="none" stroke="#00f" style="stroke: light-dark(#f00, #0f0)"/></svg>"##;

    #[test]
    fn light_dark_in_a_style_attribute_follows_the_preferred_scheme() {
        let light = context(None, false).prepare(LD).unwrap();
        assert!(light.contains(r#"style="stroke: #f00""#), "{light}");
        let dark = context(None, true).prepare(LD).unwrap();
        assert!(dark.contains(r#"style="stroke: #0f0""#), "{dark}");
        let normal = LD.replace(r#" style="color-scheme: light dark""#, "");
        assert!(
            context(None, true)
                .prepare(&normal)
                .unwrap()
                .contains(r#"style="stroke: #f00""#),
            "no color-scheme: light"
        );
    }

    #[test]
    fn light_dark_follows_color_scheme_from_sheets_and_inheritance() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg"><style>.d{color-scheme:dark}</style><g class="d"><rect fill="light-dark(red, green)"/></g><rect fill="light-dark(red, green)"/></svg>"##;
        let out = context(None, false).prepare(svg).unwrap();
        assert!(
            out.contains(r#"<g class="d"><rect fill="green"/>"#),
            "{out}"
        );
        assert!(out.contains(r#"</g><rect fill="red"/>"#), "{out}");
    }

    #[test]
    fn light_dark_in_a_sheet_and_presentation_attributes() {
        let svg = r##"<svg xmlns="http://www.w3.org/2000/svg" style="color-scheme:light dark"><style>.s{stroke:light-dark(#f00,#0f0)}</style><path class="s" stop-color="light-dark(#111, #222)"/></svg>"##;
        let out = context(None, true).prepare(svg).unwrap();
        assert!(out.contains("<style>.s{stroke:#0f0}</style>"), "{out}");
        assert!(out.contains(r##"stop-color="#222""##), "{out}");
    }

    const SPRITE: &str = r#"<svg xmlns="http://www.w3.org/2000/svg" width="30" height="30"><style>svg>[id]{display:none}svg>[id]:target{display:inline}</style><rect id="a" width="30" height="10"/><circle id="c" cx="15" cy="15" r="14"/></svg>"#;

    #[test]
    fn the_fragment_marks_its_element_and_target_selectors() {
        let out = context(Some("c"), false).prepare(SPRITE).unwrap();
        assert!(
            out.contains("svg&gt;[id][acde-target]{display:inline}"),
            "{out}"
        );
        assert!(out.contains(r#"<circle acde-target="" id="c""#), "{out}");
        assert!(out.contains(r#"<rect id="a" width"#), "{out}");
        assert_eq!(
            context(None, false).prepare(SPRITE),
            None,
            "no fragment: nothing matches :target"
        );
        assert_eq!(
            context(Some("nope"), false).prepare(SPRITE),
            None,
            "no element with that id"
        );
    }

    #[test]
    fn cdata_and_references_in_style_text_are_rewritten_whole() {
        let cdata = SPRITE
            .replace("<style>", "<style><![CDATA[")
            .replace("</style>", "]]></style>");
        let out = context(Some("a"), false).prepare(&cdata).unwrap();
        assert!(
            out.contains(
                "<style>svg&gt;[id]{display:none}svg&gt;[id][acde-target]{display:inline}</style>"
            ),
            "{out}"
        );
        let referenced = SPRITE.replace("svg>[", "svg&gt;[");
        let out = context(Some("a"), false).prepare(&referenced).unwrap();
        assert!(out.contains("svg&gt;[id][acde-target]"), "{out}");
        assert!(roxmltree::Document::parse(&out).is_ok());
    }

    #[test]
    fn the_fragment_is_percent_decoded() {
        let url = url::Url::parse("http://x/sprite.svg#a%20b").unwrap();
        assert_eq!(
            SvgImageContext::new(&url, false).fragment.as_deref(),
            Some("a b")
        );
        let url = url::Url::parse("http://x/sprite.svg#").unwrap();
        assert_eq!(SvgImageContext::new(&url, false).fragment, None);
    }

    fn shown(out: &str, id: &str) -> bool {
        let doc = roxmltree::Document::parse_with_options(
            out,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                ..Default::default()
            },
        )
        .unwrap();
        let marked = doc
            .descendants()
            .find(|n| n.attribute("id") == Some(id))
            .is_some_and(|n| n.has_attribute(TARGET_MARK));
        let sheet: String = doc
            .descendants()
            .filter(|n| n.has_tag_name("style"))
            .flat_map(|n| n.children().filter_map(|c| c.text()))
            .collect();
        marked && sheet.contains("[id][acde-target]{display:inline}")
    }

    #[test]
    fn references_in_the_sheet_are_decoded_and_written_again() {
        let svg = SPRITE.replace(
            "svg>[id]{display:none}svg>[id]:target",
            "svg&gt;[id]{display:none}svg&#62;[id]:target",
        );
        let out = context(Some("c"), false).prepare(&svg).unwrap();
        assert!(shown(&out, "c"), "{out}");
    }

    #[test]
    fn cdata_mixed_with_text_is_written_again() {
        let svg = SPRITE.replace(
            "svg>[id]:target{display:inline}",
            "<![CDATA[svg>[id]:target{display:inline}]]>",
        );
        let out = context(Some("c"), false).prepare(&svg).unwrap();
        assert!(shown(&out, "c"), "{out}");
    }

    #[test]
    fn dtd_entities_are_left_alone_without_panicking() {
        let in_sheet = SPRITE
            .replace(
                "<svg ",
                r#"<!DOCTYPE svg [<!ENTITY show "svg>[id]:target{display:inline}">]><svg "#,
            )
            .replace("svg>[id]:target{display:inline}</style>", "&show;</style>");
        let out = context(Some("c"), false).prepare(&in_sheet);
        assert!(out.as_deref().is_none_or(|out| {
            roxmltree::Document::parse_with_options(
                out,
                roxmltree::ParsingOptions {
                    allow_dtd: true,
                    ..Default::default()
                },
            )
            .is_ok()
        }));
        let element = SPRITE
            .replace(
                "<svg ",
                r#"<!DOCTYPE svg [<!ENTITY c "<circle id='c' cx='15' cy='15' r='14'/>">]><svg "#,
            )
            .replace(r#"<circle id="c" cx="15" cy="15" r="14"/>"#, "&c;");
        assert_eq!(
            context(Some("c"), false).prepare(&element),
            None,
            "an element from an entity is not marked"
        );
        let attribute = r#"<!DOCTYPE svg [<!ENTITY ld "light-dark(red, green)">]><svg xmlns="http://www.w3.org/2000/svg"><rect fill="&ld;"/></svg>"#;
        assert_eq!(context(None, false).prepare(attribute), None);
        let multibyte = r#"<svg xmlns="http://www.w3.org/2000/svg"><style>/* 图标 */ svg>[id]:target{display:inline}</style><g id="c"/></svg>"#;
        assert!(
            context(Some("c"), false)
                .prepare(multibyte)
                .unwrap()
                .contains("/* 图标 */ svg&gt;[id][acde-target]")
        );
    }

    #[test]
    fn overlapping_edits_are_refused() {
        let edits = Edits(vec![(0..3, "a".into()), (2..4, "b".into())]);
        assert_eq!(edits.apply("abcdef"), None);
        let edits = Edits(vec![(1..1, "a".into()), (1..1, "b".into())]);
        assert_eq!(edits.apply("abcdef"), None);
        assert_eq!(
            Edits(vec![(1..2, "x".into())]).apply("图"),
            None,
            "not on a character boundary"
        );
        assert_eq!(Edits(vec![(4..9, "x".into())]).apply("abc"), None);
        assert_eq!(
            Edits(vec![(3..3, "!".into()), (0..1, "A".into())])
                .apply("abc")
                .as_deref(),
            Some("Abc!")
        );
    }

    #[test]
    fn deep_nesting_ends_and_is_left_as_it_is() {
        let deep = 10_000;
        let parens = format!(
            "light-dark({}red{}, blue)",
            "(".repeat(deep),
            ")".repeat(deep)
        );
        let out = resolve_light_dark(&parens, Scheme::Light);
        assert!(
            out.starts_with("((") && out.ends_with("))"),
            "the light argument, its own nesting left alone"
        );
        let calls = format!(
            "{}red{}",
            "light-dark(".repeat(deep),
            ", blue)".repeat(deep)
        );
        let out = resolve_light_dark(&calls, Scheme::Dark);
        assert_eq!(out, "blue", "the outer call's dark argument");
        let out = resolve_light_dark(&calls, Scheme::Light);
        assert!(
            out.starts_with("light-dark(") && out.len() < calls.len(),
            "resolved down to the depth bound"
        );
        let sheet = format!(
            "a{{fill:light-dark(red, green)}} b{{fill:{}}}",
            "(".repeat(deep) + &")".repeat(deep)
        );
        assert_eq!(
            resolve_light_dark(&sheet, Scheme::Dark).split('}').next(),
            Some("a{fill:green")
        );
        let svg = format!(
            r#"<svg xmlns="http://www.w3.org/2000/svg" style="color-scheme: light dark"><rect style="fill: {calls}" stroke="light-dark(red, green)"/></svg>"#
        );
        assert!(
            context(None, true)
                .prepare(&svg)
                .unwrap()
                .contains(r#"stroke="green""#)
        );
    }
}
