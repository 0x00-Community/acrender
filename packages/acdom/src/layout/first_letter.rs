//! acrender: `::first-letter` (css-pseudo-4 §2.3).
//!
//! The letter a block container styles, with the punctuation and white space around it, is taken out
//! of the text it is in and put in a box of its own right before that text: an inline element of the
//! text's lines, or a float. The page's tree does not have that box: [`Node::box_children`] gives the
//! children of a node with it, and [`NodeTree::text_in_lines`] what is left of the text.
//!
//! Which text has the letter follows from the whole block, so every resolve looks for it again before
//! the boxes are built ([`BaseDocument::resolve_first_letters`]), in the blocks acss has a style for.
//! What counts as the letter and what is looked through for it is as in Chrome 159.
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use acss::ComputedStyle;
use acss::properties::keywords::Float;
use icu_properties::props::{GeneralCategory, GeneralCategoryGroup};
use icu_segmenter::GraphemeClusterSegmenter;
use markup5ever::{local_name, ns};
use parley::WhiteSpaceCollapse;

use super::construct::{DUMMY_NAME, create_generated, flush_pseudo_elements};
use super::damage::ALL_DAMAGE;
use super::display::{DisplayInside, DisplayOutside};
use super::inline::{InitialLetter, initial_letter};
use super::replaced::is_inline_box_element;
use super::text_transform::GENERAL_CATEGORY;
use crate::node::TextNodeData;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, ElementData, Node, NodeData, NodeTree, acss_to_parley};

/// The first letter of a block, taken out of its text
#[derive(Clone, Copy)]
struct Letter {
    /// The block
    of: NodeId,
    boxed: NodeId,
    /// How much of the text is in the box
    len: usize,
}

#[derive(Default)]
pub(crate) struct FirstLetters {
    /// The elements acss has a `::first-letter` style for. One that is no longer in the tree is
    /// dropped by the next resolve
    blocks: HashSet<NodeId>,
    /// By the text the letter is in
    letters: HashMap<NodeId, Letter>,
    /// The text each box has the letter of
    texts: HashMap<NodeId, NodeId>,
    /// The boxes that are initial letters
    initial: HashMap<NodeId, InitialLetter>,
}

impl FirstLetters {
    /// The block whose first letter `boxed` is
    pub(crate) fn block_of(&self, boxed: NodeId) -> Option<NodeId> {
        Some(self.letters.get(self.texts.get(&boxed)?)?.of)
    }
}

impl NodeTree {
    /// What of the text node `node` is in its lines: not the letter that is in a box of its own
    pub(crate) fn text_in_lines<'a>(&self, node: NodeId, data: &'a TextNodeData) -> &'a str {
        let len = (self.first_letters.letters.get(&node)).map_or(0, |letter| letter.len);
        data.content.get(len..).unwrap_or_default()
    }

    /// The initial letter `boxed` is
    pub(crate) fn initial_letter(&self, boxed: NodeId) -> Option<&InitialLetter> {
        self.first_letters.initial.get(&boxed)
    }

    pub(crate) fn initial_letter_mut(&mut self, boxed: NodeId) -> Option<&mut InitialLetter> {
        self.first_letters.initial.get_mut(&boxed)
    }

    pub(crate) fn has_initial_letters(&self) -> bool {
        !self.first_letters.initial.is_empty()
    }

    /// See [`BaseDocument::first_letter_in`]
    pub(crate) fn first_letter_in(&self, text: NodeId) -> Option<(NodeId, usize)> {
        let letter = self.first_letters.letters.get(&text)?;
        Some((letter.boxed, letter.len))
    }
}

impl BaseDocument {
    /// The box of the first letter that is in the text node `text`, and how many bytes of the text
    /// are in it
    pub fn first_letter_in(&self, text: NodeId) -> Option<(NodeId, usize)> {
        self.nodes.first_letter_in(text)
    }

    /// The box of the first letter of `block`
    pub fn first_letter_of(&self, block: NodeId) -> Option<NodeId> {
        let letters = &self.nodes.first_letters;
        if !letters.blocks.contains(&block) {
            return None;
        }
        let mut letters = letters.letters.values();
        letters
            .find(|letter| letter.of == block)
            .map(|letter| letter.boxed)
    }

