//! XML into a document

use markup5ever::{LocalName, Namespace, Prefix, QualName, ns};
use usvg::roxmltree;

use crate::{Attribute, DocumentMutator, NodeId};

const XMLNS: &str = "http://www.w3.org/2000/xmlns/";

fn name(prefix: Option<&str>, namespace: Option<&str>, local: &str) -> QualName {
    QualName::new(
        prefix.map(Prefix::from),
        namespace.map_or(ns!(), Namespace::from),
        LocalName::from(local),
    )
}

fn attributes(node: roxmltree::Node<'_, '_>) -> Vec<Attribute> {
    let around = node.parent_element();
    let declared = node.namespaces().filter(|ns| {
        ns.name() != Some("xml") && around.is_none_or(|p| !p.namespaces().any(|known| known == *ns))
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
