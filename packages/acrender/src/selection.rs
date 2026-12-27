//! acrender: how the selected text of a document looks: which text is selected, and the colours the
//! page's `::selection` rules give it
//!
//! A highlight inherits along the elements property by property (css-pseudo-4): each look takes what
//! the rules of its element declare and the rest from its parent's. What Chrome 159 does with it:
//! once a colour or a background is declared the default highlight is gone (no background declared is
//! none), the declared colour goes for the glyphs (over `-webkit-text-fill-color`) and their
//! decorations, and once any rule applies the text's own shadows are not drawn.

use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use acdom::node::{TextBrush, text_range_geometry};
use acdom::{BaseDocument, NodeId};
use parley::Layout;

use crate::SELECTION_COLOR;
use crate::color::Color;
use crate::text::{TextShadow, text_shadows};
use crate::values;

/// The look of the selected text of one element
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Look {
    background: Option<Color>,
    pub(crate) color: Option<Color>,
    /// The shadows of the selected glyphs; `None` when no rule applies (they keep their own)
    pub(crate) shadows: Option<Arc<[TextShadow]>>,
}

impl Look {
    /// Of what cannot be selected: the selection goes over it without showing
    fn none() -> Self {
        Self {
            background: Some(Color::TRANSPARENT),
            ..Self::default()
        }
    }

    /// The highlight behind the text; `None` when nothing shows
    pub(crate) fn highlight(&self) -> Option<Color> {
        match (self.background, self.color) {
            (Some(declared), _) => Some(declared).filter(|c| c.components[3] > 0.0),
            (None, Some(_)) => None,
            (None, None) => Some(SELECTION_COLOR),
        }
    }

    fn repaints_text(&self) -> bool {
        self.color.is_some() || self.shadows.is_some()
    }
}

/// The selected part of an inline root's (or a text field's) text and the looks of the elements in it
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Selected {
    pub(crate) range: (usize, usize),
    /// Whether the selection goes on after the end of the text
    pub(crate) goes_on: bool,
    /// The elements that have a look of their own; the default highlight for any other
    looks: Vec<(NodeId, Look)>,
}

impl Selected {
    /// The look of the text of `node`
    pub(crate) fn look(&self, node: NodeId) -> Option<&Look> {
        self.looks
            .iter()
            .find_map(|(id, look)| (*id == node).then_some(look))
    }

    pub(crate) fn highlight(&self, node: NodeId) -> Option<Color> {
        self.look(node)
            .map_or(Some(SELECTION_COLOR), Look::highlight)
    }

    /// Whether some element's look is not the default
    pub(crate) fn styled(&self) -> bool {
        !self.looks.is_empty()
    }

    /// Where the glyphs that are drawn in other colours are, by line; `None` when none are
    pub(crate) fn repainted(&self, layout: &Layout<TextBrush>) -> Option<Repainted> {
        let any = self.looks.iter().any(|(_, look)| look.repaints_text());
        any.then(|| {
            let mut places = Vec::new();
            text_range_geometry(layout, self.range.0..self.range.1, |rect, line| {
                places.push((line, rect.x0, rect.x1));
            });
            Repainted::new(places, self.looks.clone())
        })
    }

    /// The same for the lines of a text field, whose editor knows where its selection is
    pub(crate) fn repainted_at(
        &self,
        places: impl Iterator<Item = (usize, f64, f64)>,
    ) -> Option<Repainted> {
        let any = self.looks.iter().any(|(_, look)| look.repaints_text());
        any.then(|| Repainted::new(places.collect(), self.looks.clone()))
    }
}

/// The selected glyphs `stroke_text` draws in the colours of their looks
pub(crate) struct Repainted {
    /// `(line, x0, x1)`, by line
    places: Vec<(usize, f64, f64)>,
    looks: HashMap<NodeId, Look>,
}

impl Repainted {
    fn new(mut places: Vec<(usize, f64, f64)>, looks: Vec<(NodeId, Look)>) -> Self {
        places.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        Self {
            places,
            looks: looks.into_iter().collect(),
        }
    }

