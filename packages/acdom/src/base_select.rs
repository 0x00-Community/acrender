//! acrender: the shadow trees of a `<select>` with base appearance and of the options and groups in
//! it, the browser's own (<https://drafts.csswg.org/css-forms-1/#the-select-element>). A drop-down
//! box shows its first child when that is a `<button>`, else the label of its selected option, and
//! an arrow, which pages style as `::picker-icon`; everything else is in its picker, which pages
//! style as `::picker(select)`. A list box shows its content as it is. An option has a mark before
//! its content, `::checkmark`.
//!
//! A select has the tree from the first time its style asks for base appearance and keeps it. With
//! another appearance none of it is laid out: the select draws its rows (`layout::select`).

use acss::properties::keywords::Appearance;
use acss::values::content::ComputedContent;
use markup5ever::{QualName, local_name, ns};
use std::borrow::Cow;
use thin_vec::ThinVec;

use crate::layout::select::{label, select_mode, several_selected};
use crate::node::{ElementState, Node, SelectItemKind};
use crate::traits::node_id::NodeId;
use crate::{Attribute, BaseDocument, qual_name};

/// The key of `STYLE` among the constructed sheets, away from those of the embedder
const SHEET: u32 = u32::MAX - 2;

const STYLE: &str =
    "[part='::picker-icon']::before, [part='::checkmark']::before { content: inherit }
.label { padding-inline: 0.5em; min-block-size: 1lh }
[hidden] { display: none !important }";

const PICKER: &str = "::picker(select)";
const ICON: &str = "::picker-icon";
const MARK: &str = "::checkmark";

/// The elements with base appearance and those whose trees are to be made
#[derive(Default)]
pub(crate) struct BaseSelects {
    /// Elements whose style asks for a tree they do not have
    pending: Vec<NodeId>,
    /// Whether any element was given one
    any: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Select,
    Group,
    Option,
}

impl Node {
    fn select_kind(&self) -> Option<Kind> {
        let name = &self.element_data().filter(|e| e.name.ns == ns!(html))?.name;
        match name.local {
            local_name!("select") => Some(Kind::Select),
            local_name!("optgroup") => Some(Kind::Group),
            local_name!("option") => Some(Kind::Option),
            _ => None,
        }
    }

    pub(crate) fn has_base_select_appearance(&self) -> bool {
        self.style()
            .is_some_and(|style| style.has_base_select_appearance())
    }

    fn is_html(&self, name: &str) -> bool {
        self.element_data()
            .is_some_and(|e| e.name.ns == ns!(html) && *e.name.local == *name)
    }

    fn is_select_part(&self, name: &str) -> bool {
        self.attr(local_name!("part")) == Some(name)
    }

    /// Whether this is the mark of an option or the arrow of a select that shows nothing: its
    /// `content` is `none`
    fn is_empty_part(&self) -> bool {
        self.style().is_some_and(|style| {
            matches!(
                style.groups.content(),
                ComputedContent::None | ComputedContent::Normal
            )
        })
    }

    /// The boxes in this one in their order, `::before` and `::after` among them: the mark of an
    /// option comes before the one, the arrow of a select after the other
    pub(crate) fn boxes_and_pseudos(&self) -> Vec<NodeId> {
        self.with_pseudos(self.box_children().collect())
    }

    /// `boxes`, what is in this one, with `::before` and `::after` in their places
    pub(crate) fn with_pseudos(&self, mut boxes: Vec<NodeId>) -> Vec<NodeId> {
        let own = self
            .shadow_root()
            .is_some_and(|root| self.with(root).is_own_shadow_root());
        let mut mark = None;
        let mut icon = None;
        if own && matches!(self.select_kind(), Some(Kind::Select | Kind::Option)) {
            let first = boxes.first().copied();
            mark = first.filter(|&id| self.with(id).is_select_part(MARK));
            boxes.drain(..usize::from(mark.is_some()));
            let last = boxes.last().copied();
            icon = last.filter(|&id| self.with(id).is_select_part(ICON));
            boxes.truncate(boxes.len() - usize::from(icon.is_some()));
        }
        let shown = |id: &NodeId| !self.with(*id).is_empty_part();
        let start = mark.filter(shown).into_iter().chain(self.before());
        let end = self.after().into_iter().chain(icon.filter(shown));
        start.chain(boxes).chain(end).collect()
    }
}

