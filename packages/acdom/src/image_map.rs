//! acrender: image maps (HTML "Image maps"): over an `<img usemap>` the pointer is on the `<area>`
//! of the `<map>` that is at the point.

use kurbo::{BezPath, Circle, Point, Rect, Shape};
use markup5ever::{local_name, ns};

use crate::node::{Node, parse_float};
use crate::traits::events::HitResult;
use crate::traversal::TreeTraverser;
use crate::{BaseDocument, NodeId};

fn is_html(node: &Node, tag: &markup5ever::LocalName) -> bool {
    node.element_data()
        .is_some_and(|el| el.name.ns == ns!(html) && el.name.local == *tag)
}

pub(crate) fn is_map(node: &Node) -> bool {
    is_html(node, &local_name!("map"))
}

/// The HTML rules for parsing a list of floating-point numbers
fn numbers(text: &str) -> Vec<f64> {
    text.split(|c: char| c.is_ascii_whitespace() || matches!(c, ',' | ';'))
        .filter_map(|piece| {
            piece
                .find(|c: char| c.is_ascii_digit() || matches!(c, '.' | '-'))
                .map(|at| &piece[at..])
        })
        .map(|number| parse_float(number).unwrap_or(0.0))
        .collect()
}

enum Area {
    /// All of the image that no other area has
    Rest,
    At(bool),
}

/// Whether `area` has the point `at` of its image
fn area(area: &Node, at: Point) -> Area {
    let shape = area.attr(local_name!("shape")).unwrap_or_default();
    let is = |names: &[&str]| names.iter().any(|name| shape.eq_ignore_ascii_case(name));
    if is(&["default"]) {
        return Area::Rest;
    }
    let coords = numbers(area.attr(local_name!("coords")).unwrap_or_default());
    Area::At(match coords[..] {
        [x, y, radius, ..] if is(&["circle", "circ"]) => {
            radius > 0.0 && Circle::new((x, y), radius).contains(at)
        }
        _ if is(&["circle", "circ"]) => false,
        _ if is(&["poly", "polygon"]) => {
            let mut path = BezPath::new();
            for (n, &[x, y]) in coords.as_chunks().0.iter().enumerate() {
                match n {
                    0 => path.move_to((x, y)),
                    _ => path.line_to((x, y)),
                }
            }
            path.close_path();
            coords.len() >= 6 && path.winding(at) % 2 != 0
        }
        [x0, y0, x1, y1, ..] => Rect::from_points((x0, y0), (x1, y1)).contains(at),
        _ => false,
    })
}

impl BaseDocument {
    /// `node_id`, a `<map>`, came into the document or left it
    pub(crate) fn map_element_moved(&mut self, node_id: NodeId, is_in: bool) {
        self.map_elements.retain(|&id| id != node_id);
        if is_in {
            self.map_elements.push(node_id);
        }
    }

    /// The `<area>` that is at `hit`, when that is on an image with a map: its points are from the
    /// corner of the image's border box (as in Chrome 159; the standard says the content box)
    pub(crate) fn area_at(&self, hit: &HitResult) -> Option<NodeId> {
        if self.map_elements.is_empty() {
            return None;
        }
        let image = self.nodes.get(hit.node_id)?;
        let element = image.element_data()?;
        if !is_html(image, &local_name!("img")) || element.missing_image().is_some() {
            return None;
        }
        let (_, name) = element.attr(local_name!("usemap"))?.split_once('#')?;
        let map = self.map_named(name, hit.node_id)?;
        let zoom = f64::from(image.effective_zoom());
        let at = Point::new(f64::from(hit.x) / zoom, f64::from(hit.y) / zoom);
        let mut rest = None;
        for node in TreeTraverser::new_with_root(self, map)
            .filter_map(|id| self.nodes.get(id))
            .filter(|node| is_html(node, &local_name!("area")))
        {
            match area(node, at) {
                Area::Rest => rest = rest.or(Some(node.id)),
                Area::At(true) => return Some(node.id),
                Area::At(false) => {}
            }
        }
        rest
    }

    /// The first `<map>` of that name or id in the tree that `beside` is in
    fn map_named(&self, name: &str, beside: NodeId) -> Option<NodeId> {
        let is_named = |id: NodeId| {
            self.nodes.get(id).is_some_and(|map| {
                let own = map.attr(local_name!("name"));
                map.attr(local_name!("id")) == Some(name)
                    || own.is_some_and(|own| own.strip_prefix('#').unwrap_or(own) == name)
            })
        };
        let maps = self
            .map_elements
            .iter()
            .copied()
            .filter(|&id| !name.is_empty() && is_named(id));
        let mut maps = maps.peekable();
        maps.peek()?;
        let tree = self.top_of_tree(beside);
        maps.filter(|&id| self.top_of_tree(id) == tree)
            .min_by(|&a, &b| self.tree_order(a, b))
    }