    /// The selected stretches of line `line`
    pub(crate) fn on_line(&self, line: usize) -> &[(usize, f64, f64)] {
        let start = self.places.partition_point(|p| p.0 < line);
        let end = self.places.partition_point(|p| p.0 <= line);
        &self.places[start..end]
    }

    pub(crate) fn look(&self, node: NodeId) -> Option<&Look> {
        self.looks.get(&node).filter(|look| look.repaints_text())
    }
}

/// The document's selection, for one paint
pub(crate) struct Selections<'dom> {
    doc: &'dom BaseDocument,
    ranges: HashMap<NodeId, (usize, usize)>,
    /// The last text the selection is in
    last: Option<NodeId>,
    /// Whether any `::selection` rule is there (nothing to look up otherwise)
    styled: bool,
    looks: RefCell<HashMap<NodeId, Option<Look>>>,
}

impl<'dom> Selections<'dom> {
    pub(crate) fn of(doc: &'dom BaseDocument) -> Self {
        let ranges = doc.get_text_selection_ranges();
        let last = ranges.last().map(|(node, _, _)| *node);
        let ranges: HashMap<_, _> = ranges
            .into_iter()
            .map(|(node, start, end)| (node, (start, end)))
            .collect();
        Self {
            doc,
            ranges,
            last,
            styled: doc.styles_selections(),
            looks: RefCell::default(),
        }
    }

    /// What is selected of the text `node` lays out: an inline root in the selection, or the
    /// focused text field (its range is its editor's, only the looks are told here)
    pub(crate) fn get(&self, node: NodeId) -> Option<Selected> {
        let Some(&range) = self.ranges.get(&node) else {
            let field = self.styled
                && self.doc.get_node(node).is_some_and(|n| {
                    n.is_focussed()
                        && n.element_data()
                            .is_some_and(|e| e.text_input_data().is_some())
                });
            let look = field.then(|| self.look(node)).flatten()?;
            return Some(Selected {
                range: (0, 0),
                goes_on: false,
                looks: vec![(node, look)],
            });
        };
        let mut looks = Vec::new();
        let layout = self
            .doc
            .get_node(node)
            .and_then(|n| n.element_data())
            .and_then(|e| e.inline_layout_data.as_deref());
        let goes_on =
            self.last != Some(node) && layout.is_some_and(|text| range.1 >= text.text.len());
        let texts = layout.into_iter().flat_map(|text| text.layout.styles());
        let mut ids: Vec<NodeId> = texts.map(|style| style.brush.id).collect();
        ids.push(node);
        ids.sort_unstable();
        ids.dedup();
        looks.extend(ids.into_iter().filter_map(|id| {
            let look = match self
                .doc
                .get_node(id)
                .is_none_or(|node| node.is_selectable())
            {
                true => self.styled.then(|| self.look(id)).flatten()?,
                false => Look::none(),
            };
            Some((id, look))
        }));
        Some(Selected {
            range,
            goes_on,
            looks,
        })
    }

    /// The look `node`'s own text has when it is selected, inherited along its ancestors
    fn look(&self, node: NodeId) -> Option<Look> {
        let mut looks = self.looks.borrow_mut();
        let mut path = Vec::new();
        let mut at = Some(node);
        let mut look = None;
        while let Some(id) = at {
            if let Some(known) = looks.get(&id) {
                look = known.clone();
                break;
            }
            path.push(id);
            at = self.doc.get_node(id).and_then(|n| n.parent);
        }
        for id in path.into_iter().rev() {
            if let Some(own) = self.doc.selection_style(id) {
                let style = &own.style;
                let mut next = look.unwrap_or_default();
                if own.background {
                    let background = style.groups.background_color();
                    next.background = Some(values::color(style, background));
                }
                if own.color {
                    next.color = Some(values::current_color(style));
                }
                if own.shadow || next.shadows.is_none() {
                    let shadows = own.shadow.then(|| text_shadows(style).collect());
                    next.shadows = Some(shadows.unwrap_or_else(|| Arc::from([])));
                }
                look = Some(next);
            }
            looks.insert(id, look.clone());
        }
        look
    }
}