/// Whether what is in an element of a select is not of its list of options
fn holds_no_options(node: &Node) -> bool {
    ["hr", "datalist", "selectedcontent"]
        .iter()
        .any(|name| node.is_html(name))
}

impl BaseDocument {
    /// The style of `node` is another than before: whether it needs a tree
    pub(crate) fn note_base_select(&mut self, node: NodeId) {
        let n = &self.nodes[node];
        if n.select_kind().is_some() && n.has_base_select_appearance() && n.shadow_root().is_none()
        {
            self.base_selects.pending.push(node);
        }
    }

    /// Gives the elements the last restyle found to have base appearance their trees; whether it
    /// gave any, after which the document has to be restyled
    pub(crate) fn attach_select_trees(&mut self) -> bool {
        let mut attached = false;
        for node in std::mem::take(&mut self.base_selects.pending) {
            let Some(n) = self.nodes.get(node) else {
                continue;
            };
            if let Some(kind) = n.select_kind().filter(|_| n.shadow_root().is_none()) {
                self.attach_select_tree(node, kind);
                attached = true;
            }
        }
        if attached {
            self.base_selects.any = true;
            self.update_slots();
        }
        attached
    }

    fn attach_select_tree(&mut self, node: NodeId, kind: Kind) {
        let root = self.attach_shadow(node, false);
        self.nodes[root].set_own_shadow_root();
        let mut mutator = self.mutate();
        let mut make = |name: QualName, attribute: Option<(QualName, &str)>| {
            let attributes = attribute.map(|(name, value)| Attribute {
                name,
                value: value.into(),
            });
            mutator.create_element(name, attributes.into_iter().collect())
        };
        let slot = make(qual_name!("slot", html), None);
        match kind {
            Kind::Select => {
                let shown = make(qual_name!("div", html), None);
                let picker = make(qual_name!("div", html), Some((qual_name!("part"), PICKER)));
                let inside = make(qual_name!("slot", html), None);
                let rows = make(qual_name!("slot", html), None);
                let icon = make(qual_name!("div", html), Some((qual_name!("part"), ICON)));
                mutator.append_children(slot, &[shown]);
                mutator.append_children(picker, &[inside]);
                mutator.append_children(root, &[slot, picker, rows, icon]);
            }
            Kind::Group => {
                let label = make(
                    qual_name!("div", html),
                    Some((qual_name!("class"), "label")),
                );
                let rest = make(qual_name!("slot", html), None);
                mutator.append_children(slot, &[label]);
                mutator.append_children(root, &[slot, rest]);
            }
            Kind::Option => {
                let mark = make(qual_name!("div", html), Some((qual_name!("part"), MARK)));
                mutator.append_children(root, &[mark, slot]);
            }
        }
        drop(mutator);
        self.set_constructed_sheet(SHEET, STYLE, "", false, None);
        self.set_adopted_sheets(Some(node), &[SHEET]);
    }

    /// Something about `node` changed (its attributes, its state, what is in it): the selects and
    /// options it is in may show something else
    pub(crate) fn base_select_changed(&mut self, node: NodeId) {
        if !self.base_selects.any {
            return;
        }
        let mut at = Some(node);
        while let Some(node) = at.and_then(|id| self.nodes.get(id)) {
            at = node.dom_parent();
            let Some(kind) = node.select_kind() else {
                continue;
            };
            let root = node.shadow_root();
            if kind == Kind::Select {
                at = None;
            }
            if let Some(root) = root.filter(|&root| self.nodes[root].is_own_shadow_root()) {
                self.queue_slots(root);
            }
        }
    }