    /// The first letters beside the lines of their texts, not in them: the box and the text of each
    pub fn floated_first_letters(&self) -> impl Iterator<Item = (NodeId, NodeId)> + '_ {
        let letters = self.nodes.first_letters.texts.iter();
        letters
            .map(|(&boxed, &text)| (boxed, text))
            .filter(|&(boxed, _)| (self.nodes.get(boxed)).is_some_and(|n| n.flags.is_inline_root()))
    }

    /// The text node whose first letter is in `boxed`
    pub fn text_of_first_letter(&self, boxed: NodeId) -> Option<NodeId> {
        self.nodes.first_letters.texts.get(&boxed).copied()
    }
}

/// The children of a node that make its boxes: each text's first letter, when that has a box of its
/// own, before the text
#[derive(Clone)]
pub(crate) struct BoxChildren<'a> {
    children: std::iter::Copied<std::slice::Iter<'a, NodeId>>,
    /// The first letters by text, when there are any
    letters: Option<&'a HashMap<NodeId, Letter>>,
    /// The text after the letter that came last from the front
    front: Option<NodeId>,
    /// The letter before the text that came last from the back
    back: Option<NodeId>,
}

impl BoxChildren<'_> {
    fn letter(&self, text: NodeId) -> Option<NodeId> {
        self.letters?.get(&text).map(|letter| letter.boxed)
    }
}

impl Iterator for BoxChildren<'_> {
    type Item = NodeId;

    fn next(&mut self) -> Option<NodeId> {
        if let Some(text) = self.front.take() {
            return Some(text);
        }
        let Some(child) = self.children.next() else {
            return self.back.take();
        };
        match self.letter(child) {
            Some(letter) => {
                self.front = Some(child);
                Some(letter)
            }
            None => Some(child),
        }
    }
}

impl DoubleEndedIterator for BoxChildren<'_> {
    fn next_back(&mut self) -> Option<NodeId> {
        if let Some(letter) = self.back.take() {
            return Some(letter);
        }
        let Some(child) = self.children.next_back() else {
            return self.front.take();
        };
        self.back = self.letter(child);
        Some(child)
    }
}

impl Node {
    /// Its children and the boxes of the first letters taken out of them, in order
    pub(crate) fn box_children(&self) -> BoxChildren<'_> {
        self.tree().with_first_letters(&self.children)
    }
}

impl NodeTree {
    /// See [`Node::box_children`]
    pub(crate) fn with_first_letters<'a>(&'a self, children: &'a [NodeId]) -> BoxChildren<'a> {
        let letters = &self.first_letters.letters;
        BoxChildren {
            children: children.iter().copied(),
            letters: Some(letters).filter(|letters| !letters.is_empty()),
            front: None,
            back: None,
        }
    }
}

/// What a text has for the first letter of the block it is in
#[derive(Debug, PartialEq)]
enum Found {
    /// White space alone, or nothing
    Nothing,
    /// Punctuation alone, which is the first letter when a letter follows in another text
    Punctuation,
    /// The letter with what goes with it, so many bytes from the start
    Letter(usize),
    /// A line ends before it
    LineEnd,
}

/// Whether `c` is white space that goes with the letter
fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\n' | '\r' | '\u{c}')
        || GENERAL_CATEGORY.get(c) == GeneralCategory::SpaceSeparator
}

/// Whether `c` is a space between words (css-text-3 §8.1), not one that sets punctuation off
fn separates_words(c: char) -> bool {
    c.is_ascii() || c == '\u{a0}'
}

fn first_letter(text: &str, keeps_breaks: bool, dutch: bool) -> Found {
    let is_punctuation =
        |c: char| GeneralCategoryGroup::Punctuation.contains(GENERAL_CATEGORY.get(c));
    let segmenter = GraphemeClusterSegmenter::new();
    let ends = segmenter.segment_str(text).skip(1);
    let mut units = ends.scan(0, |start, end| {
        let unit = &text[std::mem::replace(start, end)..end];
        Some((unit, end, unit.chars().next()?))
    });

    let mut punctuation = false;
    let mut end = loop {
        let Some((unit, end, first)) = units.next() else {
            return match punctuation {
                true => Found::Punctuation,
                false => Found::Nothing,
            };
        };
        if keeps_breaks && unit.contains('\n') {
            return Found::LineEnd;
        }
        if is_punctuation(first) {
            punctuation = true;
        } else if !is_space(first) {
            break end;
        }
    };
    let digraph = |pair: &str| dutch && matches!(pair, "ij" | "IJ");
    if text.get(end - 1..end + 1).is_some_and(digraph) {
        end += 1;
        units.next();
    }
    for (_, at, first) in units {
        let opens = matches!(
            GENERAL_CATEGORY.get(first),
            GeneralCategory::OpenPunctuation | GeneralCategory::DashPunctuation
        );
        if is_punctuation(first) && !opens {
            end = at;
        } else if !is_space(first) || separates_words(first) {
            break;
        }
    }
    Found::Letter(end)
}

