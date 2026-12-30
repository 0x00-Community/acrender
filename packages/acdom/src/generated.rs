//! acrender: what CSS writes into a page: the values of counters (css-lists-3), the quotes of
//! `open-quote` / `close-quote` (css-content-3) and the pieces of a `content` property.
//!
//! A counter's value depends on every element before it, so the values are worked out in one walk of
//! the flat tree in document order ([`BaseDocument::resolve_generated`]), after styles are and before
//! boxes are built. The walk goes only through the elements that take part ([`Generated::users`]:
//! list items, elements with counter properties, elements whose `content` writes a counter or a
//! quote, and style containment, which scopes both) and their ancestors, and runs only when one of
//! them came, went or changed. An element whose values changed is built again.

use crate::maps::{HashMap, HashSet};

use acss::properties::Affects;
use acss::values::content::{ContentOf, CounterStyle, ItemOf, Quotes};
use acss::values::image::{ComputedImage, ImageOf};
use acss::values::list::ListStyleType;
use acss::{ComputedStyle, Pseudo};
use markup5ever::{LocalName, local_name};

use crate::layout::damage::ALL_DAMAGE;
use crate::layout::scroll_parts;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, Node};

const LIST_ITEM: &str = "list-item";

/// An element (with [`ITSELF`]) or one of its pseudo-elements (`Pseudo::index`)
type Place = (NodeId, usize);

const ITSELF: usize = usize::MAX;

/// What the generated content of a document depends on, and what it is
#[derive(Default)]
pub(crate) struct Generated {
    /// The elements the walk goes to. One that is no longer in the tree is dropped by the next walk
    users: HashSet<NodeId>,
    dirty: bool,
    /// acss's version of the `@counter-style` rules the texts were written with
    styles: u64,
    /// The `list-item` counter of each list item
    items: HashMap<Place, i32>,
    /// What the counters and quotes in the `content` of an element's pseudo-element write, in order
    texts: HashMap<Place, Vec<String>>,
}

/// A piece of a `content` value
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum Piece {
    Text(String),
    Image(GeneratedImage),
}

/// A picture that `content` or `list-style-image` puts in the page
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum GeneratedImage {
    Loaded {
        url: String,
        /// image px per CSS px, which an `image-set()` says
        density: f32,
    },
    /// A gradient or a colour
    Drawn(ComputedImage),
}

impl GeneratedImage {
    /// The attribute of an `<img>` that shows it, and its value; none when it is drawn
    pub(crate) fn attribute(&self) -> Option<(LocalName, String)> {
        match self {
            Self::Loaded { url, density: 1.0 } => Some((local_name!("src"), url.clone())),
            Self::Loaded { url, density } => {
                Some((local_name!("srcset"), format!("{url} {density}x")))
            }
            Self::Drawn(_) => None,
        }
    }

    /// Whether `node` was made to show it
    pub(crate) fn is_shown_by(&self, node: &Node) -> bool {
        let shows_it = match self {
            Self::Drawn(image) => {
                node.element_data()
                    .and_then(|element| element.drawn_image())
                    == Some(image)
            }
            Self::Loaded { .. } => {
                (self.attribute()).is_some_and(|(name, value)| node.attr(name) == Some(&value))
            }
        };
        node.is_generated_image() && shows_it
    }
}

fn writes_values(style: &ComputedStyle) -> bool {
    let ContentOf::Items(items, _) = style.groups.content() else {
        return false;
    };
    (items.iter()).any(|item| !matches!(item, ItemOf::String(_) | ItemOf::Image(_)))
}

fn counts(style: &ComputedStyle) -> bool {
    let g = &style.groups;
    !g.counter_reset().0.is_empty()
        || !g.counter_increment().0.is_empty()
        || !g.counter_set().0.is_empty()
        || g.display().is_list_item()
        || contains_style(style)
}

fn contains_style(style: &ComputedStyle) -> bool {
    style.containment().style
}

/// A counter in scope and its value
#[derive(Clone)]
struct Counter {
    /// What it is seen in: what is in the element, or the element's pseudo-element alone
    scope: Place,
    value: i32,
    reversed: bool,
    /// The style containments it is in
    contained: usize,
    /// The place in [`Walk::reversed`] of a reversed counter that counts down from its own size
    open: Option<usize>,
}

