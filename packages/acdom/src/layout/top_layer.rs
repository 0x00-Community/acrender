//! acrender: the top layer (css-position-4 "The Top Layer"): the modal dialogs, open popovers and
//! fullscreen elements ([`ElementState::TOP_LAYER`]), in the order they were shown.
//!
//! The box of such an element, and the box of its `::backdrop` right before it, is laid out as a
//! child of the root element, after its own boxes, and its parent in the document leaves it out:
//! no ancestor clips, moves, fades or contains it. It is a stacking context above every z-index
//! ([`Node::used_z_index`](crate::Node::used_z_index)), so painting and hit testing need no case of
//! their own. In the document, to styling and to events, both stay where they are.
//!
//! When it gets there and when it leaves is what its computed `overlay` says, which acss sets from
//! those states and a transition can delay ([`BaseDocument::acss_settle_top_layer`]).
//!
//! `::view-transition` is above all of it while there is one, and has no `::backdrop`.

use crate::layout::construct::create_anonymous_box_node;
use crate::layout::damage::ALL_DAMAGE;
use crate::node::NodeFlags;
use crate::traits::node_id::NodeId;
use crate::{BaseDocument, ElementState};
use acss::properties::keywords::Overlay;
use thin_vec::ThinVec;

impl BaseDocument {
    /// The states of `node_id` were `old`: puts it on top of the top layer when it got one that
    /// shows it there. The next restyle takes out what has none left.
    pub(crate) fn top_layer_state_changed(&mut self, node_id: NodeId, old: ElementState) {
        let Some(new) = self.nodes[node_id].element_data().map(|e| e.element_state) else {
            return;
        };
        if new.difference(old).intersects(ElementState::TOP_LAYER) {
            self.enter_top_layer(node_id);
        }
        if new.intersects(ElementState::TOP_LAYER) != old.intersects(ElementState::TOP_LAYER) {
            self.state_in_other_layer(node_id);
        }
    }

    fn enter_top_layer(&mut self, node_id: NodeId) {
        // the root element is under everything whatever it shows; a shape has no box
        let is_root = self
            .root_node()
            .first_element_child()
            .is_some_and(|root| root.id == node_id);
        #[cfg(feature = "svg")]
        let is_shape = self.nodes[node_id]
            .element_data()
            .is_some_and(|e| e.name.ns == markup5ever::ns!(svg))
            && !self.is_outer_svg(node_id);
        #[cfg(not(feature = "svg"))]
        let is_shape = false;
        if is_root || is_shape {
            return;
        }
        self.top_layer.retain(|&id| id != node_id);
        self.top_layer.push(node_id);
        if let Some(transition) = self.transition_holder() {
            self.top_layer.retain(|&id| id != transition);
            self.top_layer.push(transition);
        }
        if self.nodes[node_id].is_in_top_layer() {
            self.moved_to_other_layer(node_id);
        }
    }

    /// After a restyle: which elements that are or were asked into the top layer are drawn in it.
    /// One that is no longer asked for goes when a transition of its `overlay` has ended, one that
    /// is comes when a transition lets it.
    pub(crate) fn acss_settle_top_layer(&mut self) {
        let transition = self.transition_holder();
        let mut elements = std::mem::take(&mut self.top_layer);
        elements.retain(|&id| {
            let Some(node) = self.nodes.get(id) else {
                return false;
            };
            let is_transition = transition == Some(id);
            let asked = is_transition || node.is_asked_into_top_layer();
            let there = node.flags.is_in_document()
                && (node.style().filter(|_| !is_transition))
                    .map_or(asked, |s| *s.groups.overlay() == Overlay::Auto);
            if there != node.is_in_top_layer() {
                self.nodes[id].flags.set(NodeFlags::IN_TOP_LAYER, there);
                if !there {
                    self.drop_backdrop(id);
                }
                self.moved_to_other_layer(id);
            }
            asked || there
        });
        let is_modal = |&&id: &&NodeId| {
            let node = &self.nodes[id];
            let states = node.element_data().map(|e| e.element_state);
            node.flags.is_in_document()
                && states.is_some_and(|states| states.contains(ElementState::MODAL))
        };
        self.nodes.modal = elements.iter().rev().find(is_modal).copied();
        self.top_layer = elements;
    }

