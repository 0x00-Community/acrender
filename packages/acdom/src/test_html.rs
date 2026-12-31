//! acrender: loads HTML text into a [`BaseDocument`] for tests (html5ever straight into the
//! mutator; blitz-dom has no parser of its own). [`load_page`] also inlines the page's local
//! `<link rel=stylesheet>` sheets, as the frozen judge pages (acss `scripts/judge/freeze.ts`)
//! link theirs from `/assets/`.

use std::borrow::Cow;
use std::cell::{Ref, RefCell};

use html5ever::interface::{ElementFlags, NodeOrText, QuirksMode, TreeSink};
use html5ever::tendril::{StrTendril, TendrilSink};

use crate::node::Attribute;
use crate::{BaseDocument, DocumentConfig, DocumentMutator, NodeId, QualName};

struct Sink<'a, 'd> {
    m: RefCell<&'a mut DocumentMutator<'d>>,
    document: NodeId,
    in_mode: bool,
}

fn attrs(attrs: Vec<html5ever::Attribute>) -> Vec<Attribute> {
    attrs
        .into_iter()
        .map(|a| Attribute {
            name: a.name,
            value: a.value.to_string(),
        })
        .collect()
}

impl<'a, 'd> TreeSink for Sink<'a, 'd> {
    type Output = ();
    type Handle = NodeId;
    type ElemName<'e>
        = Ref<'e, QualName>
    where
        Self: 'e;

    fn finish(self) {}
    fn parse_error(&self, _msg: Cow<'static, str>) {}
    fn get_document(&self) -> NodeId {
        self.document
    }
    fn elem_name<'e>(&'e self, target: &'e NodeId) -> Ref<'e, QualName> {
        Ref::map(self.m.borrow(), |m| m.element_name(*target).unwrap())
    }
    fn create_element(
        &self,
        name: QualName,
        a: Vec<html5ever::Attribute>,
        _flags: ElementFlags,
    ) -> NodeId {
        self.m.borrow_mut().create_element(name, attrs(a))
    }
    fn create_comment(&self, text: StrTendril) -> NodeId {
        self.m.borrow_mut().create_comment_node(&text)
    }
    fn create_pi(&self, _target: StrTendril, data: StrTendril) -> NodeId {
        self.m.borrow_mut().create_comment_node(&data)
    }
    fn append(&self, parent: &NodeId, child: NodeOrText<NodeId>) {
        let mut m = self.m.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => m.append_children(*parent, &[id]),
            NodeOrText::AppendText(text) => {
                let merged = m.last_child_id(*parent).is_some_and(|last| {
                    m.doc.get_node(last).is_some_and(|n| n.is_text_node())
                        && m.append_text_to_node(last, &text).is_ok()
                });
                if !merged {
                    let id = m.create_text_node(&text);
                    m.append_children(*parent, &[id]);
                }
            }
        }
    }
    fn append_before_sibling(&self, sibling: &NodeId, child: NodeOrText<NodeId>) {
        let mut m = self.m.borrow_mut();
        match child {
            NodeOrText::AppendNode(id) => m.insert_nodes_before(*sibling, &[id]),
            NodeOrText::AppendText(text) => {
                let id = m.create_text_node(&text);
                m.insert_nodes_before(*sibling, &[id]);
            }
        }
    }
    fn append_based_on_parent_node(
        &self,
        element: &NodeId,
        prev_element: &NodeId,
        child: NodeOrText<NodeId>,
    ) {
        let has_parent = self.m.borrow().node_has_parent(*element);
        if has_parent {
            self.append_before_sibling(element, child)
        } else {
            self.append(prev_element, child)
        }
    }
    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }
    fn get_template_contents(&self, target: &NodeId) -> NodeId {
        self.m.borrow_mut().template_contents(*target)
    }
    fn same_node(&self, x: &NodeId, y: &NodeId) -> bool {
        x == y
    }
    fn set_quirks_mode(&self, mode: QuirksMode) {
        if self.in_mode {
            let mut m = self.m.borrow_mut();
            m.doc.set_quirks_mode(mode == QuirksMode::Quirks);
            m.doc
                .set_limited_quirks_mode(mode == QuirksMode::LimitedQuirks);
        }
    }
    fn add_attrs_if_missing(&self, target: &NodeId, a: Vec<html5ever::Attribute>) {
        self.m.borrow_mut().add_attrs_if_missing(*target, attrs(a));
    }
    fn remove_from_parent(&self, target: &NodeId) {
        self.m.borrow_mut().remove_node(*target);
    }
    fn reparent_children(&self, node: &NodeId, new_parent: &NodeId) {
        self.m.borrow_mut().reparent_children(*node, *new_parent);
    }
}