/// A step of the search for the first letter
enum Step {
    Into(NodeId),
    /// The end of a block, which has the first line of the one searched
    Stop,
}

impl BaseDocument {
    /// acss's `::first-letter` style of `element` is another
    pub(crate) fn note_first_letter(&mut self, element: NodeId) {
        let pseudo = acss::Pseudo::FirstLetter;
        let id = crate::acss_sync::id(element);
        let styled = (self.acss.engine.borrow().pseudo_style(id, pseudo)).is_some();
        let blocks = &mut self.nodes.first_letters.blocks;
        match styled {
            true => blocks.insert(element),
            false => blocks.remove(&element),
        };
    }

    /// The style of the first letter `boxed`, which is in `inside`, that acss gives as `asked`: that
    /// of an initial letter depends on the lines of the text
    pub(crate) fn first_letter_style(
        &mut self,
        (boxed, inside): (NodeId, NodeId),
        asked: Arc<ComputedStyle>,
    ) -> Arc<ComputedStyle> {
        let mut around = Some(inside);
        let paragraph = loop {
            let Some(node) = around.and_then(|id| self.nodes.get(id)) else {
                break None;
            };
            let display = node.display_style();
            let inline = |display: super::display::Display| {
                display.is_contents()
                    || (display.outside(), display.inside())
                        == (DisplayOutside::Inline, DisplayInside::Flow)
            };
            if !display.is_none_or(inline) {
                break node.style();
            }
            around = node.parent;
        };
        let initial = paragraph.and_then(|text| initial_letter(self, &asked, text));
        let letters = &mut self.nodes.first_letters.initial;
        match initial {
            Some((letter, style)) => {
                letters.insert(boxed, letter);
                style
            }
            None => {
                letters.remove(&boxed);
                asked
            }
        }
    }

    /// The text that has the first letter of `block`, and how much of it that is
    fn find_first_letter(&mut self, block: NodeId) -> Option<(NodeId, usize)> {
        let node = &self.nodes[block];
        let element = node.element_data()?;
        let html = element.name.ns == ns!(html);
        let shown = node.flags.is_in_document() && node.style().is_some();
        let holds_text = match element.name.local {
            local_name!("button") => true,
            local_name!("select") => false,
            _ => !is_inline_box_element(element),
        };
        if !html || !shown || !holds_text {
            return None;
        }
        // punctuation at the start of the block, before the text that has a letter
        let mut punctuation: Option<(NodeId, usize)> = None;
        let mut pending = Vec::new();
        self.look_inside(block, &mut pending);
        while let Some(step) = pending.pop() {
            let Step::Into(id) = step else { return None };
            let node = &self.nodes[id];
            let element = match &node.data {
                NodeData::Text(data) => {
                    let style = node.parent.and_then(|parent| self.nodes[parent].style());
                    let keeps_breaks = style.is_some_and(|style| {
                        acss_to_parley::white_space_collapse(style) != WhiteSpaceCollapse::Collapse
                    });
                    let language = node.parent.and_then(|parent| self.nodes[parent].language());
                    let dutch = language.is_some_and(|language| {
                        let primary = language.split('-').next();
                        primary.is_some_and(|primary| primary.eq_ignore_ascii_case("nl"))
                    });
                    match first_letter(&data.content, keeps_breaks, dutch) {
                        Found::Nothing => {}
                        Found::Punctuation => {
                            punctuation = punctuation.or(Some((id, data.content.len())));
                        }
                        Found::Letter(len) => return punctuation.or(Some((id, len))),
                        Found::LineEnd => return None,
                    }
                    continue;
                }
                NodeData::Element(element) | NodeData::AnonymousBlock(element) => element,
                NodeData::Comment { .. } | NodeData::Document(_) => continue,
            };
            let display = node.display_style()?;
            if display.is_none() || node.is_in_top_layer() {
                continue;
            }
            if display.is_contents() {
                self.look_inside(id, &mut pending);
                continue;
            }
            let floats = |style: &acss::ComputedStyle| *style.groups.float() != Float::None;
            if node.is_out_of_flow() || node.style().is_some_and(|style| floats(style)) {
                continue;
            }
            let breaks = matches!(element.name.local, local_name!("br") | local_name!("wbr"));
            if breaks || is_inline_box_element(element) {
                return None;
            }
            match (display.outside(), display.inside()) {
                (DisplayOutside::Inline, DisplayInside::Flow) => {}
                (DisplayOutside::Block, DisplayInside::Flow | DisplayInside::FlowRoot)
                    if !self.nodes.first_letters.blocks.contains(&id) =>
                {
                    pending.push(Step::Stop);
                }
                _ => return None,
            }
            self.look_inside(id, &mut pending);
        }
        None
    }

