//! acrender: relayout from acss. Its change list says which boxes need what
//! (`acss::Engine::take_changes`, applied by styles.rs), and after a layout pass acss re-evaluates
//! `@container` rules and container units against the sizes layout produced
//! (`acss::Engine::containers_changed`), relaying out until they settle.

use super::{Facts, id};
use crate::layout::damage::RestyleDamage;
use crate::{BaseDocument, NodeId};

/// acrender: container query rounds over the document's life, logged when it is dropped
#[derive(Default, Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct RelayoutCounts {
    /// relayouts because a container's size changed what its contents match
    pub container_rounds: u64,
    /// resolves whose container sizes came back to sizes seen earlier in the same resolve
    pub container_cycles: u64,
    /// resolves that still changed a container after `acss::Engine::CONTAINER_ROUNDS` relayouts
    pub container_unsettled: u64,
    /// change lists acss could not keep whole (every box was restyled instead)
    pub incomplete: u64,
}

/// acrender: the per-document relayout state
#[derive(Default)]
pub(crate) struct Relayout {
    pub(crate) counts: RelayoutCounts,
}

type Sizes = Vec<(u64, Option<(u32, u32)>)>;

fn log_warning(line: String) {
    log::warn!("{line}");
}

impl BaseDocument {
    /// acrender: after acss restyled, its change list gives the boxes their styles and damage
    pub(crate) fn acss_take_damage(&mut self) {
        let (changes, complete) = self.acss.engine.get_mut().take_changes();
        if !complete {
            self.acss.relayout.counts.incomplete += 1;
        }
        self.acss_store_styles(&changes, complete);
        self.acss_refresh_file_buttons();
        self.acss_refresh_placeholders();
        self.acss_settle_top_layer();
        self.acss_refresh_backdrops();
        #[cfg(feature = "svg")]
        self.settle_svg_refs();
        // acrender: the viewport may take its overflow from another element after this restyle
        self.update_viewport_overflow_element();
    }

    /// acrender: after a layout pass, let acss see the container sizes it produced; with the switch,
    /// restyle and relayout while they change what the containers' contents match, at most
    /// `acss::Engine::CONTAINER_ROUNDS` times, stopping early when the sizes come back to ones this
    /// resolve already laid out (a loop: Taffy has no size containment, so a container's contents
    /// can still size it). Returns the damage that reached the root.
    pub(crate) fn acss_settle_containers(&mut self, root: NodeId) -> RestyleDamage {
        let mut root_damage = RestyleDamage::empty();
        let mut seen = vec![self.acss_container_sizes()];
        for _ in 0..acss::Engine::CONTAINER_ROUNDS {
            let changed = self
                .acss
                .engine
                .borrow_mut()
                .containers_changed(&Facts(self));
            if !changed {
                return root_damage;
            }
            self.acss.engine.borrow_mut().restyle(&Facts(self));
            // a container query can start an animation or a transition
            self.acss_after_restyle();
            self.acss.relayout.counts.container_rounds += 1;
            self.acss_take_damage();
            root_damage |= self.propagate_damage_flags(root);
            self.resolve_layout_children();
            self.resolve_deferred_tasks();
            self.resolve_layout();
            let sizes = self.acss_container_sizes();
            // the same sizes as the pass before: settled (the next check finds no change)
            if seen.last() == Some(&sizes) {
                continue;
            }
            if seen.contains(&sizes) {
                self.acss.relayout.counts.container_cycles += 1;
                log_warning(format!(
                    "acss: url={} container sizes came back to earlier ones after {} relayouts; stopped",
                    self.url(),
                    seen.len()
                ));
                return root_damage;
            }
            seen.push(sizes);
        }
        let unsettled = self
            .acss
            .engine
            .borrow_mut()
            .containers_changed(&Facts(self));
        if unsettled {
            self.acss.relayout.counts.container_unsettled += 1;
            log_warning(format!(
                "acss: url={} container sizes still changing after {} relayouts; the next restyle sees them",
                self.url(),
                acss::Engine::CONTAINER_ROUNDS
            ));
        }
        root_damage
    }

