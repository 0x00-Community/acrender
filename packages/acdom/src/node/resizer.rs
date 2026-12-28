//! acrender: the corner by which the user resizes a box (`resize`, CSS UI 4 §5.1), as Chrome has it:
//! at the end of the lines at the bottom, over all that is in the box.

use acss::properties::keywords::{Resize, Visibility};
use kurbo::Rect;
use markup5ever::local_name;

use super::{Node, NodeData};
use crate::NodeId;
use crate::layout::replaced::is_replaced_element;

/// How wide and high the corner is, on the screen (it does not grow with `zoom`)
const CORNER: f64 = 15.0;

/// The physical axes in which the user can resize a box
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResizableAxes {
    pub horizontal: bool,
    pub vertical: bool,
}

/// The corner of a box that is resized by it, under the pointer
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct ResizerHit {
    pub node_id: NodeId,
    /// The point, from the border box
    pub x: f32,
    pub y: f32,
}

impl Node {
    /// acrender: the axes in which the user can resize this box: `resize` applies to scroll
    /// containers and to iframes, and to none of the root element (nor what gives it its overflow)
    pub fn resizable(&self) -> Option<ResizableAxes> {
        let resize = *self.style()?.groups.resize();
        if resize == Resize::None {
            return None;
        }
        // (what is generated has none)
        let element = self.element_data().filter(|_| !self.is_anonymous())?;
        let is_iframe = element.name.local == local_name!("iframe");
        let applies = match is_replaced_element(element) {
            true => is_iframe,
            false => self.is_scroll_container(),
        };
        let around = self.parent.and_then(|id| self.tree().get(id));
        let is_root = around.is_some_and(|node| matches!(node.data, NodeData::Document(_)));
        if !applies || is_root || self.is_non_atomic_inline() {
            return None;
        }
        let vertical_lines = self.writing_mode().is_vertical();
        let (horizontal, vertical) = match resize {
            Resize::None => (false, false),
            Resize::Both => (true, true),
            Resize::Horizontal => (true, false),
            Resize::Vertical => (false, true),
            Resize::Block => (vertical_lines, !vertical_lines),
            Resize::Inline => (!vertical_lines, vertical_lines),
        };
        Some(ResizableAxes {
            horizontal,
            vertical,
        })
    }

    /// acrender: the corner that takes the pointer, from the border box
    pub(crate) fn resizer_corner(&self) -> Rect {
        let port = self.scrollport();
        let (x0, x1) = match self.has_bar_at_left() {
            true => (port.x0, port.x0 + CORNER),
            false => (port.x1 - CORNER, port.x1),
        };
        Rect::new(x0, port.y1 - CORNER, x1, port.y1)
    }

    /// acrender: where the corner is drawn, from the border box: between the scrollbars that the
    /// page styles where there are any
    pub fn resizer_place(&self) -> Option<Rect> {
        self.resizable()?;
        let styled = self.styled_bars().and_then(|bars| bars.corner_place());
        Some(styled.unwrap_or_else(|| self.resizer_corner()))
    }

    /// acrender: the length of the scrollport that the platform's scrollbars leave to the corner
    pub(super) fn room_of_resizer(&self) -> f64 {
        match self.resizable() {
            Some(_) => CORNER,
            None => 0.0,
        }
    }

    /// acrender: the corner under a point of the border box, unless what is there takes no pointer
    pub(super) fn resizer_at_local(&self, x: f32, y: f32) -> Option<ResizerHit> {
        if !cfg!(feature = "scrollbars") {
            return None;
        }
        self.resizable()?;
        let shown = *self.style()?.groups.visibility() == Visibility::Visible;
        let corner = self.resizer_corner();
        let inside = corner.contains((f64::from(x), f64::from(y)));
        (shown && inside && !self.lets_hits_through()).then_some(ResizerHit {
            node_id: self.id,
            x,
            y,
        })
    }
}

#[cfg(all(test, feature = "scrollbars"))]
mod tests {
    use taffy::AbsoluteAxis;

