//! XML into a document

use std::collections::{HashMap, HashSet};

use markup5ever::{LocalName, Namespace, Prefix, QualName, ns};

use crate::{Attribute, DocumentMutator, NodeId};

const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

/// The most bytes the entities of one text may stand for. A few lines of them can stand for gigabytes, and
/// those there are in real files (Illustrator's namespaces, a repeated style) for some kilobytes
const MOST_EXPANDED: usize = 1 << 20;

/// How much the names of one text may cost to resolve: the parser goes through the namespaces in scope for each,
/// for each element that declares some once for every one of them, and for each attribute through those before it
const MOST_RESOLVED: usize = 1 << 28;

/// What is a space to XML; the others may be in a name
const SPACES: [char; 4] = [' ', '\t', '\r', '\n'];

/// The XML document `text` is
pub(super) fn parse(text: &str) -> Result<roxmltree::Document<'_>, String> {
    let expanded = expanded(text);
    if expanded > MOST_EXPANDED {
        return Err(format!(
            "its entities stand for more than {MOST_EXPANDED} bytes"
        ));
    }
    if resolved(text, expanded) > MOST_RESOLVED {
        return Err("it has too many namespaces or attributes".into());
    }
    let options = roxmltree::ParsingOptions {
        allow_dtd: true,
        ..Default::default()
    };
    roxmltree::Document::parse_with_options(text, options).map_err(|error| error.to_string())
}

/// At least as many bytes as what the entity references in `text` stand for
fn expanded(text: &str) -> usize {
    let values = entities(text);
    if values.is_empty() {
        return 0;
    }
    let mut known = HashMap::new();
    let total = references(text).map(|name| size_of(name, &values, &mut known));
    total.fold(0, usize::saturating_add)
}

/// What may be a declaration of an entity in `text`: all the values there are for a name
fn entities(text: &str) -> HashMap<&str, Vec<&str>> {
    let mut out: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut rest = text;
    while let Some((_, after)) = rest.split_once("<!ENTITY") {
        rest = after;
        let after = after.trim_start_matches(SPACES);
        let after = after.strip_prefix('%').unwrap_or(after);
        let after = after.trim_start_matches(SPACES);
        // (the rest are in no name: what is not a declaration ends before the next one)
        let end = after
            .find(|c: char| SPACES.contains(&c) || matches!(c, '"' | '\'' | '<' | '>' | '&' | '%'));
        let (name, after) = after.split_at(end.unwrap_or(after.len()));
        let after = after.trim_start_matches(SPACES);
        // one without quotes is external, which nothing is read for
        let Some(quote) = after.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
            continue;
        };
        let value = &after[1..];
        let value = value.split_once(quote).map_or(value, |(value, _)| value);
        out.entry(name).or_default().push(value);
    }
    out
}

/// The names of the entities referred to in `text`
fn references(text: &str) -> impl Iterator<Item = &str> {
    text.split('&').skip(1).filter_map(|after| {
        let (name, _) = after.split_once(';')?;
        (!name.starts_with('#')).then_some(name)
    })
}

/// How many bytes the entity `name` stands for. One in itself is without end: such a text is no XML, and where
/// that is only so because more than one value was found for a name, what is in it could not be told
fn size_of<'a>(
    name: &'a str,
    values: &HashMap<&'a str, Vec<&'a str>>,
    known: &mut HashMap<&'a str, usize>,
) -> usize {
    struct Open<'a> {
        name: &'a str,
        /// the references in it that are not counted yet
        within: Vec<&'a str>,
        size: usize,
    }
    let open = |name: &'a str| {
        let values = values.get(name)?;
        Some(Open {
            name,
            within: values.iter().flat_map(|v| references(v)).collect(),
            size: values.iter().map(|v| v.len()).sum(),
        })
    };
    if let Some(size) = known.get(name) {
        return *size;
    }
    let mut path: Vec<Open<'a>> = Vec::new();
    let Some(entity) = open(name) else {
        return 0;
    };
    known.insert(name, usize::MAX);
    path.push(entity);
    let mut done = 0;
    while let Some(top) = path.last_mut() {
        let Some(next) = top.within.pop() else {
            done = top.size;
            known.insert(top.name, done);
            path.pop();
            if let Some(around) = path.last_mut() {
                around.size = around.size.saturating_add(done);
            }
            continue;
        };
        if let Some(size) = known.get(next) {
            top.size = top.size.saturating_add(*size);
            continue;
        }
        match open(next) {
            // until it is known
            Some(entity) => {
                known.insert(next, usize::MAX);
                path.push(entity);
            }
            None => {
                known.insert(next, 0);
            }
        }
    }
    done
}