    /// What the slots of the tree of a select, a group or an option are given; also brings what the
    /// tree itself shows up to date. `None` for another element
    pub(crate) fn select_slottables(&mut self, host: NodeId) -> Option<Vec<ThinVec<NodeId>>> {
        let node = &self.nodes[host];
        let kind = node.select_kind()?;
        let mut all: ThinVec<NodeId> = (node.dom_children().iter().copied())
            .filter(|&child| self.nodes[child].is_slottable())
            .collect();
        let element = |id: &NodeId| self.nodes[*id].is_element();
        let mut take = |name: &str| {
            let at = all.iter().position(element)?;
            let taken = self.nodes[all[at]].is_html(name).then(|| all.remove(at))?;
            Some(ThinVec::from([taken].as_slice()))
        };
        Some(match kind {
            Kind::Select => {
                let list = self.is_list_box(host);
                let button = if list { None } else { take("button") };
                let shown = self.selected_options(host);
                let text = match shown[..] {
                    _ if list => None,
                    [] => None,
                    [_, _, ..] if self.takes_several(host) => Some(several_selected(shown.len())),
                    [first, ..] => Some(label(self, first)),
                };
                self.show_select_parts(host, list, &text.unwrap_or_default());
                match list {
                    true => vec![ThinVec::new(), ThinVec::new(), all],
                    false => vec![button.unwrap_or_default(), all, ThinVec::new()],
                }
            }
            Kind::Group => {
                let legend = take("legend");
                let text = node.attr(local_name!("label")).map(str::to_owned);
                let slot = self.child_of_tree(host, 0);
                if let Some(label) = slot.and_then(|slot| self.fallback(slot)) {
                    self.set_shown_text(label, text.as_deref().unwrap_or_default());
                    self.hide(label, text.is_none());
                }
                vec![legend.unwrap_or_default(), all]
            }
            Kind::Option => {
                let label = node.attr(local_name!("label")).filter(|l| !l.is_empty());
                let label = label.map(str::to_owned);
                let slot = self.child_of_tree(host, 1);
                if let Some(slot) = slot {
                    self.set_shown_text(slot, label.as_deref().unwrap_or_default());
                }
                vec![if label.is_some() { ThinVec::new() } else { all }]
            }
        })
    }

    /// The child of the shadow root of `host` at `at`, none while the tree is being made
    fn child_of_tree(&self, host: NodeId, at: usize) -> Option<NodeId> {
        let root = self.nodes[host].shadow_root()?;
        self.nodes[root].dom_children().get(at).copied()
    }

    /// The element a slot of an own tree shows when it is given nothing
    fn fallback(&self, slot: NodeId) -> Option<NodeId> {
        self.nodes[slot].dom_children().first().copied()
    }

    fn show_select_parts(&mut self, select: NodeId, list: bool, text: &str) {
        let Some(root) = self.nodes[select].shadow_root() else {
            return;
        };
        let parts = self.nodes[root].dom_children().clone();
        let &[button, picker, _, icon] = &parts[..] else {
            return;
        };
        if let Some(shown) = self.fallback(button) {
            self.set_shown_text(shown, text);
            self.hide(shown, list);
        }
        self.hide(picker, list);
        self.hide(icon, list);
    }

    fn hide(&mut self, node: NodeId, hidden: bool) {
        let name = QualName::new(None, ns!(), "hidden".into());
        if self.nodes[node].attr(name.local.clone()).is_some() == hidden {
            return;
        }
        let mut mutator = self.mutate();
        match hidden {
            true => mutator.set_attribute(node, name, ""),
            false => mutator.clear_attribute(node, name),
        }
    }

    fn set_shown_text(&mut self, node: NodeId, text: &str) {
        let shown = self.nodes[node].dom_children().first().copied();
        let mut mutator = self.mutate();
        match shown {
            Some(node) => mutator.set_node_text(node, text),
            None if text.is_empty() => {}
            None => {
                let shown = mutator.create_text_node(text);
                mutator.append_children(node, &[shown]);
            }
        }
    }

    /// Whether a `<select>` is shown as a list box
    pub fn is_list_box(&self, select: NodeId) -> bool {
        let node = &self.nodes[select];
        select_mode(self.takes_several(select), node.attr(local_name!("size"))).1
    }

    /// The options of a `<select>`, each with the group it is in
    /// (<https://html.spec.whatwg.org/#concept-select-option-list>)
    pub fn select_options(&self, select: NodeId) -> Vec<(NodeId, Option<NodeId>)> {
        let mut options = Vec::new();
        self.visit_select(select, &mut |node, group, kind| {
            if kind == SelectItemKind::Option {
                options.push((node, group));
            }
        });
        options
    }