/// What a `reversed()` counter without a start value starts at (css-lists-3 §4.4.2), worked out by
/// one walk for the next
#[derive(Default, Clone, Copy)]
struct Start {
    sum: i32,
    last: i32,
    /// What the box with this number ([`Walk::boxes`]) adds to `sum`
    by: (usize, i32),
    done: bool,
}

#[derive(Default)]
struct Walk {
    counters: HashMap<Box<str>, Vec<Counter>>,
    /// The names of the counters that go with each scope the walk is in
    made: HashMap<Place, Vec<Box<str>>>,
    /// The elements with style containment the walk is in, and the depth of quotes outside each
    containments: Vec<(NodeId, usize)>,
    quotes: usize,
    reversed: Vec<Start>,
    /// How many boxes have been counted
    boxes: usize,
    starts: Vec<i32>,
    items: HashMap<Place, i32>,
    texts: HashMap<Place, Vec<String>>,
}

impl Walk {
    /// Makes a counter in `scope`; one that is there already is replaced
    fn make(&mut self, name: &str, scope: Place, value: i32, reversed: bool, open: Option<usize>) {
        let contained = self.containments.len();
        let list = self.counters.entry(name.into()).or_default();
        let counter = Counter {
            scope,
            value,
            reversed,
            contained,
            open,
        };
        match list.last_mut() {
            Some(last) if last.scope == scope => *last = counter,
            _ => {
                list.push(counter);
                self.made.entry(scope).or_default().push(name.into());
            }
        }
    }

    /// The scope of a counter that the element or pseudo-element `own` resets, whose siblings' scope
    /// is `scope`: its siblings after it see it too, unless its parent has one of that name
    /// (css-lists-3 §4.2: a counter is inherited from the parent first)
    fn scope_of_reset(&self, name: &str, own: Place, scope: Place) -> Place {
        let list = self.counters.get(name);
        let last = list.and_then(|list| list.last());
        match last.is_some_and(|last| last.scope != scope) {
            true => own,
            false => scope,
        }
    }

    /// The counter an increment or a set changes, made when there is none: among the element's
    /// siblings, as is one that is outside the style containment the element is in
    fn changed(&mut self, name: &str, scope: Place) -> &mut Counter {
        let contained = self.containments.len();
        let known = (self.counters.get(name))
            .and_then(|list| list.last())
            .is_some_and(|last| last.contained == contained);
        if !known {
            self.make(name, scope, 0, false, None);
        }
        let list = self.counters.get_mut(name);
        list.and_then(|list| list.last_mut())
            .unwrap_or_else(|| unreachable!("the counter was just made"))
    }

    fn increment(&mut self, name: &str, scope: Place, by: Option<i32>) {
        let counter = self.changed(name, scope);
        let by = by.unwrap_or(if counter.reversed { -1 } else { 1 });
        // a value that would leave the range stays (css-lists-3 §4.3)
        counter.value = counter.value.checked_add(by).unwrap_or(counter.value);
        if let Some(open) = counter.open {
            let start = &mut self.reversed[open];
            if !start.done && by != 0 {
                start.last = by.saturating_neg();
                start.sum = start.sum.saturating_add(start.last);
                let (at, sum) = start.by;
                let sum = if at == self.boxes { sum } else { 0 };
                start.by = (self.boxes, sum.saturating_add(start.last));
            }
        }
    }

    fn set(&mut self, name: &str, scope: Place, value: i32) {
        let counter = self.changed(name, scope);
        counter.value = value;
        if let Some(open) = counter.open {
            let start = &mut self.reversed[open];
            if !std::mem::replace(&mut start.done, true) {
                // the box that sets the counter counts by what it sets it to only
                let (at, by) = start.by;
                let by = if at == self.boxes { by } else { 0 };
                start.sum = start.sum.saturating_sub(by).saturating_add(value);
            }
        }
    }

