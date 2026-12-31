//! acrender: the styles of a standalone document: one that is never displayed but whose styles are
//! read, such as the scratch document an editor parses pasted markup into to inline the markup's
//! own style sheets (Chrome's staging document for pasted markup). Its tree is held in this
//! document's node tree under a node standing in for it, outside the document, so this document's
//! sheets never style it; [`BaseDocument::set_standalone_document`] gives it an acss engine of its
//! own: this document's user-agent sheets (with the quirks one in quirks mode), the `<style>`
//! sheets of its own tree, and a device of its own size. The engine is built when one of its
//! styles is read and dropped at the next change to the node tree, so a document that is changed
//! and read in turn costs one build per read after a change.

use std::sync::Arc;

use acss::{ComputedStyle, Host};
use markup5ever::{local_name, ns};

use super::quirks::QUIRKS_CSS;
use super::{Facts, element_state, id, plain_attr};
use crate::hints::Hints;
use crate::node::NodeData;
use crate::{BaseDocument, NodeId};

/// acrender: how a standalone document is styled (see [`BaseDocument::set_standalone_document`])
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StandaloneStyle {
    /// The width and height, in CSS pixels, its media queries and viewport units see
    pub viewport: (f32, f32),
    /// Whether it is in quirks mode, which adds the quirks user-agent sheet
    pub quirks: bool,
}

/// A standalone document: how it is styled, and its engine since the last change
pub(crate) struct Standalone {
    style: StandaloneStyle,
    engine: Option<acss::Engine>,
}

/// acss's view of a standalone document: the elements under its root, the first of the root's
/// element children being its document element; the rest is read as for this document
struct StandaloneFacts<'a> {
    doc: &'a BaseDocument,
    facts: Facts<'a>,
    root: NodeId,
}

impl StandaloneFacts<'_> {
    fn element_children(&self, node: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        self.doc
            .nodes
            .get(node)
            .into_iter()
            .flat_map(|n| n.dom_children().iter().copied())
            .filter(|c| self.doc.acss_is_element(*c))
    }

    /// The elements under the root, in tree order
    fn elements_in_order(&self) -> Vec<NodeId> {
        let mut out = Vec::new();
        let mut stack: Vec<NodeId> = self.element_children(self.root).collect();
        stack.reverse();
        while let Some(node) = stack.pop() {
            out.push(node);
            let at = stack.len();
            let shadow = self.doc.nodes.get(node).and_then(|n| n.shadow_root());
            stack.extend(
                shadow
                    .into_iter()
                    .flat_map(|root| self.element_children(root)),
            );
            stack.extend(self.element_children(node));
            stack[at..].reverse();
        }
        out
    }
}

impl Host for StandaloneFacts<'_> {
    fn font_metrics(&self, face: &acss::FontFace, size: f32) -> Option<acss::FontMetrics> {
        self.facts.font_metrics(face, size)
    }

    fn document_element(&self) -> Option<acss::NodeId> {
        self.element_children(self.root).next().map(id)
    }

    fn elements(&self) -> Vec<acss::NodeId> {
        self.elements_in_order().into_iter().map(id).collect()
    }

    fn element(&self, node: acss::NodeId) -> Option<acss::ElementFacts<'_>> {
        self.facts.element(node)
    }

    fn children(&self, node: acss::NodeId) -> Vec<acss::NodeId> {
        self.facts.children(node)
    }

    fn attr(&self, node: acss::NodeId, namespace: Option<&str>, local: &str) -> Option<&str> {
        self.facts.attr(node, namespace, local)
    }

    fn in_xml_document(&self, node: acss::NodeId) -> bool {
        self.facts.in_xml_document(node)
    }

    fn shadow_children(&self, host: acss::NodeId) -> Option<Vec<acss::NodeId>> {
        self.facts.shadow_children(host)
    }

    fn assigned(&self, slot: acss::NodeId) -> Option<Vec<acss::NodeId>> {
        self.facts.assigned(slot)
    }

    fn default_language(&self) -> Option<&str> {
        self.facts.default_language()
    }

    fn auto_direction(&self, node: acss::NodeId) -> Option<acss::properties::keywords::Direction> {
        self.facts.auto_direction(node)
    }
}