    /// acrender: the laid-out size of every element acss styles as a size container, to spot
    /// sizes coming back
    fn acss_container_sizes(&self) -> Sizes {
        let facts = Facts(self);
        self.nodes
            .iter()
            .filter(|(key, node)| {
                node.is_element()
                    && self
                        .acss
                        .engine
                        .borrow()
                        .style(id(*key))
                        .is_some_and(|s| s.groups.container_type().size.is_some())
            })
            .map(|(key, _)| {
                let size = acss::Host::container_size(&facts, id(key));
                (key.as_u64(), size.map(|(w, h)| (w.to_bits(), h.to_bits())))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};

    use crate::test_html;
    use crate::{BaseDocument, DocumentConfig, NodeId};

    fn load(html: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(800, 600, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(html, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.nodes
            .iter()
            .find(|(_, n)| {
                n.element_data()
                    .and_then(|e| e.attrs().iter().find(|a| &*a.name.local == "id"))
                    .is_some_and(|a| a.value.as_str() == name)
            })
            .map(|(key, _)| key)
            .unwrap()
    }

    fn width(doc: &BaseDocument, name: &str) -> f32 {
        doc.nodes[by_id(doc, name)].final_layout().size.width
    }

    #[test]
    fn size_free_calc_size_lays_out_as_its_length() {
        // the endpoints of an interpolate-size animation are calc-size(auto, 10px + (0 * size));
        // Taffy cannot size by a basis, so only these become lengths, the rest stay their basis
        let html = r#"<style>
            body { margin: 0 }
            #p { width: 200px }
            #a { width: calc-size(any, 20px); height: calc-size(auto, 10px + (0 * size)) }
            #b { width: calc-size(50%, size * 0.5); height: 10px }
            #c { width: calc-size(auto, size); height: 10px }
            #d { width: 30px; height: 10px; min-width: calc-size(auto, 40px + (size * 0)) }
        </style>
        <div id=p><div id=a></div><div id=b></div><div id=c></div><div id=d></div></div>"#;
        let doc = load(html);
        let height = |name: &str| doc.nodes[by_id(&doc, name)].final_layout().size.height;
        assert_eq!(
            [
                width(&doc, "a"),
                width(&doc, "b"),
                width(&doc, "c"),
                width(&doc, "d")
            ],
            [20.0, 50.0, 200.0, 40.0]
        );
        assert_eq!(height("a"), 10.0);
    }

    #[test]
    fn each_size_free_calculation_is_its_own() {
        let html = r#"<style>
            body { margin: 0 }
            #p { width: 200px }
            #p div { height: 10px }
        </style>
        <div id=p>
            <div id=a style="width: calc-size(any, 10px + 10%)"></div>
            <div id=b style="width: calc-size(any, 10px + 20%)"></div>
            <div id=c style="width: calc-size(any, 10px + 30%)"></div>
        </div>"#;
        let doc = load(html);
        assert_eq!(
            ["a", "b", "c"].map(|name| width(&doc, name)),
            [30.0, 50.0, 70.0]
        );
    }

    #[test]
    fn container_queries_size_boxes_after_layout() {
        let html = r#"<style>
            body { margin: 0 }
            #wide { width: 600px; container-type: inline-size }
            #narrow { width: 300px; container-type: inline-size }
            .item { width: 100px; height: 10px }
            @container (width > 400px) { .item { width: 50% } }
            .unit { width: 10cqw; height: 10px }
        </style>
        <div id=wide><div id=a class=item></div><div id=ua class=unit></div></div>
        <div id=narrow><div id=b class=item></div><div id=ub class=unit></div></div>"#;
        let doc = load(html);
        assert_eq!(width(&doc, "a"), 300.0);
        assert_eq!(width(&doc, "b"), 100.0);
        assert_eq!(width(&doc, "ua"), 60.0);
        assert_eq!(width(&doc, "ub"), 30.0);
        let counts = doc.acss.relayout.counts;
        assert_eq!(counts.container_rounds, 1, "{counts:?}");
        assert_eq!(counts.container_cycles + counts.container_unsettled, 0);
    }

    /// An inline-size container is sized without its contents (size containment), so a query on
    /// its width cannot change it: Chrome 159 gives the shrink-to-fit container 0 and the item
    /// 150px, with no loop
    #[test]
    fn an_inline_size_container_is_sized_without_its_contents() {
        let html = r#"<style>
            body { margin: 0 }
            #c { display: inline-block; container-type: inline-size }
            #i { width: 150px; height: 10px }
            @container (width > 100px) { #i { width: 50px } }
        </style>
        <div id=c><div id=i></div></div>"#;
        let doc = load(html);
        assert_eq!((width(&doc, "c"), width(&doc, "i")), (0.0, 150.0));
        let counts = doc.acss.relayout.counts;
        assert_eq!(
            counts.container_cycles + counts.container_unsettled,
            0,
            "{counts:?}"
        );
    }

    /// Lay `html` out, set `class` on `#target`, resolve again and give `#box`'s width
    fn after_class_change(html: &str, class: &str) -> f32 {
        let mut doc = load(html);
        let target = by_id(&doc, "target");
        {
            let mut m = doc.mutate();
            m.set_attribute(
                target,
                markup5ever::QualName::new(None, markup5ever::ns!(), "class".into()),
                class,
            );
        }
        doc.resolve(0.0);
        width(&doc, "box")
    }

    #[test]
    fn acss_decides_relayout() {
        // a container query flips when its container widens: only acss's change list knows
        let container = r#"<style>
            body { margin: 0 }
            #target { width: 400px; container-type: inline-size } #target.wide { width: 600px }
            #box { width: 10px; height: 10px }
            @container (width > 500px) { #box { width: 20px } }
        </style>
        <div id=target><div id=box></div></div>"#;
        assert_eq!(after_class_change(container, "wide"), 20.0);
    }

    #[test]
    fn only_the_effective_zoom_changed_is_relayout() {
        // #box's own values stay the same; only its effective zoom doubles, and #target's
        // content box (100% of #outer) does not change
        let zoom = r#"<style>
            body { margin: 0 }
            #outer { width: 400px } #target { width: 100% } #box { width: 100px; height: 10px }
            .zoomed { zoom: 2 }
        </style>
        <div id=outer><div id=target><div id=box></div></div></div>"#;
        assert_eq!(after_class_change(zoom, "zoomed"), 200.0);
    }
}