    /// The counter properties of the box of `own`, whose siblings' scope is `scope`; a list container
    /// resets the `list-item` counter whatever its `counter-reset` says of others, as browsers do
    fn count(&mut self, style: &ComputedStyle, (own, scope): (Place, Place), list: bool) {
        self.boxes += 1;
        let g = &style.groups;
        let mut resets_items = false;
        // no box, no counters; the items of a list are numbered all the same
        if matches!(g.display(), acss::values::display::Display::Contents) {
            if list {
                let of = self.scope_of_reset(LIST_ITEM, own, scope);
                self.make(LIST_ITEM, of, 0, false, None);
            }
            return;
        }
        for reset in &g.counter_reset().0 {
            resets_items |= reset.name == LIST_ITEM;
            let (mut value, mut open) = (reset.value.unwrap_or(0), None);
            if reset.reversed && reset.value.is_none() {
                value = self.starts.get(self.reversed.len()).copied().unwrap_or(0);
                open = Some(self.reversed.len());
                self.reversed.push(Start::default());
            }
            let of = self.scope_of_reset(&reset.name, own, scope);
            self.make(&reset.name, of, value, reset.reversed, open);
        }
        if list && !resets_items {
            let of = self.scope_of_reset(LIST_ITEM, own, scope);
            self.make(LIST_ITEM, of, 0, false, None);
        }
        let mut increments_items = false;
        for increment in &g.counter_increment().0 {
            increments_items |= increment.name == LIST_ITEM;
            self.increment(&increment.name, scope, Some(increment.value.unwrap_or(1)));
        }
        if g.display().is_list_item() && !increments_items {
            self.increment(LIST_ITEM, scope, None);
        }
        for set in &g.counter_set().0 {
            self.set(&set.name, scope, set.value.unwrap_or(0));
        }
    }

    fn value(&self, name: &str) -> i32 {
        let list = self.counters.get(name);
        list.and_then(|list| list.last()).map_or(0, |c| c.value)
    }

    /// The counters of `scope` go with it
    fn leave(&mut self, scope: Place) {
        for name in self.made.remove(&scope).into_iter().flatten() {
            if let Some(list) = self.counters.get_mut(&name)
                && let Some(at) = list.iter().rposition(|counter| counter.scope == scope)
            {
                list.remove(at);
            }
        }
    }

    fn quote(&mut self, open: bool) -> usize {
        if open {
            self.quotes += 1;
            return self.quotes - 1;
        }
        self.quotes -= 1;
        self.quotes
    }
}

enum Step {
    Enter(NodeId),
    Leave(NodeId),
}

impl BaseDocument {
    /// The style of `node_id` or of one of its pseudo-elements is another: with a change that builds
    /// boxes again, what counters count may be too
    pub(crate) fn note_generated(&mut self, node_id: NodeId, impact: Affects) {
        if impact != Affects::Rebuild {
            return;
        }
        let uses = {
            let engine = self.acss.engine.borrow();
            let id = crate::acss_sync::id(node_id);
            let shown = engine.style(id).filter(|s| !s.is_display_none());
            let pseudo = |pseudo| engine.pseudo_style(id, pseudo);
            shown.is_some_and(|style| counts(&style))
                || [Pseudo::Before, Pseudo::After]
                    .into_iter()
                    .chain(scroll_parts::with_content())
                    .filter_map(pseudo)
                    .any(|style| counts(&style) || writes_values(&style))
                || pseudo(Pseudo::Marker).is_some_and(|style| writes_values(&style))
        };
        let used = match uses {
            true => !self.generated.users.insert(node_id),
            false => self.generated.users.remove(&node_id),
        };
        // an element that goes hides those in it
        let hidden = !uses
            && self.nodes[node_id]
                .style()
                .is_none_or(|s| s.is_display_none());
        self.generated.dirty |= uses || used || hidden;
    }

    /// An element came into the document, left it or is in another place
    pub(crate) fn note_generated_moved(&mut self, node_id: NodeId) {
        self.generated.dirty |= self.generated.users.contains(&node_id);
    }

    /// The flat tree changed, or something else every value may depend on
    pub(crate) fn note_generated_all(&mut self) {
        self.generated.dirty = true;
        self.note_all_scroll_parts();
    }