    fn look_inside(&mut self, id: NodeId, pending: &mut Vec<Step>) {
        flush_pseudo_elements(self, id);
        let node = &self.nodes[id];
        pending.extend(node.after().map(Step::Into));
        pending.extend(node.children.iter().rev().copied().map(Step::Into));
        pending.extend(node.before().map(Step::Into));
    }

    /// Puts the first letter of each block that styles it in a box, before the boxes are built
    pub(crate) fn resolve_first_letters(&mut self) {
        let letters = &self.nodes.first_letters;
        if letters.blocks.is_empty() && letters.letters.is_empty() {
            return;
        }
        let nodes = &self.nodes;
        let blocks = (letters.blocks.iter().copied()).filter(|&block| nodes.contains_key(block));
        let blocks: Vec<NodeId> = blocks.collect();
        self.nodes.first_letters.blocks = blocks.iter().copied().collect();
        let found: Vec<(NodeId, NodeId, usize)> = (blocks.into_iter())
            .filter_map(|block| {
                let (text, len) = self.find_first_letter(block)?;
                Some((block, text, len))
            })
            .collect();

        let mut old = std::mem::take(&mut self.nodes.first_letters.letters);
        self.nodes.first_letters.texts.clear();
        let mut boxes = Vec::with_capacity(found.len());
        for (block, text, len) in found {
            let parent = self.nodes[text].parent;
            let kept = old.remove(&text).filter(|letter| {
                letter.of == block && self.nodes[letter.boxed].parent == parent && parent.is_some()
            });
            let Some(parent) = parent else { continue };
            let content = (self.nodes[text].text_data())
                .and_then(|data| data.content.get(..len))
                .unwrap_or_default()
                .to_owned();
            let boxed = match kept {
                Some(letter) => letter.boxed,
                None => create_generated(self, parent, ElementData::new(DUMMY_NAME, Vec::new())),
            };
            let inner = self.nodes[boxed].children.first().copied();
            let same = inner.is_some_and(|inner| {
                (self.nodes[inner].text_data()).is_some_and(|data| data.content == content)
            });
            if !same {
                match inner.and_then(|inner| self.nodes[inner].text_data_mut()) {
                    Some(data) => data.content = content,
                    None => {
                        let inner = self.create_text_node(&content);
                        self.nodes[inner].parent = Some(boxed);
                        self.nodes[boxed].children.push(inner);
                    }
                }
                self.nodes[parent].insert_damage(ALL_DAMAGE);
            }
            let of = block;
            let letter = Letter { of, boxed, len };
            self.nodes.first_letters.letters.insert(text, letter);
            self.nodes.first_letters.texts.insert(boxed, text);
            boxes.push(boxed);
        }
        for (text, letter) in old {
            let parent = self.nodes.get(text).and_then(|text| text.parent);
            if let Some(parent) = parent.and_then(|parent| self.nodes.get_mut(parent)) {
                parent.insert_damage(ALL_DAMAGE);
            }
            self.nodes[letter.boxed].parent = None;
            self.remove_and_drop_pe(letter.boxed);
        }
        let letters = &mut self.nodes.first_letters;
        letters
            .initial
            .retain(|boxed, _| letters.texts.contains_key(boxed));
        for boxed in boxes {
            self.acss_refresh_box(boxed);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Found, first_letter};
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId};
    use markup5ever::{QualName, local_name, ns};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..Default::default()
        };
        let style = "<style>body { margin: 0; font: 20px/1 monospace } p { margin: 0 } \
                     .l::first-letter { font-size: 40px } \
                     .f::first-letter { float: left; font-size: 40px; padding: 2px 3px }</style>";
        let mut doc = crate::test_html::load(&format!("{style}{html}"), config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.query_selector(&format!("#{id}")).unwrap().unwrap()
    }

    /// The first letter of `#a`, and the rest of the text it is in
    fn letter(doc: &BaseDocument) -> Option<(String, String)> {
        let boxed = doc.first_letter_of(doc.query_selector("#a").unwrap()?)?;
        let text = doc.text_of_first_letter(boxed).unwrap();
        let data = doc.nodes[text].text_data().unwrap();
        let rest = doc.nodes.text_in_lines(text, data).to_owned();
        Some((doc.nodes[boxed].text_content(), rest))
    }

    #[test]
    fn the_letter_is_looked_for_as_in_chrome() {
        for (html, expected) in [
            ("<p id=a class=l>shell</p>", Some(("s", "hell"))),
            (
                "<p id=a class=l> <b> <i>sh</i>ell</b></p>",
                Some(("s", "h")),
            ),
            ("<p id=a class=l>.<b>shell</b></p>", Some((".", ""))),
            ("<p id=a class=l>.<b>.</b></p>", None),
            (
                "<p id=a class=l><b></b><!--x-->shell</p>",
                Some(("s", "hell")),
            ),
            ("<div id=a class=l><p>shell</p></div>", Some(("s", "hell"))),
            ("<div id=a class=l><p></p><p>shell</p></div>", None),
            ("<div id=a class=l><p class=l>shell</p></div>", None),
            (
                "<p id=a class=l><i style='float: left'>x</i>shell</p>",
                Some(("s", "hell")),
            ),
            (
                "<p id=a class=l><i style='position: absolute'>x</i>shell</p>",
                Some(("s", "hell")),
            ),
            (
                "<p id=a class=l><i style='display: none'>x</i>shell</p>",
                Some(("s", "hell")),
            ),
            (
                "<p id=a class=l><i style='display: contents'>shell</i></p>",
                Some(("s", "hell")),
            ),
            (
                "<p id=a class=l><i style='display: inline-block'>x</i>shell</p>",
                None,
            ),
            ("<p id=a class=l><img width=5 height=5>shell</p>", None),
            ("<p id=a class=l><br>shell</p>", None),
            (
                "<div id=a class=l><div style='display: flex'>x</div>shell</div>",
                None,
            ),
            ("<table class=l id=a><td>shell</table>", None),
            ("<table><td class=l id=a>shell</table>", Some(("s", "hell"))),
            ("<b class=l id=a>shell</b>", None),
            (
                "<b class=l id=a style='display: inline-block'>shell</b>",
                Some(("s", "hell")),
            ),
            ("<p class=l id=a style='display: flex'>shell</p>", None),
            ("<ul><li class=l id=a>shell</ul>", Some(("s", "hell"))),
            (
                "<style>#a::before { content: 'x' }</style><p class=l id=a>shell</p>",
                Some(("x", "")),
            ),
            (
                "<p class=l id=a style='white-space: pre'> shell</p>",
                Some((" s", "hell")),
            ),
            (
                "<p class=l id=a style='white-space: pre'>\n shell</p>",
                None,
            ),
        ] {
            let expected = expected.map(|(letter, rest)| (letter.to_owned(), rest.to_owned()));
            assert_eq!(letter(&load(html)), expected, "{html}");
        }
    }

    #[test]
    fn the_letter_is_a_span_of_the_line_or_a_float_beside_it() {
        let height = |doc: &BaseDocument| doc.nodes[by_id(doc, "a")].final_layout().size.height;
        let doc = load("<p class=l id=a style='width: 100px'>shell shell</p>");
        assert_eq!(height(&doc), 60.0, "a line as high as the letter");
        let doc = load("<p class=f id=a style='width: 100px'>shell shell shell</p>");
        assert_eq!(height(&doc), 60.0, "lines beside the letter, and one below");
        let boxed = doc.first_letter_of(by_id(&doc, "a")).unwrap();
        let layout = doc.nodes[boxed].final_layout();
        assert_eq!((layout.size.width, layout.size.height), (30.0, 44.0));
        assert_eq!(doc.floated_first_letters().collect::<Vec<_>>().len(), 1);
    }

    #[test]
    fn the_letter_follows_what_the_page_changes() {
        let mut doc = load("<p class=l id=a>shell</p>");
        let count = doc.nodes.len();
        let a = by_id(&doc, "a");
        let class = || QualName::new(None, ns!(), local_name!("class"));
        let text = doc.nodes[a].children[0];
        let mut now = |change: &dyn Fn(&mut crate::DocumentMutator<'_>)| {
            change(&mut doc.mutate());
            doc.resolve(0.0);
            (letter(&doc).map(|(letter, _)| letter), doc.nodes.len())
        };
        let seen = |letter: &str| Some(letter.to_owned());
        assert_eq!(now(&|m| m.set_node_text(text, "ten")), (seen("t"), count));
        assert_eq!(now(&|m| m.set_node_text(text, "")), (None, count - 2));
        assert_eq!(now(&|m| m.set_node_text(text, "ten")), (seen("t"), count));
        assert_eq!(now(&|m| m.clear_attribute(a, class())), (None, count - 2));
        assert_eq!(
            now(&|m| m.set_attribute(a, class(), "f")),
            (seen("t"), count)
        );
        assert_eq!(
            now(&|m| m.set_attribute(a, class(), "l")),
            (seen("t"), count)
        );
        let other = std::cell::Cell::new(text);
        let before = |m: &mut crate::DocumentMutator<'_>| {
            other.set(m.create_text_node("ab"));
            m.insert_nodes_before(text, &[other.get()]);
        };
        assert_eq!(now(&before), (seen("a"), count + 1));
        let drop = |m: &mut crate::DocumentMutator<'_>| {
            m.remove_and_drop_node(other.get());
        };
        assert_eq!(now(&drop), (seen("t"), count));
        assert_eq!(
            now(&|m| m.remove_and_drop_all_children(a)),
            (None, count - 3)
        );
        let inside = |m: &mut crate::DocumentMutator<'_>| {
            let bold = QualName::new(None, ns!(html), local_name!("b"));
            let bold = m.create_element(bold, Vec::new());
            let text = m.create_text_node("shell");
            m.append_children(bold, &[text]);
            m.append_children(a, &[bold]);
        };
        assert_eq!(now(&inside), (seen("s"), count + 1));
        let without = |m: &mut crate::DocumentMutator<'_>| {
            m.remove_and_drop_node(a);
        };
        assert_eq!(now(&without).0, None);
    }

    #[test]
    fn a_letter_takes_the_punctuation_around_it_as_in_chrome() {
        let of = |text: &str| match first_letter(text, false, false) {
            Found::Letter(len) => text[..len].to_owned(),
            other => format!("{other:?}"),
        };
        for (text, letter) in [
            ("Hello", "H"),
            ("\n  Hello", "\n  H"),
            ("“Hello", "“H"),
            ("((H)llo", "((H)"),
            ("H...llo", "H..."),
            ("H\"(llo", "H\""),
            ("H-x", "H"),
            ("-dash", "-d"),
            ("$5 x", "$"),
            ("\" Hello", "\" H"),
            ("e\u{301}a", "e\u{301}"),
            ("👨‍👩‍👧x", "👨‍👩‍👧"),
            ("「中」文", "「中」"),
            ("*a*", "*a*"),
            ("H .x", "H"),
            ("H«x", "H«"),
            ("H‚x", "H"),
            ("T\u{2003}.est", "T\u{2003}."),
            ("T.\u{2003}est", "T."),
            ("T\u{a0}»est", "T"),
            ("\u{b}Test", "\u{b}"),
            (
                "\u{104e}\u{300}T\u{300}\u{104e}\u{300}e",
                "\u{104e}\u{300}T\u{300}\u{104e}\u{300}",
            ),
            ("1.2", "1."),
            ("...", "Punctuation"),
            (" \n", "Nothing"),
            ("", "Nothing"),
        ] {
            assert_eq!(of(text), letter, "{text:?}");
        }
        assert_eq!(first_letter(" \nHello", true, false), Found::LineEnd);
        assert_eq!(first_letter("  Hello", true, false), Found::Letter(3));
        assert_eq!(first_letter("IJs", false, true), Found::Letter(2));
        assert_eq!(first_letter("Ijs", false, true), Found::Letter(1));
    }
}