impl BaseDocument {
    /// acrender: style the tree under `root` as a standalone document styled as `style` says
    /// (`Some`), or no longer (`None`). `root` stands in for the document: its children are the
    /// document's, the first element among them its document element, and it is not styled
    /// itself. The tree must stay out of this document (no style of this document reaches it,
    /// nor any of its sheets this document); [`resolved_style_value`](Self::resolved_style_value)
    /// and [`computed_style`](Self::computed_style) answer for its elements from its own styles.
    /// The registration ends when `root` leaves the node tree.
    pub fn set_standalone_document(&mut self, root: NodeId, style: Option<StandaloneStyle>) {
        let documents = self.acss.standalone.get_mut();
        match style {
            Some(style) if documents.get(&root).is_some_and(|d| d.style == style) => {}
            Some(style) => {
                documents.insert(
                    root,
                    Standalone {
                        style,
                        engine: None,
                    },
                );
            }
            None => {
                documents.remove(&root);
            }
        }
    }

    /// acrender: the root of the standalone document `node` is in (at or under that root)
    pub fn standalone_root(&self, node: NodeId) -> Option<NodeId> {
        let documents = self.acss.standalone.borrow();
        if documents.is_empty() {
            return None;
        }
        let mut cursor = Some(node);
        while let Some(current) = cursor {
            if documents.contains_key(&current) {
                return Some(current);
            }
            cursor = self.nodes.get(current)?.parent_or_host();
        }
        None
    }

    /// acrender: the node tree changed: the standalone documents' styles are worked out anew when
    /// next read. A root that left the tree (`gone`) is no longer a standalone document
    pub(super) fn acss_standalone_changed(&mut self, gone: Option<NodeId>) {
        let documents = self.acss.standalone.get_mut();
        if documents.is_empty() {
            return;
        }
        if let Some(gone) = gone {
            documents.remove(&gone);
        }
        for document in documents.values_mut() {
            document.engine = None;
        }
    }

    /// acrender: the computed style of `node`, an element (or the `::before` / `::after` box of
    /// one) of this document or of a standalone document: the one stored by the last restyle, or
    /// one computed on demand for an element in a `display: none` subtree; `None` for other nodes
    /// and for elements of no document
    pub fn computed_style(&self, node: NodeId) -> Option<Arc<ComputedStyle>> {
        let n = self.nodes.get(node)?;
        if n.flags.is_in_document() {
            return self
                .acss_answer_inputs(n)
                .map(|(inputs, _)| inputs.into_style());
        }
        self.standalone_style(node)
    }

    /// acrender: whether no declaration gives the element `node` (of this document or of a
    /// standalone one) its value of the longhand `name`: neither the element nor, for an inherited
    /// property, an ancestor it inherits the value from declares it, so it is the property's
    /// initial value. `false` for other nodes and names
    pub fn value_undeclared(&self, node: NodeId, name: &str) -> bool {
        let mut cursor = Some(node);
        while let Some(at) = cursor.filter(|&at| self.acss_is_element(at)) {
            let source = match self.standalone_root(at) {
                Some(root) => self
                    .with_standalone_engine(root, |engine, facts| {
                        engine.value_source(facts, id(at), None, name)
                    })
                    .flatten(),
                None if self.nodes[at].flags.is_in_document() => self
                    .acss
                    .engine
                    .borrow_mut()
                    .value_source(&Facts(self), id(at), None, name),
                None => None,
            };
            match source {
                Some(acss::ValueSource::Initial) => return true,
                Some(acss::ValueSource::Inherited) => cursor = self.nodes[at].parent,
                _ => return false,
            }
        }
        false
    }