    use super::*;
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, ResizerLook, test_html};

    fn load(body: &str) -> BaseDocument {
        let config = DocumentConfig {
            viewport: Some(Viewport::new(400, 300, 1.0, ColorScheme::Light)),
            ..DocumentConfig::default()
        };
        let page = format!(
            "<style>body {{ margin: 0 }} #s {{ width: 60px; height: 50px; overflow: hidden }}</style>{body}"
        );
        let mut doc = test_html::load(&page, config);
        doc.resolve(0.0);
        doc
    }

    fn by_id(doc: &BaseDocument, name: &str) -> NodeId {
        doc.get_element_by_id(name).unwrap()
    }

    fn axes(tag: &str, style: &str) -> Option<(bool, bool)> {
        let doc = load(&format!("<{tag} id=s style='{style}'></{tag}>"));
        let axes = doc.get_node(by_id(&doc, "s")).unwrap().resizable()?;
        Some((axes.horizontal, axes.vertical))
    }

    /// Chrome 159
    #[test]
    fn scroll_containers_and_iframes_are_resized() {
        assert_eq!(axes("div", ""), None);
        assert_eq!(axes("div", "resize: both"), Some((true, true)));
        assert_eq!(axes("div", "resize: horizontal"), Some((true, false)));
        assert_eq!(axes("div", "resize: vertical"), Some((false, true)));
        assert_eq!(axes("div", "resize: inline"), Some((true, false)));
        assert_eq!(axes("div", "resize: block"), Some((false, true)));
        let vertical = "writing-mode: vertical-rl; resize: inline";
        assert_eq!(axes("div", vertical), Some((false, true)));
        assert_eq!(axes("div", "resize: both; overflow: visible"), None);
        assert_eq!(axes("div", "resize: both; overflow: clip"), None);
        assert_eq!(axes("span", "resize: both"), None);
        assert_eq!(axes("canvas", "resize: both"), None);
        let made = "<style>#s::before { content: ''; display: block; overflow: hidden; resize: both }</style>";
        let doc = load(&format!("{made}<div id=s></div>"));
        let before = doc.get_node(by_id(&doc, "s")).unwrap().before().unwrap();
        assert_eq!(doc.get_node(before).unwrap().resizable(), None);
        assert_eq!(axes("iframe", "resize: both"), Some((true, true)));
        assert_eq!(axes("textarea", ""), Some((true, true)));
        assert_eq!(axes("textarea", "resize: none"), None);
    }

    fn at(doc: &BaseDocument, x: f32, y: f32) -> (NodeId, bool) {
        let hit = doc.hit(x, y).unwrap().node_id;
        (hit, doc.resizer_at(x, y) == Some(hit))
    }

    #[test]
    fn the_corner_takes_the_pointer_over_what_is_in_the_box() {
        let inner =
            "<div id=c style='position: relative; z-index: 5; width: 90px; height: 90px'></div>";
        let doc = load(&format!("<div id=s style='resize: both'>{inner}</div>"));
        let (s, c) = (by_id(&doc, "s"), by_id(&doc, "c"));
        assert_eq!(at(&doc, 44.0, 40.0), (c, false));
        assert_eq!(at(&doc, 45.0, 34.0), (c, false));
        assert_eq!(at(&doc, 45.0, 35.0), (s, true));
        assert_eq!(at(&doc, 59.0, 49.0), (s, true));

        let over = "<div id=c style='position: absolute; top: 0; width: 90px; height: 90px'></div>";
        let doc = load(&format!("<div id=s style='resize: both'></div>{over}"));
        assert_eq!(at(&doc, 50.0, 40.0), (by_id(&doc, "c"), false));

        for style in ["pointer-events: none", "visibility: hidden"] {
            let doc = load(&format!("<div id=s style='resize: both; {style}'></div>"));
            assert_eq!(doc.resizer_at(50.0, 40.0), None, "{style}");
        }
    }

    #[test]
    fn the_corner_is_in_the_borders_at_the_end_of_the_lines() {
        let place = |style: &str| {
            let doc = load(&format!("<div id=s style='resize: both; {style}'></div>"));
            doc.get_node(by_id(&doc, "s")).unwrap().resizer_place()
        };
        assert_eq!(place(""), Some(Rect::new(45.0, 35.0, 60.0, 50.0)));
        let bordered = Rect::new(50.0, 40.0, 65.0, 55.0);
        assert_eq!(place("border: 5px solid"), Some(bordered));
        let left = Rect::new(0.0, 35.0, 15.0, 50.0);
        assert_eq!(place("direction: rtl"), Some(left));
        assert_eq!(place("zoom: 2"), Some(Rect::new(105.0, 85.0, 120.0, 100.0)));
    }

    #[test]
    fn scrollbars_end_at_the_corner() {
        let long = "<div style='width: 90px; height: 500px'></div>";
        let doc = load(&format!(
            "<div id=s style='resize: both; overflow: auto'>{long}</div>"
        ));
        let s = by_id(&doc, "s");
        doc.get_node(s)
            .unwrap()
            .scrollbar_thumb(AbsoluteAxis::Vertical)
            .unwrap();
        let mut doc = doc;
        doc.scroll_node_by(s, 0.0, -5000.0, |_| {});
        let thumb = doc
            .get_node(s)
            .unwrap()
            .scrollbar_thumb(AbsoluteAxis::Vertical);
        assert_eq!(thumb.unwrap().y1, 35.0);

        // (Chrome 159) one that the page styles leaves it a square, two what is between them
        let bars = "<style>#s { resize: both; overflow: auto } ::-webkit-scrollbar { width: 8px; height: 12px }</style>";
        let place = |inner: &str| {
            let doc = load(&format!("{bars}<div id=s>{inner}</div>"));
            let node = doc.get_node(by_id(&doc, "s")).unwrap();
            (
                node.resizer_place().unwrap(),
                node.styled_bars().unwrap().places().collect::<Vec<_>>(),
            )
        };
        let (corner, places) = place("<div style='height: 500px'></div>");
        assert_eq!(corner, Rect::new(52.0, 42.0, 60.0, 50.0));
        assert_eq!(places, [Rect::new(52.0, 0.0, 60.0, 42.0), corner]);
        let (corner, places) = place(long);
        assert_eq!(corner, Rect::new(52.0, 38.0, 60.0, 50.0));
        assert_eq!(places.last(), Some(&corner));
        let (corner, _) = place("");
        assert_eq!(corner, Rect::new(45.0, 35.0, 60.0, 50.0));
    }

    #[test]
    fn a_page_styles_the_corner() {
        let look = |doc: &BaseDocument| doc.get_node(by_id(doc, "s")).unwrap().resizer_look();
        let doc = load("<div id=s style='resize: both'></div>");
        assert_eq!(look(&doc), ResizerLook::Plain);
        let hidden = "<style>::-webkit-resizer { display: none }</style>";
        let doc = load(&format!("{hidden}<div id=s style='resize: both'></div>"));
        assert_eq!(look(&doc), ResizerLook::Styled(None));

        let styled = "<style>.r::-webkit-resizer { border: 2px solid } .n { resize: none !important }</style>";
        let mut doc = load(&format!(
            "{styled}<div id=s class=r style='resize: both'></div>"
        ));
        let s = by_id(&doc, "s");
        let ResizerLook::Styled(Some(part)) = look(&doc) else {
            panic!("no box of the corner");
        };
        let layout = doc.get_node(part).unwrap().final_layout();
        assert_eq!((layout.location.x, layout.location.y), (45.0, 35.0));
        assert_eq!((layout.size.width, layout.border.left), (15.0, 2.0));
        let class = crate::qual_name!("class");
        doc.mutate().set_attribute(s, class.clone(), "");
        doc.resolve(0.0);
        assert_eq!(look(&doc), ResizerLook::Plain);
        assert!(doc.get_node(part).is_none());
        doc.mutate().set_attribute(s, class.clone(), "r");
        doc.resolve(0.0);
        assert!(matches!(look(&doc), ResizerLook::Styled(Some(_))));
        doc.mutate().set_attribute(s, class, "r n");
        doc.resolve(0.0);
        assert_eq!(look(&doc), ResizerLook::Plain);
        assert_eq!(doc.get_node(s).unwrap().resizer_place(), None);
    }
}