    /// Works out the counters and quotes again when something they depend on changed
    pub(crate) fn resolve_generated(&mut self) {
        if self.generated.users.is_empty()
            && self.generated.items.is_empty()
            && self.generated.texts.is_empty()
        {
            self.generated.dirty = false;
            return;
        }
        let styles = self.acss.engine.borrow_mut().counter_styles_version();
        let restyled = std::mem::replace(&mut self.generated.styles, styles) != styles;
        if !std::mem::take(&mut self.generated.dirty) && !restyled {
            return;
        }

        let mut users = std::mem::take(&mut self.generated.users);
        users.retain(|&id| self.nodes.contains_key(id));
        // the elements to go through: those that take part and what they are in
        let mut within = HashSet::with_capacity_and_hasher(users.len() * 2, Default::default());
        for &user in &users {
            let mut at = Some(user);
            while let Some(node) = at.and_then(|id| self.nodes.get(id))
                && within.insert(node.id)
            {
                at = node.parent;
            }
        }
        self.generated.users = users;

        let mut walk = self.walk_generated(&within, Vec::new());
        if !walk.reversed.is_empty() {
            let starts = walk.reversed.iter();
            let starts = starts.map(|start| start.sum.saturating_add(start.last));
            walk = self.walk_generated(&within, starts.collect());
        }

        self.note_all_scroll_parts();
        let old_items = std::mem::replace(&mut self.generated.items, walk.items);
        let old_texts = std::mem::replace(&mut self.generated.texts, walk.texts);
        let mut changed: Vec<NodeId> = Vec::new();
        let items = &self.generated.items;
        let texts = &self.generated.texts;
        changed.extend(
            (items.iter())
                .filter(|&(id, value)| restyled || old_items.get(id) != Some(value))
                .map(|((id, _), _)| *id),
        );
        changed.extend(
            (texts.iter())
                .filter(|&(key, text)| old_texts.get(key) != Some(text))
                .map(|((id, _), _)| *id),
        );
        for id in changed {
            self.nodes[id].insert_damage(ALL_DAMAGE);
        }
    }

    fn walk_generated(&self, within: &HashSet<NodeId>, starts: Vec<i32>) -> Walk {
        let mut walk = Walk {
            starts,
            ..Walk::default()
        };
        let mut steps = vec![Step::Enter(self.root_element().id)];
        while let Some(step) = steps.pop() {
            match step {
                Step::Enter(id) => {
                    let node = &self.nodes[id];
                    let Some(style) = node.style().filter(|s| !s.is_display_none()) else {
                        continue;
                    };
                    let scope = (self.scope_around(node), ITSELF);
                    walk.count(style, ((id, ITSELF), scope), is_list(node));
                    if style.groups.display().is_list_item() {
                        walk.items.insert((id, ITSELF), walk.value(LIST_ITEM));
                    }
                    if contains_style(style) {
                        walk.containments.push((id, walk.quotes));
                    }
                    let scrolls = self.nodes.may_have_scroll_parts(id);
                    // (its buttons are beside it, but come before what is in it)
                    for part in scroll_parts::with_content().filter(|_| scrolls) {
                        self.walk_pseudo(&mut walk, id, part);
                    }
                    self.walk_pseudo(&mut walk, id, Pseudo::Marker);
                    self.walk_pseudo(&mut walk, id, Pseudo::Before);
                    steps.push(Step::Leave(id));
                    let children = node.children.iter().rev();
                    steps.extend(
                        children
                            .filter(|child| within.contains(child))
                            .map(|&child| Step::Enter(child)),
                    );
                }
                Step::Leave(id) => {
                    self.walk_pseudo(&mut walk, id, Pseudo::After);
                    walk.leave((id, ITSELF));
                    if let Some((_, quotes)) = walk.containments.pop_if(|(at, _)| *at == id) {
                        walk.quotes = quotes;
                    }
                }
            }
        }
        walk
    }

    /// The element whose children `node` counts among: `display: contents` leaves its own to the
    /// element around it, as Chrome does
    fn scope_around(&self, node: &Node) -> NodeId {
        let mut at = node.id;
        while let Some(parent) = self.nodes[at].parent.and_then(|id| self.nodes.get(id)) {
            at = parent.id;
            if !(parent.display_style()).is_some_and(|display| display.is_contents()) {
                break;
            }
        }
        at
    }