/// At least as much as [`MOST_RESOLVED`] is of, `expanded` bytes of `text` being from entities
fn resolved(text: &str, expanded: usize) -> usize {
    const XMLNS: &str = "xmlns";
    let mut names = HashSet::new();
    let mut elements = expanded / XMLNS.len();
    // an element may declare the default one again and again, and all of them are kept
    let mut defaults = 0;
    let (mut most_attributes, mut compared) = (0, 0_usize);
    for tag in text.split('<') {
        let attributes = tag.bytes().filter(|b| *b == b'=').count();
        most_attributes = attributes.max(most_attributes);
        compared = compared.saturating_add(attributes.saturating_mul(attributes));
        let mut declared = tag.split(XMLNS).skip(1).peekable();
        elements += usize::from(declared.peek().is_some());
        let mut own = 0;
        for after in declared {
            let end = after.find(|c: char| c == '=' || c.is_ascii_whitespace());
            names.insert(&after[..end.unwrap_or(after.len())]);
            own += usize::from(!after.starts_with(':'));
        }
        defaults = own.max(defaults);
    }
    // (a tag in an entity is there as often as that is)
    let compared = compared.saturating_add(expanded.saturating_mul(most_attributes));
    let in_scope = names.len() + defaults;
    // every element has a name, and so may an attribute with a prefix
    let looked_up = text.bytes().filter(|b| matches!(b, b'<' | b':')).count() + expanded;
    let declared = elements.saturating_mul(in_scope);
    let resolved = in_scope.saturating_mul(declared.saturating_add(looked_up));
    resolved.saturating_add(compared)
}

fn name(prefix: Option<&str>, namespace: Option<&str>, local: &str) -> QualName {
    QualName::new(
        prefix.map(Prefix::from),
        namespace.map_or(ns!(), Namespace::from),
        LocalName::from(local),
    )
}

fn attributes(node: roxmltree::Node<'_, '_>) -> Vec<Attribute> {
    // what is declared twice is kept once, and most elements declare nothing
    let around = node.parent_element();
    let inherits = around.is_some_and(|p| {
        let (mut own, mut known) = (node.namespaces(), p.namespaces());
        loop {
            match (own.next(), known.next()) {
                (None, None) => return true,
                (Some(a), Some(b)) if std::ptr::eq(a, b) => {}
                _ => return false,
            }
        }
    });
    let known: HashSet<*const roxmltree::Namespace<'_>> = match around {
        Some(around) if !inherits => around.namespaces().map(std::ptr::from_ref).collect(),
        _ => HashSet::new(),
    };
    let declared = node.namespaces().filter(|ns| {
        !inherits && ns.name() != Some("xml") && !known.contains(&std::ptr::from_ref(*ns))
    });
    let declared = declared.map(|ns| Attribute {
        name: match ns.name() {
            Some(prefix) => name(Some("xmlns"), Some(XMLNS), prefix),
            None => name(None, Some(XMLNS), "xmlns"),
        },
        value: ns.uri().to_owned(),
    });
    let own = node.attributes().map(|a| Attribute {
        name: name(
            a.namespace().and_then(|uri| node.lookup_prefix(uri)),
            a.namespace(),
            a.name(),
        ),
        value: a.value().to_owned(),
    });
    declared.chain(own).collect()
}