    /// The boxes of its parent and of the root element are built again, with it or without it
    fn moved_to_other_layer(&mut self, node_id: NodeId) {
        let parent = self.nodes[node_id].parent;
        let root = self.root_node().first_element_child().map(|root| root.id);
        for id in [Some(node_id), parent, root].into_iter().flatten() {
            self.nodes[id].insert_damage(ALL_DAMAGE);
        }
    }

    fn drop_backdrop(&mut self, node_id: NodeId) {
        let backdrop = self.nodes[node_id]
            .element_data_mut()
            .and_then(|e| e.backdrop.take());
        if let Some(backdrop) = backdrop {
            self.remove_and_drop_pe(backdrop);
        }
    }

    /// Whether `node_id` is the root element, with boxes of the top layer in it
    pub(crate) fn holds_top_layer(&self, node_id: NodeId) -> bool {
        !self.top_layer.is_empty()
            && self
                .root_node()
                .first_element_child()
                .is_some_and(|root| root.id == node_id)
    }

    pub(crate) fn has_box(&self, node_id: NodeId) -> bool {
        let node = &self.nodes[node_id];
        node.flags.is_in_document() && node.style().is_some_and(|s| !s.is_display_none())
    }

    fn wants_backdrop(&self, node_id: NodeId) -> bool {
        self.nodes[node_id].is_in_top_layer()
            && self.transition_holder() != Some(node_id)
            && self.has_box(node_id)
            && self
                .acss_backdrop_style(node_id)
                .is_some_and(|s| !s.is_display_none())
    }

    /// Box construction of `container_id`: when it is the root element, the boxes of the top layer
    /// go after its own, lowest first
    pub(crate) fn collect_top_layer(
        &mut self,
        container_id: NodeId,
        layout_children: &mut ThinVec<NodeId>,
    ) {
        if !self.holds_top_layer(container_id) || !self.has_box(container_id) {
            return;
        }
        let nodes = &self.nodes;
        self.top_layer.retain(|&id| nodes.contains_key(id));
        for at in 0..self.top_layer.len() {
            let element = self.top_layer[at];
            if !self.wants_backdrop(element) {
                self.drop_backdrop(element);
            } else if self.nodes[element].backdrop().is_none() {
                let backdrop = create_anonymous_box_node(self, element, NodeFlags::IN_TOP_LAYER);
                if let Some(data) = self.nodes[element].element_data_mut() {
                    data.backdrop = Some(backdrop);
                }
                self.acss_refresh_box(backdrop);
            }
            layout_children.extend(self.nodes[element].backdrop());
            if self.nodes[element].is_in_top_layer() && self.has_box(element) {
                layout_children.push(element);
            }
        }
    }