    fn walk_pseudo(&self, walk: &mut Walk, node_id: NodeId, pseudo: Pseudo) {
        let id = crate::acss_sync::id(node_id);
        let Some(style) = self.acss.engine.borrow().pseudo_style(id, pseudo) else {
            return;
        };
        let ContentOf::Items(items, _) = style.groups.content() else {
            return;
        };
        if style.is_display_none() {
            return;
        }
        if pseudo != Pseudo::Marker {
            let own = (node_id, pseudo.index());
            walk.count(&style, (own, (node_id, ITSELF)), false);
            if style.groups.display().is_list_item() {
                let value = walk.value(LIST_ITEM);
                walk.items.insert((node_id, pseudo.index()), value);
            }
        }
        let mut texts = Vec::new();
        for item in items {
            match item {
                ItemOf::String(_) | ItemOf::Image(_) => {}
                ItemOf::Counter(name, style) => {
                    texts.push(self.counter_text(node_id, style, walk.value(name)));
                }
                ItemOf::Counters(name, separator, style) => {
                    let list = walk.counters.get(&**name).filter(|list| !list.is_empty());
                    let values: Vec<String> = match list {
                        Some(list) => list.iter().map(|c| c.value).collect(),
                        None => vec![0],
                    }
                    .into_iter()
                    .map(|value| self.counter_text(node_id, style, value))
                    .collect();
                    texts.push(values.join(separator));
                }
                ItemOf::OpenQuote => {
                    let depth = walk.quote(true);
                    texts.push(self.quote_text(node_id, &style, depth, true));
                }
                ItemOf::CloseQuote if walk.quotes > 0 => {
                    let depth = walk.quote(false);
                    texts.push(self.quote_text(node_id, &style, depth, false));
                }
                ItemOf::NoOpenQuote => {
                    walk.quote(true);
                    texts.push(String::new());
                }
                ItemOf::NoCloseQuote if walk.quotes > 0 => {
                    walk.quote(false);
                    texts.push(String::new());
                }
                ItemOf::CloseQuote | ItemOf::NoCloseQuote => texts.push(String::new()),
            }
        }
        walk.leave((node_id, pseudo.index()));
        if !texts.is_empty() {
            walk.texts.insert((node_id, pseudo.index()), texts);
        }
    }

    fn counter_text(&self, node_id: NodeId, style: &CounterStyle, value: i32) -> String {
        let Some(style) = &style.0 else {
            return value.to_string();
        };
        let mut engine = self.acss.engine.borrow_mut();
        (engine.counter_text(crate::acss_sync::id(node_id), style, value)).text
    }

    fn quote_text(
        &self,
        node_id: NodeId,
        style: &ComputedStyle,
        depth: usize,
        open: bool,
    ) -> String {
        let pairs = match style.groups.quotes() {
            Quotes::None => return String::new(),
            Quotes::Pairs(pairs) => pairs,
            Quotes::Auto | Quotes::MatchParent => {
                let node = &self.nodes[node_id];
                let around = match style.groups.quotes() {
                    Quotes::MatchParent => node.parent.and_then(|parent| self.nodes.get(parent)),
                    _ => None,
                };
                let lang = around.unwrap_or(node).language();
                let pair = crate::quotes::quotes_of(lang, depth);
                return String::from(if open { pair.0 } else { pair.1 });
            }
        };
        let pair = pairs.get(depth).or(pairs.last());
        pair.map(|(o, c)| if open { o.clone() } else { c.clone() })
            .unwrap_or_default()
    }

    /// What the box `id` is of
    fn place_of(&self, id: NodeId) -> Place {
        let parent = self.nodes[id].parent.and_then(|id| self.nodes.get(id));
        match parent.and_then(|parent| parent.element_data()) {
            Some(parent_data)
                if parent_data.before == Some(id) || parent_data.after == Some(id) =>
            {
                let pseudo = match parent_data.before == Some(id) {
                    true => Pseudo::Before,
                    false => Pseudo::After,
                };
                (parent.map_or(id, |parent| parent.id), pseudo.index())
            }
            _ => (id, ITSELF),
        }
    }

    /// The text of a list item's marker with a counter style
    pub(crate) fn marker_text(&self, item: NodeId, style: &ListStyleType) -> String {
        let place = self.place_of(item);
        let value = self.generated.items.get(&place).copied().unwrap_or(0);
        let mut engine = self.acss.engine.borrow_mut();
        let text = engine.counter_text(crate::acss_sync::id(place.0), style, value);
        format!("{}{}{}", text.prefix, text.text, text.suffix)
    }