/// A font context with no system fonts, only Go Mono (`assets/test-fonts`) as `sans-serif`,
/// `system-ui` and `monospace`, so that a test's lines break and measure alike on every machine.
/// The font is a subset: the test's text has to keep to its characters, ` ,.T` and
/// `abcdeghiklnorstux`
pub(crate) fn go_mono_font_ctx() -> parley::FontContext {
    font_ctx_of(&[GO_MONO])
}

/// A font context whose only font is part of Noto Sans CJK JP (an em wide, `halt` with half of that for
/// punctuation): it has `国（）「」。、：・“”a` and spaces, the ideographic one too
pub(crate) fn punctuation_font_ctx() -> parley::FontContext {
    font_ctx_of(&[PUNCTUATION])
}

/// Go Mono, and for what it does not have the font of [`punctuation_font_ctx`]
pub(crate) fn go_mono_and_cjk_font_ctx() -> parley::FontContext {
    font_ctx_of(&[GO_MONO, PUNCTUATION])
}

const GO_MONO: &[u8] = include_bytes!("../assets/test-fonts/go-mono.ttf");
/// A font made for the tests: `a` and `b` are as wide as an em, half (`hwid`) and a third (`twid`) of it
pub(crate) fn narrow_forms_font_ctx() -> parley::FontContext {
    font_ctx_of(&[NARROW_FORMS])
}

/// A font made for the tests of formulas, whose glyphs are all rectangles (`layout::math::tests`)
pub(crate) fn math_font_ctx() -> parley::FontContext {
    font_ctx_of(&[MATH])
}

const MATH: &[u8] = include_bytes!("../assets/test-fonts/math.ttf");
const NARROW_FORMS: &[u8] = include_bytes!("../assets/test-fonts/narrow-forms.ttf");
const PUNCTUATION: &[u8] = include_bytes!("../assets/test-fonts/noto-sans-cjk-punctuation.otf");

fn font_ctx_of(fonts: &[&'static [u8]]) -> parley::FontContext {
    use parley::fontique::{Blob, Collection, CollectionOptions, GenericFamily, SourceCache};
    let mut font_ctx = parley::FontContext {
        source_cache: SourceCache::new_shared(),
        collection: Collection::new(CollectionOptions {
            shared: false,
            system_fonts: false,
        }),
    };
    let mut registered = Vec::new();
    for font in fonts {
        let font = Blob::new(std::sync::Arc::new(*font) as _);
        registered.extend(font_ctx.collection.register_fonts(font, None));
    }
    for generic in [
        GenericFamily::Serif,
        GenericFamily::SansSerif,
        GenericFamily::SystemUi,
        GenericFamily::Monospace,
    ] {
        font_ctx
            .collection
            .set_generic_families(generic, registered.iter().map(|(id, _)| *id));
    }
    font_ctx
}

/// Parse `text` as an HTML document, in no-quirks mode whatever its doctype
pub(crate) fn load(text: &str, config: DocumentConfig) -> BaseDocument {
    parse(text, config, false)
}

/// Parse `text` as an HTML document in the mode its doctype gives it
pub(crate) fn load_in_mode(text: &str, config: DocumentConfig) -> BaseDocument {
    parse(text, config, true)
}

fn parse(text: &str, config: DocumentConfig, in_mode: bool) -> BaseDocument {
    let mut doc = BaseDocument::new(config);
    let document = doc.root_node().id;
    {
        let mut m = doc.mutate();
        let sink = Sink {
            m: RefCell::new(&mut m),
            document,
            in_mode,
        };
        html5ever::parse_document(sink, Default::default()).one(text);
    }
    doc
}

/// acrender: parse `text` as an HTML document into a new node of `doc` that stands in for that
/// document, outside `doc`'s own tree; returns that node
pub(crate) fn load_detached(doc: &mut BaseDocument, text: &str) -> NodeId {
    let mut m = doc.mutate();
    let holder = m.create_element(
        QualName::new(None, markup5ever::ns!(html), "x-document".into()),
        Vec::new(),
    );
    let sink = Sink {
        m: RefCell::new(&mut m),
        document: holder,
        in_mode: false,
    };
    html5ever::parse_document(sink, Default::default()).one(text);
    holder
}