    /// Whether `node`, an option of a `<select>` or what else is in one, has no row in its list:
    /// `display: none` of itself or of something around it in the select
    pub fn is_hidden_in_select(&self, node: NodeId) -> bool {
        let mut at = self.get_node(node);
        while let Some(node) = at.filter(|node| node.select_kind() != Some(Kind::Select)) {
            if node.style().is_some_and(|style| style.is_display_none()) {
                return true;
            }
            at = node.dom_parent().and_then(|parent| self.get_node(parent));
        }
        false
    }

    /// Calls `visit` with every option, group and `<hr>` of a `<select>`, in tree order: the
    /// element, the group it is in and which of them it is
    pub(crate) fn visit_select(
        &self,
        select: NodeId,
        visit: &mut dyn FnMut(NodeId, Option<NodeId>, SelectItemKind),
    ) {
        let children = |id: NodeId, group: Option<NodeId>, open: &mut Vec<_>| {
            let children = self.nodes[id].dom_children().iter().rev();
            open.extend(children.map(|&child| (child, group)));
        };
        let mut open = Vec::new();
        children(select, None, &mut open);
        while let Some((id, group)) = open.pop() {
            let node = &self.nodes[id];
            if !node.is_element() {
                continue;
            }
            match node.select_kind() {
                Some(Kind::Option) => visit(id, group, SelectItemKind::Option),
                Some(Kind::Group) if group.is_none() => {
                    visit(id, None, SelectItemKind::Group);
                    children(id, Some(id), &mut open);
                }
                Some(_) => {}
                None if node.is_html("hr") => visit(id, group, SelectItemKind::Separator),
                None if holds_no_options(node) => {}
                None => children(id, group, &mut open),
            }
        }
    }

    /// The `<select>` in whose list of options an option in `parent` is, and the group it is in
    pub fn select_around(&self, parent: NodeId) -> (Option<NodeId>, Option<NodeId>) {
        let mut group = None;
        let mut at = Some(parent);
        while let Some(node) = at.and_then(|id| self.nodes.get(id)) {
            match node.select_kind() {
                Some(Kind::Select) => return (Some(node.id), group),
                Some(Kind::Option) => break,
                Some(Kind::Group) if group.is_some() => break,
                Some(Kind::Group) => group = Some(node.id),
                None if holds_no_options(node) => break,
                None => {}
            }
            at = node.dom_parent();
        }
        (None, group)
    }

    fn selected_options(&self, select: NodeId) -> Vec<NodeId> {
        let options = self.select_options(select).into_iter().map(|(id, _)| id);
        let selected = |id: &NodeId| {
            let element = self.nodes[*id].element_data();
            element.is_some_and(|e| e.element_state.contains(ElementState::CHECKED))
        };
        options.filter(selected).collect()
    }

    fn takes_several(&self, select: NodeId) -> bool {
        self.nodes[select].attr(local_name!("multiple")).is_some()
    }

    /// The box of a part of the browser's own tree of a select or an option: `::picker(select)`,
    /// `::picker-icon` or `::checkmark`
    pub fn select_part(&self, node: NodeId, part: &str) -> Option<NodeId> {
        let root = self.get_node(node)?.shadow_root()?;
        let root = self.get_node(root).filter(|r| r.is_own_shadow_root())?;
        let is = |id: &&NodeId| self.nodes[**id].is_select_part(part);
        root.dom_children().iter().find(is).copied()
    }

    /// What holds the options of a `<select>` with base appearance: its picker, and the rows of a
    /// list box
    pub fn select_lists(&self, select: NodeId) -> Vec<NodeId> {
        let node = self.get_node(select);
        let node = node.filter(|node| node.has_base_select_appearance());
        let root = node.and_then(|node| self.get_node(node.shadow_root()?));
        let Some(root) = root.filter(|root| root.is_own_shadow_root()) else {
            return Vec::new();
        };
        let list = |id: &NodeId| {
            let node = &self.nodes[*id];
            node.is_select_part(PICKER) || node.is_html("slot")
        };
        // (the first shows the label or the button of a drop-down box)
        let lists = root.dom_children().iter().skip(1).copied();
        lists.filter(list).collect()
    }