    /// The picture `image` shows, when it is one from a URL or one that is drawn
    pub(crate) fn generated_image(&self, image: &ComputedImage) -> Option<GeneratedImage> {
        match self.used_image(image) {
            (ImageOf::Url(url), density) => Some(GeneratedImage::Loaded {
                url: url.href.to_string(),
                density,
            }),
            (image @ (ImageOf::Gradient(_) | ImageOf::Solid(_)), _) => {
                Some(GeneratedImage::Drawn(image.clone()))
            }
            _ => None,
        }
    }

    /// The pieces of the `content` of a pseudo-element of `node_id`, text next to text as one;
    /// `None` when it is `normal` or `none`
    pub(crate) fn content_pieces(
        &self,
        node_id: NodeId,
        pseudo: Pseudo,
        style: &ComputedStyle,
    ) -> Option<Vec<Piece>> {
        let ContentOf::Items(items, _) = style.groups.content() else {
            return None;
        };
        let written = self.generated.texts.get(&(node_id, pseudo.index()));
        let mut written = written.into_iter().flatten();
        let mut pieces: Vec<Piece> = Vec::new();
        for item in items {
            let text = match item {
                ItemOf::String(text) => text,
                ItemOf::Image(image) => {
                    pieces.extend(self.generated_image(image).map(Piece::Image));
                    continue;
                }
                _ => match written.next() {
                    Some(text) => text,
                    None => continue,
                },
            };
            match pieces.last_mut() {
                Some(Piece::Text(last)) => last.push_str(text),
                _ => pieces.push(Piece::Text(text.clone())),
            }
        }
        Some(pieces)
    }
}

/// Whether the element is one browsers number the items of by itself
fn is_list(node: &Node) -> bool {
    node.element_data().is_some_and(|element| {
        element.name.ns == markup5ever::ns!(html)
            && matches!(
                element.name.local,
                local_name!("ol") | local_name!("ul") | local_name!("menu") | local_name!("dir")
            )
    })
}