    /// acrender: whether `query` matches the device of the standalone document whose root is
    /// `root` (`false` when it is not one)
    pub fn standalone_media_matches(&self, root: NodeId, query: &str) -> bool {
        self.with_standalone_engine(root, |engine, _| engine.media_matches(query))
            .unwrap_or(false)
    }

    /// The style of `node`, an element of a standalone document
    pub(crate) fn standalone_style(&self, node: NodeId) -> Option<Arc<ComputedStyle>> {
        if !self.acss_is_element(node) {
            return None;
        }
        let root = self.standalone_root(node)?;
        self.with_standalone_engine(root, |engine, facts| {
            let node = id(node);
            engine
                .style(node)
                .or_else(|| engine.style_of_undisplayed(facts, node))
        })
        .flatten()
    }

    /// Run `read` with the engine of the standalone document whose root is `root`, built first
    /// when the tree changed since it last was
    fn with_standalone_engine<R>(
        &self,
        root: NodeId,
        read: impl FnOnce(&mut acss::Engine, &StandaloneFacts<'_>) -> R,
    ) -> Option<R> {
        let mut documents = self.acss.standalone.borrow_mut();
        let document = documents.get_mut(&root)?;
        let facts = StandaloneFacts {
            doc: self,
            facts: Facts(self),
            root,
        };
        let engine = match &mut document.engine {
            Some(engine) => engine,
            empty => empty.insert(self.standalone_engine(&facts, document.style)),
        };
        Some(read(engine, &facts))
    }

    /// A new engine for the standalone document `facts` reads, restyled
    fn standalone_engine(
        &self,
        facts: &StandaloneFacts<'_>,
        style: StandaloneStyle,
    ) -> acss::Engine {
        let mut engine = match &self.acss.ua {
            Some(ua) => acss::Engine::with_shared(ua.shared()),
            None => acss::Engine::new(),
        };
        engine.set_quirks_mode(style.quirks);
        let shared = self.acss.ua.as_ref().map_or(&[][..], |ua| ua.sheets());
        for (sheet, _) in &self.ua_sheets {
            if !shared.contains(sheet) {
                engine.add_sheet(sheet.text(), acss::Origin::UserAgent, "", None);
            }
        }
        if style.quirks {
            engine.add_sheet(QUIRKS_CSS, acss::Origin::UserAgent, "", None);
        }
        engine.set_device(acss::Device {
            width: style.viewport.0,
            height: style.viewport.1,
            ..acss::Device::default()
        });
        let elements = facts.elements_in_order();
        for &node in &elements {
            let Some(n) = self.nodes.get(node) else {
                continue;
            };
            let NodeData::Element(data) = &n.data else {
                continue;
            };
            let key = id(node);
            let _ = engine.create(key, &data.name.ns, &data.name.local);
            let _ = engine.set_id(key, plain_attr(n, "id"));
            let _ = engine.set_classes(key, plain_attr(n, "class"));
            let _ = engine.replace_state(key, element_state(data));
            for a in data.attrs() {
                let _ = engine.attribute_changed(key, &a.name.ns, &a.name.local, None, Some(""));
            }
            for (ns, state) in super::custom_states(data) {
                let _ = engine.attribute_changed(key, ns, state, None, Some(""));
            }
            if n.flags.in_xml_document() {
                let _ = engine.set_xml_document(key, true);
            }
            let _ = engine.set_text_children(key, self.acss_text_count(node));
            let hints = crate::hints::presentational_hints(
                data,
                self.acss_cell_table(node),
                self.dimension_source(data),
            );
            match self.with_hints_of_the_frame(node, hints) {
                Hints::Html(text) if !text.is_empty() => {
                    let _ = engine.set_hints(key, Some(&text));
                }
                Hints::Svg(attributes) if !attributes.is_empty() => {
                    let attributes: Vec<(&str, &str)> = attributes
                        .iter()
                        .map(|(name, value)| (*name, value.as_str()))
                        .collect();
                    let _ = engine.set_presentation_attributes(key, &attributes);
                }
                _ => {}
            }
            let inline = data
                .attr(local_name!("style"))
                .map(str::trim)
                .unwrap_or_default();
            if !inline.is_empty() {
                let _ = engine.set_inline_style(key, Some(inline));
            }
        }
        let _ = engine.set_document_element(facts.document_element());
        for &node in &elements {
            if let Some(parent) = self.nodes.get(node).and_then(|n| n.dom_parent())
                && parent != facts.root
            {
                let _ = match self.nodes[parent].shadow_host() {
                    Some(host) => engine.insert_shadow(id(node), id(host), None),
                    None => engine.insert(id(node), id(parent), None),
                };
            }
        }
        for &node in &elements {
            if let Some(given) = facts.assigned(id(node)) {
                let _ = engine.set_assigned(id(node), Some(&given));
            }
        }
        for &node in &elements {
            let n = &self.nodes[node];
            let Some(data) = n.element_data() else {
                continue;
            };
            if data.name.local != local_name!("style")
                || !matches!(data.name.ns, ns!(html) | ns!(svg))
            {
                continue;
            }
            let setup = acss::SheetSetup {
                base_url: None,
                scope_root: n
                    .dom_parent()
                    .map(|p| self.nodes[p].shadow_host().unwrap_or(p))
                    .filter(|&p| p != facts.root)
                    .map(id),
                tree: self.shadow_host_of(node).map(id),
                disabled: false,
            };
            let media = data.attr(local_name!("media")).unwrap_or_default();
            engine.add_sheet_with(
                &n.child_text_content(),
                acss::Origin::Author,
                media,
                None,
                setup,
            );
        }
        engine.restyle(facts);
        engine
    }
}

#[cfg(test)]
mod tests {
    use markup5ever::local_name;