    /// The root of the tree that `id` is in: the document, or a shadow root
    fn top_of_tree(&self, mut id: NodeId) -> NodeId {
        while let Some(parent) = self.nodes.get(id).and_then(|node| node.parent) {
            id = parent;
        }
        id
    }
}

#[cfg(all(test, feature = "floats"))]
mod tests {
    use std::sync::{Arc, Mutex};

    use crate::traits::net::{NetHandler, NetProvider, Request};
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, qual_name};

    /// Pictures that stay on their way
    #[derive(Default)]
    struct Slow(Mutex<Vec<Box<dyn NetHandler>>>);

    impl NetProvider for Slow {
        fn fetch(&self, _: usize, _: Request, handler: Box<dyn NetHandler>) {
            self.0.lock().unwrap().push(handler);
        }
    }

    fn load(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 400, 1.0, ColorScheme::Light)),
            base_url: Some("https://a.test/".to_owned()),
            net_provider: Some(Arc::new(Slow::default())),
            ..DocumentConfig::default()
        };
        let html = format!(
            "<style>body {{ margin: 0 }} img {{ display: block; width: 100px; height: 100px }}</style>{body}"
        );
        let mut doc = crate::test_html::load(&html, config);
        doc.resolve(0.0);
        doc
    }

    /// What is at each point, by its id
    fn at(doc: &BaseDocument, points: &[(f32, f32)]) -> Vec<String> {
        let name = |&(x, y): &(f32, f32)| {
            let node = doc.element_from_point(x, y)?;
            let id = doc.get_node(node)?.attr(markup5ever::local_name!("id"))?;
            Some(id.to_owned())
        };
        (points.iter().map(name))
            .map(Option::unwrap_or_default)
            .collect()
    }

    const MAP: &str = "<img id=i src=a.png usemap='x#m'>
        <map name=m>
            <area id=rest shape=default>
            <area id=rect coords='10,10,30,30'>
            <area id=turned shape=RECT coords='90 30;70 10'>
            <area id=circle shape=circle coords='20,60,10'>
            <area id=none shape=circle coords='80,60,0'>
            <area id=star shape=poly coords='40,40,60,40,60,60,40,60,40,45,55,45,55,55,40,55'>
        </map>";

    #[test]
    fn a_point_of_an_image_is_on_the_area_of_its_map() {
        let doc = load(MAP);
        let points = [
            (11.0, 11.0),
            (80.0, 20.0),
            (20.0, 55.0),
            (12.0, 52.0),
            (80.0, 60.0),
            (42.0, 42.0),
            (50.0, 50.0),
        ];
        assert_eq!(
            at(&doc, &points),
            ["rect", "turned", "circle", "rest", "rest", "star", "rest"]
        );
        let image = doc.query_selector("img").unwrap().unwrap();
        assert_eq!(doc.elements_from_point(11.0, 11.0).first(), Some(&image));
    }

    #[test]
    fn a_point_that_no_area_has_is_on_the_image() {
        let mut doc = load(
            "<img id=i src=a.png usemap=#m><map id=map name='#m'><area id=a coords=0,0,50,50></map>",
        );
        assert_eq!(at(&doc, &[(60.0, 60.0), (20.0, 20.0)]), ["i", "a"]);
        doc.set_hover_to(20.0, 20.0);
        assert!(doc.query_selector("#a:hover").unwrap().is_some());
        assert!(doc.query_selector("#i:hover").unwrap().is_none());
        let map = doc.get_element_by_id("map").unwrap();
        doc.mutate().set_attribute(map, qual_name!("name"), "M");
        assert_eq!(at(&doc, &[(20.0, 20.0)]), ["i"]);
        doc.mutate().set_attribute(map, qual_name!("id"), "m");
        assert_eq!(at(&doc, &[(20.0, 20.0)]), ["a"]);
        doc.mutate().clear_attribute(map, qual_name!("id"));
        doc.mutate().set_attribute(map, qual_name!("name"), "m");
        assert_eq!(at(&doc, &[(20.0, 20.0)]), ["a"]);
        doc.mutate().remove_node(map);
        assert_eq!(at(&doc, &[(20.0, 20.0)]), ["i"]);
    }

    #[test]
    fn the_first_map_of_a_name_counts_and_a_zoom_scales_its_areas() {
        let doc = load(
            "<img id=i src=a.png usemap=#m style='width: 50px; height: 50px; zoom: 2'>
            <map name=m><area id=a coords=0,0,30,30></map><map name=m><area id=b shape=default></map>",
        );
        assert_eq!(at(&doc, &[(59.0, 59.0), (61.0, 61.0)]), ["a", "i"]);
    }

    #[test]
    fn an_image_that_is_not_there_has_no_map() {
        let doc = load("<img id=i alt=text usemap=#m><map name=m><area id=a shape=default></map>");
        assert_eq!(at(&doc, &[(5.0, 5.0)]), ["i"]);
    }
}