#[cfg(test)]
mod tests {
    use crate::node::Marker;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, NodeId, QualName, ns, test_html};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn all(doc: &BaseDocument, selector: &str) -> Vec<NodeId> {
        doc.query_selector_all(selector)
            .unwrap()
            .into_iter()
            .collect()
    }

    /// The text of the `::before` and `::after` of what `selector` finds
    fn written(doc: &BaseDocument, selector: &str) -> Vec<String> {
        (all(doc, selector).into_iter())
            .map(|id| {
                let node = &doc.nodes[id];
                let text = |id: Option<NodeId>| id.map(|id| doc.nodes[id].text_content());
                match (text(node.before()), text(node.after())) {
                    (before, None) => before.unwrap_or_default(),
                    (before, Some(after)) => format!("{}…{after}", before.unwrap_or_default()),
                }
            })
            .collect()
    }

    fn markers(doc: &BaseDocument, selector: &str) -> Vec<String> {
        (all(doc, selector).into_iter())
            .map(|id| {
                let element = doc.nodes[id].element_data().unwrap();
                match element.list_item_data.as_deref().map(|item| &item.marker) {
                    None => "-".into(),
                    Some(Marker::String(text)) => text.clone(),
                    Some(Marker::Symbol(symbol)) => format!("{:?}", symbol.shape),
                    Some(Marker::Image { .. }) => "image".into(),
                }
            })
            .collect()
    }

    fn set(doc: &mut BaseDocument, id: NodeId, name: &str, value: &str) {
        let name = QualName::new(None, ns!(), name.into());
        doc.mutate().set_attribute(id, name, value);
        doc.resolve(0.0);
    }

    #[test]
    fn counters_count_in_document_order_and_nest() {
        let mut doc = load(
            "<style>body { counter-reset: h } h2::before { counter-increment: h; content: counter(h, upper-roman) '. ' }
             ol.n { counter-reset: s; list-style: none } .n li { counter-increment: s } .n li::before { content: counters(s, '.') ' ' }
             .r { counter-reset: reversed(r) } .r b { counter-increment: r -1 } .r b::before { content: counter(r) }</style>
             <h2>a</h2><h2>b</h2><ol class=n><li>x<ol class=n><li>y<li>z</ol><li>w</ol>
             <p class=r><b></b><b></b><b></b></p><h2 id=last>c</h2>
             <p style='counter-reset: h 9; counter-increment: h; display: contents'>",
        );
        assert_eq!(written(&doc, "h2"), ["I. ", "II. ", "III. "]);
        assert_eq!(written(&doc, ".n li"), ["1 ", "1.1 ", "1.2 ", "2 "]);
        assert_eq!(written(&doc, ".r b"), ["3", "2", "1"]);

        // what comes, goes or is hidden before it changes a number
        let first = all(&doc, "h2")[0];
        set(&mut doc, first, "style", "display: none");
        assert_eq!(written(&doc, "h2")[1..], ["I. ", "II. "]);
        doc.mutate().remove_node(first);
        doc.resolve(0.0);
        assert_eq!(written(&doc, "h2"), ["I. ", "II. "]);
        let last = all(&doc, "#last")[0];
        set(&mut doc, last, "style", "counter-reset: h 7");
        assert_eq!(written(&doc, "h2"), ["I. ", "VIII. "]);
    }

    #[test]
    fn style_containment_scopes_counters_and_quotes() {
        let doc = load(
            "<style>p { counter-increment: c } p::after { content: counter(c) } .q::before { content: open-quote }
             .s { contain: style }</style>
             <p></p><div class=s><p></p><p class=q></p></div><p class=q></p>",
        );
        assert_eq!(written(&doc, "p"), ["…1", "…1", "“…2", "“…2"]);
    }

    /// As in Chrome 159
    #[test]
    fn a_counter_made_in_a_containment_is_seen_by_its_siblings() {
        let doc = load(
            "<style>body { counter-reset: a 13 } .s { contain: style } i { counter-increment: a 5 }
             b::after { content: counter(a) }</style><div class=s><p><i></i><b></b><i></i></p><b></b>
             <p><i></i><b></b></p><i></i><b></b><p><b></b><i></i><b></b></p><b></b></div><b></b>
             <div class=s style='display: contents'><i></i><b></b></div>",
        );
        let counted = ["…5", "…13", "…5", "…5", "…5", "…10", "…10", "…13", "…18"];
        assert_eq!(written(&doc, "b"), counted);
    }

    #[test]
    fn quotes_follow_the_language_and_the_depth() {
        let mut doc = load(
            "<div id=d lang=fr><q>a<q>b</q></q></div><q style='quotes: \"<\" \">\" \"(\" \")\"'>c<q>d<q>e</q></q></q>
             <q lang=de>f</q>",
        );
        let french = ["«…»", "«…»"];
        assert_eq!(written(&doc, "#d q"), french);
        assert_eq!(
            written(&doc, "body > q, body > q q"),
            ["<…>", "(…)", "(…)", "„…“"]
        );
        let div = all(&doc, "#d")[0];
        set(&mut doc, div, "lang", "ja");
        assert_eq!(written(&doc, "#d q"), ["「…」", "『…』"]);
    }

    #[test]
    fn list_items_are_numbered_and_marked() {
        let doc = load(
            "<style>@counter-style thumbs { system: cyclic; symbols: '+' '*'; suffix: ' ' }
             .c::marker { content: '(' counter(list-item) ')' }</style>
             <ol start=0><li>a<li value=5>b<li>c</ol><ol reversed><li>a<li>b</ol>
             <ol reversed><li>a<li value=5>b<li>c</ol><ul><li>a<li style='list-style-type: thumbs'>b<li style='list-style-type: \"- \"'>c<li class=c>d
             <li style='list-style: none'>e<li style='list-style-type: lower-alpha'>f</ul>",
        );
        assert_eq!(
            markers(&doc, "li"),
            [
                "0. ", "5. ", "6. ", "2. ", "1. ", "6. ", "5. ", "4. ", "Disc", "* ", "- ", "(4)",
                "-", "f. "
            ]
        );
    }

    #[test]
    fn the_type_attribute_styles_the_markers() {
        let mut doc = load(
            "<ol type=a><li>a<li type=I>b<li type=square>c</ol><ul type=CIRCLE><li>d<li type=A>e</ul><ol type=disc><li>f</ol>",
        );
        assert_eq!(
            markers(&doc, "li"),
            ["a. ", "II. ", "Square", "Circle", "B. ", "1. "]
        );
        let first = all(&doc, "ol")[0];
        set(&mut doc, first, "type", "i");
        assert_eq!(markers(&doc, "ol:first-child li")[0], "i. ");
    }
}