    use super::StandaloneStyle;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};

    /// Chrome's staging document for pasted markup: an 800×600 frame, in quirks mode
    const STAGING: StandaloneStyle = StandaloneStyle {
        viewport: (800.0, 600.0),
        quirks: true,
    };

    fn page(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(1280, 900, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc: BaseDocument = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    /// The first element named `name` at or under `root`, in tree order
    fn find(doc: &BaseDocument, root: NodeId, name: &str) -> NodeId {
        let mut stack = vec![root];
        while let Some(node) = stack.pop() {
            let n = &doc.nodes[node];
            if n.element_data()
                .is_some_and(|e| &*e.name.local == name || e.attr(local_name!("id")) == Some(name))
            {
                return node;
            }
            stack.extend(n.children.iter().rev().copied());
        }
        panic!("no {name}")
    }

    fn staged(doc: &mut BaseDocument, markup: &str) -> NodeId {
        let root = crate::test_html::load_detached(doc, markup);
        doc.set_standalone_document(root, Some(STAGING));
        root
    }

    /// The body of a staging document takes the rules of its own sheets, which reach neither the
    /// page nor a document that is not standalone; the page's sheets do not reach it
    #[test]
    fn a_standalone_document_is_styled_by_its_own_sheets_alone() {
        let mut doc =
            page("<style>p { color: blue } body { font-style: italic }</style><p id=main>x</p>");
        let markup = "<style>body { color: red; font-weight: bold }</style><p>x <b>y</b></p>";
        let root = staged(&mut doc, markup);
        let other = crate::test_html::load_detached(&mut doc, markup);
        doc.resolve(0.0);
        let (body, p) = (find(&doc, root, "body"), find(&doc, root, "p"));
        assert_eq!(doc.resolved_style_value(body, "color"), "rgb(255, 0, 0)");
        assert_eq!(doc.resolved_style_value(body, "font-weight"), "700");
        assert_eq!(doc.resolved_style_value(body, "font-style"), "normal");
        assert_eq!(doc.resolved_style_value(p, "color"), "rgb(255, 0, 0)");
        assert_eq!(doc.resolved_style_value(p, "display"), "block");
        let main = find(&doc, doc.root_node().id, "main");
        assert_eq!(doc.resolved_style_value(main, "color"), "rgb(0, 0, 255)");
        assert_eq!(doc.resolved_style_value(main, "font-weight"), "400");
        // as Chrome's getComputedStyle of an element in a document from createHTMLDocument
        assert_eq!(
            doc.resolved_style_value(find(&doc, other, "body"), "color"),
            ""
        );
        assert!(doc.computed_style(find(&doc, other, "p")).is_none());
    }

    /// The UA sheet hides the head and its sheets; their styles are worked out on demand
    #[test]
    fn undisplayed_elements_of_a_standalone_document_have_styles() {
        let mut doc = page("");
        let root = staged(
            &mut doc,
            "<style>html { color: red }</style><p hidden>x</p>",
        );
        let (style, p) = (find(&doc, root, "style"), find(&doc, root, "p"));
        assert_eq!(doc.resolved_style_value(style, "display"), "none");
        assert_eq!(doc.resolved_style_value(style, "color"), "rgb(255, 0, 0)");
        assert_eq!(doc.resolved_style_value(p, "display"), "none");
        assert_eq!(doc.resolved_style_value(p, "color"), "rgb(255, 0, 0)");
    }

    /// Media queries and viewport units see the standalone document's viewport, not the page's
    /// (Chrome 159 pastes `@media (max-width: 1000px) { body { color: red } }` red and `body {
    /// font-size: 1vw }` as 8px)
    #[test]
    fn a_standalone_document_has_a_viewport_of_its_own() {
        let mut doc = page("");
        let root = staged(
            &mut doc,
            "<style>@media (min-width: 1000px) { body { color: red } } \
             @media (min-height: 500px) and (max-height: 700px) { body { font-weight: bold } } \
             body { font-size: 1vw }</style>x",
        );
        let body = find(&doc, root, "body");
        assert_eq!(doc.resolved_style_value(body, "color"), "rgb(0, 0, 0)");
        assert_eq!(doc.resolved_style_value(body, "font-weight"), "700");
        assert_eq!(doc.resolved_style_value(body, "font-size"), "8px");
        assert!(doc.standalone_media_matches(root, "(max-width: 800px) and (min-width: 800px)"));
        assert!(!doc.standalone_media_matches(root, "(min-width: 1280px)"));
        assert!(doc.media_matches_now("(min-width: 1280px)"));
    }

    /// Chrome 159 in quirks mode: a table under `font: italic small-caps bold 20px/30px serif;
    /// white-space: pre; text-align: right` is 400, normal, 16px, start; a form's block-end
    /// margin is 1em; text inputs and textareas size their border box; an image floated by
    /// `align` keeps 3px off the text
    #[test]
    fn quirks_mode_adds_the_quirks_sheet() {
        let markup = "<div style=\"font: italic small-caps bold 20px/30px serif; white-space: pre; text-align: right\">\
                      <table id=t><tr><td>x</td></tr></table><form id=f></form><input id=i><input id=im type=IMAGE>\
                      <textarea id=ta></textarea><img id=l align=LEFT><img id=r align=right></div>";
        let mut doc = page("");
        let root = staged(&mut doc, markup);
        let value = |doc: &BaseDocument, id: &str, name: &str| {
            doc.resolved_style_value(find(doc, root, id), name)
        };
        for (name, chrome) in [
            ("white-space-collapse", "collapse"),
            ("text-wrap-mode", "wrap"),
            ("line-height", "normal"),
            ("font-weight", "400"),
            ("font-size", "16px"),
            ("font-variant-caps", "normal"),
            ("font-style", "normal"),
            ("text-align", "start"),
        ] {
            assert_eq!(value(&doc, "t", name), chrome, "table {name}");
        }
        assert_eq!(value(&doc, "f", "margin-bottom"), "20px");
        assert_eq!(value(&doc, "i", "box-sizing"), "border-box");
        assert_eq!(value(&doc, "im", "box-sizing"), "content-box");
        assert_eq!(value(&doc, "ta", "box-sizing"), "border-box");
        assert_eq!(value(&doc, "l", "margin-right"), "3px");
        assert_eq!(value(&doc, "r", "margin-left"), "3px");
        let standards = crate::test_html::load_detached(&mut doc, markup);
        doc.set_standalone_document(
            standards,
            Some(StandaloneStyle {
                quirks: false,
                ..STAGING
            }),
        );
        assert_eq!(
            doc.resolved_style_value(find(&doc, standards, "t"), "font-weight"),
            "700"
        );
        assert_eq!(
            doc.resolved_style_value(find(&doc, standards, "f"), "margin-bottom"),
            "0px"
        );
    }

    /// A font family no declaration sets is the initial one, which Chrome 159's staging document
    /// leaves empty (pasting `<style>p {}</style>x` into a monospace editor adds no font-family,
    /// while `body { font-family: serif }` adds `serif` and a `<pre>` takes the UA's monospace)
    #[test]
    fn values_no_declaration_gives_are_told_apart() {
        let mut doc = page(
            "<style>p { font-family: serif }</style><p id=main><i id=em>x</i></p><b id=plain>y</b>",
        );
        let root = staged(
            &mut doc,
            "<style>p { margin: 0 }</style><p>x</p><pre>y</pre>",
        );
        let declared = staged(&mut doc, "<style>body { font-family: serif }</style>x");
        let (body, p, pre) = (
            find(&doc, root, "body"),
            find(&doc, root, "p"),
            find(&doc, root, "pre"),
        );
        assert!(doc.value_undeclared(body, "font-family"));
        assert!(doc.value_undeclared(p, "font-family"));
        assert!(!doc.value_undeclared(pre, "font-family"));
        assert!(!doc.value_undeclared(p, "margin-top"));
        assert!(!doc.value_undeclared(find(&doc, declared, "body"), "font-family"));
        let main = doc.root_node().id;
        assert!(!doc.value_undeclared(find(&doc, main, "em"), "font-family"));
        assert!(doc.value_undeclared(find(&doc, main, "plain"), "font-family"));
        assert!(!doc.value_undeclared(find(&doc, main, "plain"), "font-weight"));
        assert!(!doc.value_undeclared(body, "no-such-property"));
    }

    /// A change to the tree (a sheet's text, an attribute, a move) shows in the styles read
    /// next; the registration ends when asked and when the root leaves the tree
    #[test]
    fn a_standalone_document_follows_its_changes() {
        let mut doc = page("");
        let root = staged(
            &mut doc,
            "<style>p { color: red }</style><p>x</p><div>y</div>",
        );
        let (style, p, div) = (
            find(&doc, root, "style"),
            find(&doc, root, "p"),
            find(&doc, root, "div"),
        );
        assert_eq!(doc.resolved_style_value(p, "color"), "rgb(255, 0, 0)");
        let text = doc.nodes[style].children[0];
        doc.mutate()
            .set_node_text(text, "p { color: lime } .k { font-weight: bold }");
        assert_eq!(doc.resolved_style_value(p, "color"), "rgb(0, 255, 0)");
        doc.mutate()
            .set_attribute(div, crate::qual_name!("class"), "k");
        assert_eq!(doc.resolved_style_value(div, "font-weight"), "700");
        doc.mutate().append_children(p, &[div]);
        assert_eq!(doc.resolved_style_value(div, "color"), "rgb(0, 255, 0)");
        doc.set_standalone_document(root, None);
        assert_eq!(doc.resolved_style_value(p, "color"), "");
        doc.set_standalone_document(root, Some(STAGING));
        assert_eq!(doc.resolved_style_value(p, "color"), "rgb(0, 255, 0)");
        doc.mutate().remove_and_drop_node(root);
        assert!(doc.acss.standalone.borrow().is_empty());
    }
}
