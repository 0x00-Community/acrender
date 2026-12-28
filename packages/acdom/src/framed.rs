//! acrender: what the `<iframe>` a document is in asks of it by its own attributes
//! (https://html.spec.whatwg.org/#the-page): the margins of its body and whether it can be scrolled

use std::fmt::Write as _;

use crate::BaseDocument;
use crate::hints::{Hints, parse_non_negative_integer};
use crate::layout::damage::ALL_DAMAGE;
use crate::traits::node_id::NodeId;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FrameOwner {
    /// `marginwidth` and `marginheight` in CSS px, which the attributes of the `<body>` go before
    pub margin_width: Option<u32>,
    pub margin_height: Option<u32>,
    /// `scrolling=no`: it shows no scrollbars and only scripts scroll it, whatever its styles say
    pub is_fixed: bool,
}

impl FrameOwner {
    /// What the attributes of these values say
    pub fn of(width: Option<&str>, height: Option<&str>, scrolling: Option<&str>) -> FrameOwner {
        let is_fixed = scrolling.is_some_and(|scrolling| {
            let mut never = ["no", "off", "noscroll"].into_iter();
            never.any(|value| scrolling.eq_ignore_ascii_case(value))
        });
        FrameOwner {
            margin_width: width.and_then(parse_non_negative_integer),
            margin_height: height.and_then(parse_non_negative_integer),
            is_fixed,
        }
    }
}

impl BaseDocument {
    /// The document is in a frame of these attributes
    pub fn set_frame_owner(&mut self, owner: FrameOwner) {
        if self.frame_owner == owner {
            return;
        }
        let is_fixed = owner.is_fixed;
        let was_fixed = std::mem::replace(&mut self.frame_owner, owner).is_fixed;
        if let Some(body) = self.find_body_node().map(|body| body.id) {
            self.acss.feed.changed(body);
        }
        if is_fixed != was_fixed
            && let Some(root) = self.try_root_element().map(|root| root.id)
        {
            self.nodes[root].insert_damage(ALL_DAMAGE);
        }
    }

    pub fn frame_owner(&self) -> &FrameOwner {
        &self.frame_owner
    }

    /// The hints of `node` and, under them, those the frame has for the body
    pub(crate) fn with_hints_of_the_frame(&self, node: NodeId, hints: Hints) -> Hints {
        let FrameOwner {
            margin_width: width,
            margin_height: height,
            ..
        } = self.frame_owner;
        if width.or(height).is_none() || self.find_body_node().is_none_or(|body| body.id != node) {
            return hints;
        }
        let Hints::Html(own) = hints else {
            return hints;
        };
        let mut text = String::new();
        if let Some(px) = width {
            let _ = write!(text, "margin-left:{px}px;margin-right:{px}px;");
        }
        if let Some(px) = height {
            let _ = write!(text, "margin-top:{px}px;margin-bottom:{px}px;");
        }
        Hints::Html(text + &own)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_html::load;
    use acss::properties::keywords::Overflow;

    fn margins(doc: &BaseDocument) -> [String; 4] {
        let body = doc.find_body_node().unwrap().id;
        let of = |side: &str| doc.resolved_style_value(body, &format!("margin-{side}"));
        ["top", "right", "bottom", "left"].map(of)
    }

    #[test]
    fn the_frame_gives_the_body_its_margins() {
        let mut doc = load("<body leftmargin=20><p>text", Default::default());
        doc.set_frame_owner(FrameOwner::of(Some("5"), Some(" 7px"), None));
        doc.resolve(0.0);
        assert_eq!(margins(&doc), ["7px", "20px", "7px", "20px"]);
        doc.set_frame_owner(FrameOwner::of(Some("x"), Some("0"), None));
        doc.resolve(0.0);
        assert_eq!(margins(&doc), ["0px", "20px", "0px", "20px"]);
        doc.set_frame_owner(FrameOwner::default());
        doc.resolve(0.0);
        assert_eq!(margins(&doc), ["8px", "20px", "8px", "20px"]);

        let mut styled = load(
            "<style>body { margin: 3px }</style><p>text",
            Default::default(),
        );
        styled.set_frame_owner(FrameOwner::of(Some("5"), Some("5"), None));
        styled.resolve(0.0);
        assert_eq!(margins(&styled), ["3px"; 4]);
    }

    #[test]
    fn a_frame_may_keep_its_document_from_being_scrolled() {
        let mut doc = load(
            "<style>html { overflow: scroll }</style><p>text",
            Default::default(),
        );
        doc.resolve(0.0);
        assert_eq!(doc.viewport_overflow().y, Overflow::Scroll);
        doc.set_frame_owner(FrameOwner::of(None, None, Some("NO")));
        doc.resolve(0.0);
        assert_eq!(doc.viewport_overflow().y, Overflow::Hidden);
        doc.set_frame_owner(FrameOwner::of(None, None, Some("yes")));
        doc.resolve(0.0);
        assert_eq!(doc.viewport_overflow().y, Overflow::Scroll);
    }
}