    /// acss computes `::backdrop` on demand and does not list its changes: refresh the ones there
    /// are after a restyle, and build the root element's boxes again when one comes or goes
    pub(crate) fn acss_refresh_backdrops(&mut self) {
        for at in 0..self.top_layer.len() {
            let element = self.top_layer[at];
            if !self.nodes.contains_key(element) {
                continue;
            }
            match (self.nodes[element].backdrop(), self.wants_backdrop(element)) {
                (Some(backdrop), true) => self.acss_refresh_box(backdrop),
                (None, false) => {}
                _ => {
                    let root = self.root_element().id;
                    self.nodes[root].insert_damage(ALL_DAMAGE);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, ElementState, NodeId};
    use markup5ever::{QualName, local_name, ns};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = crate::test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .is_some_and(|e| e.attr(local_name!("id")) == Some(name))
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    fn set(doc: &mut BaseDocument, id: &str, state: ElementState, on: bool) {
        let node = by_id(doc, id);
        doc.change_state(node, |n| {
            n.element_data_mut().unwrap().element_state.set(state, on)
        });
        doc.resolve(0.0);
    }

    fn style(doc: &mut BaseDocument, id: &str, css: &str) {
        let node = by_id(doc, id);
        let name = QualName::new(None, ns!(), local_name!("style"));
        doc.mutate().set_attribute(node, name, css);
        doc.resolve(0.0);
    }

    fn rect(doc: &BaseDocument, id: &str) -> (f32, f32, f32, f32) {
        let node = &doc.nodes[by_id(doc, id)];
        let at = node.absolute_position(0.0, 0.0);
        let size = node.final_layout().size;
        (at.x, at.y, size.width, size.height)
    }

    fn at(doc: &BaseDocument, x: f32, y: f32) -> String {
        let hit = doc.element_from_point(x, y).unwrap();
        let element = doc.nodes[hit].element_data().unwrap();
        (element.attr(local_name!("id")))
            .unwrap_or(&element.name.local)
            .to_owned()
    }

    const PAGE: &str = "<style>
        body { margin: 0 }
        #clip { transform: translate(8px, 64px); overflow: hidden; width: 50px; height: 50px; opacity: .5 }
        #top { position: fixed; z-index: 2147483647; left: 0; top: 0; width: 800px; height: 40px }
        dialog { width: 300px; height: 100px; padding: 0; border: 0 }
    </style><div id=top></div>
    <div id=clip>text <span id=s>before <dialog open id=d><b id=b>x</b></dialog> after</span></div>";

    #[test]
    fn a_modal_dialog_is_clipped_and_moved_by_no_ancestor_and_covers_the_page() {
        let mut doc = load(PAGE);
        assert_eq!(at(&doc, 400.0, 20.0), "top");
        let line = rect(&doc, "clip");
        set(&mut doc, "d", ElementState::MODAL, true);
        assert_eq!(rect(&doc, "d"), (250.0, 250.0, 300.0, 100.0));
        assert_eq!(rect(&doc, "clip"), line);
        assert_eq!(at(&doc, 252.0, 252.0), "b");
        assert_eq!(at(&doc, 500.0, 330.0), "d");
        // the backdrop is over everything else, and is the dialog's
        assert_eq!(at(&doc, 400.0, 20.0), "d");
        assert_eq!(at(&doc, 20.0, 80.0), "d");
        let backdrop = doc.nodes[by_id(&doc, "d")].backdrop().unwrap();
        let size = doc.nodes[backdrop].final_layout().size;
        assert_eq!((size.width, size.height), (800.0, 600.0));

        set(&mut doc, "d", ElementState::MODAL, false);
        assert!(!doc.nodes.contains_key(backdrop));
        assert_eq!(at(&doc, 400.0, 20.0), "top");
        assert_ne!(at(&doc, 400.0, 300.0), "d");
    }

    #[test]
    fn what_is_outside_of_a_modal_dialog_is_inert() {
        let mut doc = load(
            "<style>body, dialog { margin: 0 } #a, #x { height: 40px } dialog::backdrop { display: none }
             dialog { inset: 100px auto auto 0; width: 100px; height: 100px; border: 0; padding: 0 }
             dialog + dialog { left: 300px }</style><div id=a>text<svg width=40 height=40>
             <rect id=r width=40 height=40 /></svg></div>
             <dialog open id=d><div id=x>x</div></dialog><dialog open id=e>y</dialog>",
        );
        let hit = |doc: &BaseDocument, x| {
            let hit = doc.element_from_point(x, 10.0)?;
            Some(doc.nodes[hit].element_data()?.name.local.to_string())
        };
        let inert = |doc: &BaseDocument| {
            ["a", "d", "x", "e"].map(|id| doc.nodes[by_id(doc, id)].is_inert())
        };
        assert!(hit(&doc, 5.0).is_some());
        set(&mut doc, "d", ElementState::MODAL, true);
        assert_eq!(inert(&doc), [true, false, false, true]);
        assert_eq!(at(&doc, 5.0, 110.0), "x");
        let outside = [5.0, 40.0, 500.0].map(|x| hit(&doc, x));
        assert_eq!(outside, ["html"; 3].map(|name| Some(name.to_string())));
        // the one opened last blocks the others too
        set(&mut doc, "e", ElementState::MODAL, true);
        assert_eq!(inert(&doc), [true, true, true, false]);
        let e = by_id(&doc, "e");
        doc.mutate().remove_and_drop_node(e);
        doc.resolve(0.0);
        assert!(!doc.nodes[by_id(&doc, "x")].is_inert());
        set(&mut doc, "d", ElementState::MODAL, false);
        assert!(!doc.nodes[by_id(&doc, "a")].is_inert());
        assert!(hit(&doc, 5.0).is_some());
    }

    #[test]
    fn what_is_around_the_top_layer_is_not_hovered_with_it() {
        let mut doc = load(
            "<style>body, p { margin: 0 } p, i { height: 40px; display: block }
             p { position: absolute; inset: 0 auto auto 0; width: 100px }</style>
             <div id=a><p id=p><i id=i>x</i></p></div><div id=b style=\"height: 90px\"></div>",
        );
        let states = |doc: &BaseDocument, is: fn(&crate::Node) -> bool| {
            let ids = ["a", "p", "i"].map(|id| by_id(doc, id));
            ids.map(|id| is(&doc.nodes[id]))
        };
        doc.set_hover_to(5.0, 5.0);
        doc.active_node();
        assert_eq!(states(&doc, crate::Node::is_hovered), [true; 3]);
        assert_eq!(states(&doc, crate::Node::is_active), [true; 3]);
        doc.unactive_node();
        assert_eq!(states(&doc, crate::Node::is_active), [false; 3]);

        set(&mut doc, "p", ElementState::POPOVER_OPEN, true);
        assert_eq!(states(&doc, crate::Node::is_hovered), [false, true, true]);
        doc.active_node();
        assert_eq!(states(&doc, crate::Node::is_active), [false, true, true]);
        // what was pressed goes away while it is
        let i = by_id(&doc, "i");
        doc.mutate().remove_node(i);
        doc.unactive_node();
        assert!(!doc.nodes[by_id(&doc, "p")].is_active());

        set(&mut doc, "p", ElementState::POPOVER_OPEN, false);
        doc.set_hover_to(5.0, 5.0);
        assert!(doc.nodes[by_id(&doc, "a")].is_hovered());
        doc.clear_hover();
        assert!(!doc.nodes[by_id(&doc, "a")].is_hovered());
    }

    #[test]
    fn what_is_around_the_top_layer_has_no_focus_within() {
        let mut doc = load(
            "<style>body, p { margin: 0; width: 100px; height: 40px }</style>
             <div id=a><p id=p tabindex=0><i id=i>x</i></p></div><div id=b></div>",
        );
        let within = |doc: &BaseDocument| {
            ["a", "b", "p", "i"].map(|id| doc.nodes[by_id(doc, id)].contains_focus())
        };
        let ids = ["a", "b", "p", "i"].map(|id| by_id(&doc, id));
        let [a, b, p, i] = ids;
        doc.set_focus_to(i);
        assert_eq!(within(&doc), [true, false, true, true]);
        set(&mut doc, "p", ElementState::POPOVER_OPEN, true);
        assert_eq!(within(&doc), [false, false, true, true]);
        doc.mutate().append_children(b, &[a]);
        assert_eq!(within(&doc), [false, false, true, true]);
        set(&mut doc, "p", ElementState::POPOVER_OPEN, false);
        assert_eq!(within(&doc), [true; 4]);
        set(&mut doc, "p", ElementState::POPOVER_OPEN, true);
        doc.set_focus_to(a);
        assert_eq!(within(&doc), [true, true, false, false]);
        doc.set_focus_to(p);
        assert_eq!(within(&doc), [false, false, true, false]);
        doc.clear_focus();
        assert_eq!(within(&doc), [false; 4]);

        // what goes into the top layer while it is pressed
        set(&mut doc, "p", ElementState::POPOVER_OPEN, false);
        doc.resolve(0.0);
        doc.set_hover_to(5.0, 5.0);
        doc.active_node();
        assert!(doc.nodes[a].is_active());
        set(&mut doc, "p", ElementState::POPOVER_OPEN, true);
        assert!(!doc.nodes[a].is_active());
        assert!(doc.nodes[p].is_active());
    }

    #[test]
    fn the_last_one_shown_is_on_top() {
        let mut doc = load(
            "<style>p { inset: 0; width: 100px; height: 100px; margin: 0 }
             #b { z-index: 5 }</style><p id=a popover></p><div><p id=b popover></p></div>",
        );
        set(&mut doc, "b", ElementState::POPOVER_OPEN, true);
        set(&mut doc, "a", ElementState::POPOVER_OPEN, true);
        assert_eq!(at(&doc, 50.0, 50.0), "a");
        set(&mut doc, "b", ElementState::POPOVER_OPEN, false);
        set(&mut doc, "b", ElementState::POPOVER_OPEN, true);
        assert_eq!(at(&doc, 50.0, 50.0), "b");
        // the backdrop of a popover lets the pointer through
        assert_ne!(at(&doc, 300.0, 300.0), "b");
    }

    #[test]
    fn the_backdrop_follows_its_rules() {
        let mut doc = load(
            "<style>.red::backdrop { background: rgb(255, 0, 0) }
             .none::backdrop { display: none }</style><dialog open id=d>x</dialog>",
        );
        set(&mut doc, "d", ElementState::MODAL, true);
        let d = by_id(&doc, "d");
        let color = |doc: &BaseDocument| {
            let backdrop = doc.nodes[d].backdrop()?;
            doc.nodes[backdrop].style()?.value("background-color")
        };
        let class = |doc: &mut BaseDocument, class: &str| {
            let name = QualName::new(None, ns!(), local_name!("class"));
            doc.mutate().set_attribute(d, name, class);
            doc.resolve(0.0);
        };
        assert_eq!(color(&doc).as_deref(), Some("rgba(0, 0, 0, 0.1)"));
        class(&mut doc, "red");
        assert_eq!(color(&doc).as_deref(), Some("rgb(255, 0, 0)"));
        class(&mut doc, "none");
        doc.resolve(0.0);
        assert_eq!(color(&doc), None);
        class(&mut doc, "");
        doc.resolve(0.0);
        assert_eq!(color(&doc).as_deref(), Some("rgba(0, 0, 0, 0.1)"));
    }

    #[test]
    fn a_transition_of_overlay_keeps_it_on_top() {
        let mut doc = load(
            "<style>
             body { margin: 0 }
             #over { position: fixed; z-index: 9; inset: 0 }
             #d { display: block; border: 0; padding: 0; width: 100px; height: 100px; margin: 0 }
             #d, #d::backdrop { opacity: .5; transition: overlay 1s step-end allow-discrete, opacity 1s linear }
             #d::backdrop { opacity: 0 }
             #d:popover-open, #d:popover-open::backdrop { opacity: 1 }</style>
             <div id=over></div><div popover id=d>x</div>",
        );
        let d = by_id(&doc, "d");
        let backdrop = |doc: &BaseDocument| {
            let style = doc.nodes[doc.nodes[d].backdrop()?].style()?;
            style.value("opacity")
        };
        assert_eq!(
            (at(&doc, 5.0, 5.0).as_str(), backdrop(&doc)),
            ("over", None)
        );
        set(&mut doc, "d", ElementState::POPOVER_OPEN, true);
        assert_eq!(
            (at(&doc, 5.0, 5.0).as_str(), backdrop(&doc)),
            ("over", None)
        );
        doc.resolve(0.5);
        assert_eq!(at(&doc, 5.0, 5.0), "over");
        doc.resolve(1.5);
        assert_eq!(
            (at(&doc, 5.0, 5.0).as_str(), backdrop(&doc)),
            ("d", Some("1".into()))
        );
        doc.change_state(d, |n| {
            n.element_data_mut()
                .unwrap()
                .element_state
                .remove(ElementState::POPOVER_OPEN)
        });
        doc.resolve(2.0);
        assert_eq!(at(&doc, 5.0, 5.0), "d");
        doc.resolve(2.5);
        assert_eq!(
            (at(&doc, 5.0, 5.0).as_str(), backdrop(&doc)),
            ("d", Some("0.5".into()))
        );
        doc.resolve(3.5);
        assert_eq!(
            (at(&doc, 5.0, 5.0).as_str(), backdrop(&doc)),
            ("over", None)
        );
        assert!(doc.top_layer.is_empty());
    }

    #[test]
    fn an_element_without_a_box_shows_nothing_there() {
        let mut doc = load(PAGE);
        set(&mut doc, "d", ElementState::MODAL, true);
        style(&mut doc, "clip", "display: none");
        // it still blocks the page, whose place the root element takes
        assert_eq!(at(&doc, 400.0, 20.0), "html");
        style(&mut doc, "clip", "");
        assert_eq!(at(&doc, 400.0, 300.0), "d");
        let clip = by_id(&doc, "clip");
        doc.mutate().remove_and_drop_node(clip);
        assert_ne!(at(&doc, 400.0, 20.0), "d");
        doc.resolve(0.0);
        assert_eq!(at(&doc, 400.0, 20.0), "top");
        assert!(doc.top_layer.is_empty());
    }

    #[test]
    fn what_leaves_the_document_leaves_the_top_layer() {
        for (closed, settled) in [(false, false), (true, false), (true, true)] {
            let mut doc =
                load("<div id=page>x</div><dialog id=d>y</dialog><dialog id=e>z</dialog>");
            let body = doc.nodes[by_id(&doc, "page")].dom_parent().unwrap();
            for id in ["d", "e"] {
                set(&mut doc, id, ElementState::MODAL, true);
                style(&mut doc, id, "display: block");
            }
            let d = by_id(&doc, "d");
            if closed {
                doc.change_state(d, |n| {
                    n.element_data_mut()
                        .unwrap()
                        .element_state
                        .remove(ElementState::MODAL)
                });
                if settled {
                    doc.resolve(0.0);
                }
            }
            doc.mutate().remove_node(d);
            at(&doc, 5.0, 5.0);
            doc.resolve(0.0);
            assert_eq!(doc.top_layer.len(), if closed { 1 } else { 2 });
            assert!(!doc.nodes[d].is_in_top_layer());
            doc.mutate().append_children(body, &[d]);
            doc.resolve(0.0);
            assert_eq!(doc.nodes[d].is_in_top_layer(), !closed);
            let e = by_id(&doc, "e");
            doc.mutate().remove_and_drop_node(e);
            doc.resolve(0.0);
            assert_eq!(doc.top_layer.len(), usize::from(!closed));
        }
    }

    #[test]
    fn every_kind_of_parent_leaves_it_out() {
        for parent in [
            "<div style=\"display: flex\"><i>a</i>@</div>",
            "<div style=\"display: grid\">a @ b</div>",
            "<div style=\"display: contents\">a @ b</div>",
            "<table><tr>@<td>a</td></tr></table>",
            "<div><p>a</p>@ b</div>",
            "<fieldset><legend>a</legend>@</fieldset>",
            "<ul><li>@ b</li></ul>",
            "@",
        ] {
            let dialog = "<div popover id=d style=\"width: 100px; height: 60px; padding: 0; border: 0\"><b>x</b></div>";
            // (a table takes only its own parts from the parser: the element goes into its row)
            let html = format!("<html style=\"display: block\"><body>{parent}");
            let mut doc = load(&html.replace(
                '@',
                if parent.starts_with("<table") {
                    ""
                } else {
                    dialog
                },
            ));
            if parent.starts_with("<table") {
                let mut mutator = doc.mutate();
                let cell = mutator
                    .create_element(QualName::new(None, ns!(html), local_name!("div")), vec![]);
                for (name, value) in [
                    ("id", "d"),
                    ("popover", ""),
                    ("style", "width: 100px; height: 60px; padding: 0; border: 0"),
                ] {
                    mutator.set_attribute(cell, QualName::new(None, ns!(), name.into()), value);
                }
                drop(mutator);
                let row = doc
                    .nodes
                    .iter()
                    .find(|(_, n)| {
                        n.element_data()
                            .is_some_and(|e| e.name.local == local_name!("tr"))
                    })
                    .map(|(key, _)| key)
                    .unwrap();
                doc.mutate().append_children(row, &[cell]);
                doc.resolve(0.0);
            }
            for _ in 0..2 {
                set(&mut doc, "d", ElementState::POPOVER_OPEN, true);
                assert_eq!(rect(&doc, "d"), (350.0, 270.0, 100.0, 60.0), "{parent}");
                assert_eq!(at(&doc, 440.0, 320.0), "d", "{parent}");
                set(&mut doc, "d", ElementState::POPOVER_OPEN, false);
                assert_ne!(at(&doc, 440.0, 320.0), "d", "{parent}");
            }
        }
    }

    /// Chrome 159: the static position of a box in the top layer is the start of the viewport
    #[test]
    fn a_box_without_insets_is_at_the_start_of_the_viewport() {
        let at = |css: &str| {
            let mut doc = load(&format!(
                "<!doctype html><style>html {{ margin: 20px; {css} }} \
                 #p {{ position: fixed; width: 100px; height: 50px }}</style>\
                 <p>above</p><div style='position: relative; left: 40px'><div id=p></div></div>"
            ));
            set(&mut doc, "p", ElementState::POPOVER_OPEN, true);
            let place = doc.nodes[by_id(&doc, "p")].absolute_position(0.0, 0.0);
            (place.x, place.y)
        };
        assert_eq!(at(""), (0.0, 0.0));
        assert_eq!(at("position: relative; width: 300px"), (0.0, 0.0));
        assert_eq!(at("direction: rtl; width: 300px"), (700.0, 0.0));
        #[cfg(feature = "writing-mode")]
        {
            assert_eq!(at("writing-mode: vertical-rl"), (700.0, 0.0));
            let bottom = at("writing-mode: vertical-lr; direction: rtl");
            assert_eq!(bottom, (0.0, 550.0));
        }
    }
}