    /// Whether the picker of a drop-down box is made of the select's own content, as
    /// `appearance: base-select` on both asks for
    /// Has the parts of a drop-down box there before it has base appearance, for a page that asks
    /// for the style of its picker; whether they had to be made
    pub fn ensure_select_picker(&mut self, select: NodeId) -> bool {
        let plain = self.get_node(select).is_some_and(|node| {
            matches!(node.select_kind(), Some(Kind::Select)) && node.shadow_root().is_none()
        });
        if plain && !self.is_list_box(select) {
            self.base_selects.pending.push(select);
            return self.attach_select_trees();
        }
        false
    }

    /// Of which element `id` is a part the browser made that pages style by a pseudo-element, and
    /// that one's name (`::details-content`, `::checkmark` …)
    pub fn part_of(&self, id: NodeId) -> Option<(NodeId, Cow<'_, str>)> {
        if let Some((part, name)) = self.transition_pseudo_of(id) {
            return Some((self.try_root_element()?.id, part.text(name).into()));
        }
        let node = self.get_node(id)?;
        let root = self.get_node(node.dom_parent()?)?;
        let host = root.shadow_host().filter(|_| root.is_own_shadow_root())?;
        let name = node.attr(local_name!("part"))?;
        name.starts_with("::").then_some((host, name.into()))
    }

    /// Whether `id` is the picker of a select: what is under the pointer there is not of the
    /// select or of what the select is in, as to `:hover` and `:active`
    pub fn is_select_picker(&self, id: NodeId) -> bool {
        self.part_of(id).is_some_and(|(_, part)| part == PICKER)
    }

    pub fn has_base_picker(&self, select: NodeId) -> bool {
        let base = |id: NodeId| {
            let style = self.get_node(id).and_then(|node| node.style());
            style.is_some_and(|s| {
                let asked = matches!(
                    s.groups.appearance(),
                    Appearance::Base | Appearance::BaseSelect
                );
                asked && s.has_base_select_appearance()
            })
        };
        !self.is_list_box(select)
            && base(select)
            && self.select_part(select, PICKER).is_some_and(base)
    }
}