/// Puts `node` and what is in it at the end of `parent`, but for what is more than `deepest` elements
/// down; how many nodes that is
pub(super) fn append(
    to: &mut DocumentMutator<'_>,
    parent: NodeId,
    node: roxmltree::Node<'_, '_>,
    deepest: usize,
) -> usize {
    let mut open = vec![(parent, node, 0)];
    let mut count = 0;
    while let Some((parent, node, depth)) = open.pop() {
        if let Some(text) = node.is_text().then(|| node.text()).flatten() {
            let text = to.create_text_node(text);
            to.append_children(parent, &[text]);
            count += 1;
        }
        if !node.is_element() || depth >= deepest {
            continue;
        }
        let tag = node.tag_name();
        let element = to.create_element(name(None, tag.namespace(), tag.name()), attributes(node));
        to.append_children(parent, &[element]);
        count += 1;
        let first = open.len();
        open.extend(node.children().map(|child| (element, child, depth + 1)));
        open[first..].reverse();
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entities_may_not_stand_for_much_more_than_there_is() {
        let doctype = |values: &str| format!("<!DOCTYPE svg [{values}]>");
        let small = doctype("<!ENTITY ns 'http://www.w3.org/2000/svg'><!ENTITY s \"<g/>\">");
        let small = format!("{small}<svg xmlns='&ns;'>&s;&s;&amp;&#38;</svg>");
        let parsed = parse(&small).unwrap();
        assert_eq!(
            parsed
                .descendants()
                .filter(|n| n.has_tag_name((SVG, "g")))
                .count(),
            2
        );
        assert!((33..50).contains(&expanded(&small)), "{}", expanded(&small));

        let long = "x".repeat(4096);
        let many = "&a;".repeat(250);
        for values in [
            format!("<!ENTITY a '{long}'><!ENTITY b '{many}'>"),
            // the first one of a name counts, and one in a comment is none
            format!("<!-- <!ENTITY a ''> --><!ENTITY a '{long}'><!ENTITY b '{many}'>"),
            format!("<!ENTITY b '{many}'><!ENTITY\n a\n\"{long}\">"),
        ] {
            let text = |times| format!("{}<svg>{}</svg>", doctype(&values), "&b;".repeat(times));
            assert!(parse(&text(0)).is_ok());
            assert!(parse(&text(2)).unwrap_err().contains("entities"));
        }
        // each in the next, and one in itself
        let chain = (0..40).map(|i| format!("<!ENTITY e{} '&e{i};&e{i};'>", i + 1));
        let chain = doctype(&format!("<!ENTITY e0 'x'>{}", chain.collect::<String>()));
        assert!(parse(&format!("{chain}<svg>&e40;</svg>")).is_err());
        let round = doctype("<!ENTITY a '&b;'><!ENTITY b '&a;&a;'>");
        assert!(parse(&format!("{round}<svg>&a;</svg>")).is_err());
        // a round that is only there with the second value of a name, which does not count
        let hidden = doctype(&format!(
            "<!ENTITY a '{long}'><!ENTITY b '{many}'><!ENTITY a '&b;'>"
        ));
        assert!(expanded(&format!("{hidden}<svg>&a;&b;&b;</svg>")) > MOST_EXPANDED);
        assert!(parse(&format!("{hidden}<svg>&a;&b;&b;</svg>")).is_err());
        // a name may start with what is a space elsewhere
        let odd = doctype(&format!(
            "<!ENTITY \u{1680}a '{long}'><!ENTITY b '{}'>",
            "&\u{1680}a;".repeat(250)
        ));
        assert!(
            parse(&format!("{odd}<svg>&b;&b;</svg>"))
                .unwrap_err()
                .contains("entities")
        );
        // entities there are none of are the parser's to tell
        assert_eq!(expanded(&format!("{small}&none;")), expanded(&small));
    }

    #[test]
    fn looking_for_entities_takes_time_by_the_length() {
        let start = std::time::Instant::now();
        for many in ["<!ENTITY", "<!ENTITY a", "<!ENTITY a '", "<!ENTITY a \"&a"] {
            entities(&many.repeat(400_000));
        }
        // (minutes when each goes to the end)
        assert!(start.elapsed().as_secs() < 20);
    }

    #[test]
    fn namespaces_may_not_be_too_many_in_each_other() {
        let root = |n: usize| {
            (0..n)
                .map(|i| format!(" xmlns:a{i}='u{i}'"))
                .collect::<String>()
        };
        let child = "<g xmlns='http://www.w3.org/1999/xhtml'/>";
        assert!(parse(&format!("<svg{}>{}</svg>", root(10), child.repeat(5000))).is_ok());
        assert!(parse(&format!("<svg{}>{}</svg>", root(3000), "<g/>".repeat(20))).is_ok());
        assert!(parse(&format!("<svg{}>{}</svg>", root(1000), child.repeat(2000))).is_err());
        // names are looked up among all of them, declaring none
        let named = "<a0:g a1:h=''/>";
        assert!(parse(&format!("<svg{}>{}</svg>", root(12), named.repeat(20_000))).is_ok());
        assert!(
            parse(&format!(
                "<svg{}>{}</svg>",
                root(3000),
                named.repeat(30_000)
            ))
            .is_err()
        );
        // the parser takes the default one many times over
        let defaults = " xmlns='u'".repeat(20_000);
        let text = format!(
            "<svg{defaults} xmlns:a0='u' xmlns:a1='v'>{}</svg>",
            named.repeat(20_000)
        );
        assert!(parse(&text).unwrap_err().contains("namespaces"));
    }

    #[test]
    fn an_element_may_not_have_too_many_attributes() {
        let element = |n: usize| {
            let attributes: String = (0..n).map(|i| format!(" a{i}=''")).collect();
            format!("<svg{attributes}/>")
        };
        assert!(parse(&element(2_000)).is_ok());
        assert!(parse(&element(40_000)).unwrap_err().contains("attributes"));
        let url = format!("<svg><path d='{}'/></svg>", "=".repeat(10_000));
        assert!(parse(&url).is_ok());
    }

    const SVG: &str = "http://www.w3.org/2000/svg";
}