#[cfg(test)]
mod tests {
    use crate::config::DocumentConfig;
    use crate::traits::node_id::NodeId;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, ElementState, qual_name};

    fn load(html: &str) -> BaseDocument {
        let html = format!(
            "<style>body {{ margin: 0; font: 20px/40px 'Go Mono' }}
             select, ::picker(select) {{ appearance: base-select }}</style>{html}"
        );
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            font_ctx: Some(crate::test_html::go_mono_font_ctx()),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, id: &str) -> NodeId {
        doc.get_element_by_id(id).unwrap()
    }

    fn select(doc: &mut BaseDocument, id: &str, on: bool) {
        let id = by_id(doc, id);
        doc.change_state(id, |node| {
            let element = node.element_data_mut().unwrap();
            element.element_state.set(ElementState::CHECKED, on);
        });
    }

    fn size(doc: &BaseDocument, node: NodeId) -> (f32, f32) {
        let size = doc.get_node(node).unwrap().final_layout().size;
        (size.width.round(), size.height.round())
    }

    #[test]
    fn a_drop_down_box_shows_its_selected_option_and_an_arrow() {
        let mut doc = load(
            "<select id=s><option id=a>one</option><option id=b label=threes>two</option></select>",
        );
        let s = by_id(&doc, "s");
        let icon = doc.select_part(s, "::picker-icon").unwrap();
        let (arrow, _) = size(&doc, icon);
        assert_eq!(size(&doc, s), (arrow + 32.0, 52.0));
        select(&mut doc, "a", true);
        doc.resolve(0.0);
        assert_eq!(size(&doc, s), (arrow + 68.0, 52.0));
        select(&mut doc, "a", false);
        select(&mut doc, "b", true);
        doc.resolve(0.0);
        assert_eq!(size(&doc, s), (arrow + 104.0, 52.0));
        let b = by_id(&doc, "b");
        doc.mutate().clear_attribute(b, qual_name!("label"));
        doc.resolve(0.0);
        assert_eq!(size(&doc, s), (arrow + 68.0, 52.0));
        let text = doc.get_node(b).unwrap().dom_children()[0];
        doc.mutate().set_node_text(text, "eleven");
        doc.resolve(0.0);
        assert_eq!(size(&doc, s), (arrow + 104.0, 52.0));
    }

    #[test]
    fn a_button_is_shown_for_it() {
        let mut doc =
            load("<select id=s><button id=b><i>abcde</i></button><option>one</option></select>");
        let s = by_id(&doc, "s");
        let icon = doc.select_part(s, "::picker-icon").unwrap();
        let (arrow, _) = size(&doc, icon);
        assert_eq!(size(&doc, s), (arrow + 92.0, 52.0));
        let b = by_id(&doc, "b");
        doc.mutate().remove_node(b);
        doc.resolve(0.0);
        assert_eq!(size(&doc, s), (arrow + 32.0, 52.0));
    }

    #[test]
    fn a_mark_comes_before_the_one_pseudo_and_an_arrow_after_the_other() {
        let doc = load(
            "<style>select::after, option::before { content: 'a' }</style>
             <select id=s><option>one</option></select>
             <select size=2><option id=o>one</option></select>",
        );
        let left = |id| doc.get_node(id).unwrap().final_layout().location.x;
        let part = |id: &str, name| {
            let host = by_id(&doc, id);
            let host_node = doc.get_node(host).unwrap();
            let pseudo = host_node.before().or(host_node.after()).unwrap();
            (left(doc.select_part(host, name).unwrap()), left(pseudo))
        };
        let (arrow, after) = part("s", "::picker-icon");
        assert!(arrow > after, "{arrow} {after}");
        let (mark, before) = part("o", "::checkmark");
        assert!(mark < before, "{mark} {before}");
    }

    #[test]
    fn a_list_box_shows_its_options_and_groups() {
        let mut doc = load(
            "<select id=s size=3><option id=a>one</option><optgroup id=g label=ab><option id=b>two</option></optgroup>
             <optgroup id=h><legend id=l>a</legend><div><option id=c label=x>three</option></div></optgroup></select>",
        );
        let of = |doc: &BaseDocument, id: &str| size(doc, by_id(doc, id));
        assert_eq!(of(&doc, "s").1, 122.0);
        assert_eq!((of(&doc, "a").1, of(&doc, "g").1), (40.0, 80.0));
        assert_eq!((of(&doc, "h").1, of(&doc, "l").1), (80.0, 40.0));
        assert!(doc.select_options(by_id(&doc, "s")).len() == 3);
        let s = by_id(&doc, "s");
        doc.mutate().clear_attribute(s, qual_name!("size"));
        doc.resolve(0.0);
        assert_eq!((of(&doc, "s").1, of(&doc, "a").1), (52.0, 0.0));
    }

    #[test]
    fn an_open_picker_holds_the_options() {
        let mut doc = load("<select id=s><option id=a>one</option><option>two</option></select>");
        let s = by_id(&doc, "s");
        assert!(doc.has_base_picker(s));
        let picker = doc.select_part(s, "::picker(select)").unwrap();
        doc.change_state(picker, |node| {
            let element = node.element_data_mut().unwrap();
            element.element_state.insert(ElementState::POPOVER_OPEN);
        });
        doc.resolve(0.0);
        assert_eq!(size(&doc, picker).1, 82.0);
        assert_eq!(size(&doc, by_id(&doc, "a")).1, 40.0);
        let a = by_id(&doc, "a");
        assert!(doc.select_part(a, "::checkmark").is_some());
    }

    #[test]
    fn with_another_appearance_a_select_draws_its_rows() {
        let mut doc = load(
            "<style>.n { appearance: auto !important }</style>
             <select id=s><option>one</option></select><select id=t class=n><option>one</option></select>",
        );
        let (s, t) = (by_id(&doc, "s"), by_id(&doc, "t"));
        assert!(doc.select_part(t, "::picker-icon").is_none());
        assert!(size(&doc, s) != size(&doc, t));
        doc.mutate().set_attribute(s, qual_name!("class"), "n");
        doc.resolve(0.0);
        assert_eq!(size(&doc, s), size(&doc, t));
        assert!(!doc.has_base_picker(s));
    }
}
