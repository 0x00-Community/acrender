//! acrender: how the highlighted text of a document looks: which text is selected or highlighted by a name,
//! and what the page's `::selection` and `::highlight(name)` rules give it
//!
//! A highlight inherits along the elements (css-pseudo-4), which acss sees to. What Chrome 159 does with
//! it: once a colour or a background is declared the default highlight of the selection is gone (no
//! background declared is none), the declared colour goes for the glyphs (over `-webkit-text-fill-color`)
//! and their decorations, and once any rule applies the text has no outlines. Its own shadows are under the
//! backgrounds of the highlights, also under the default one. What is highlighted by several has the colour of the last that has one, and
//! the shadows and the lines of all; `currentcolor` in one that has none is the colour of those under it.

use std::borrow::Cow;
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;

use acdom::acss::values::color::{AbsoluteColor, ComputedColor};
use acdom::acss::{ComputedStyle, Highlight, HighlightOf};
use acdom::node::{InSquare, TextLayout};
use acdom::{BaseDocument, NodeId};
use kurbo::{Rect, Vec2};

use crate::SELECTION_COLOR;
use crate::caret::CaretLook;
use crate::color::Color;
use crate::text::{ResolvedDecoration, ShownLines, TextShadow, resolved_decoration, text_shadows};
use crate::values;

/// The look of the selected text of one element, or of its text that a name highlights
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Look {
    /// `None` for the default highlight
    background: Option<Color>,
    /// `None` when the text keeps its colour
    pub(crate) color: Option<Color>,
    /// The shadows of the selected glyphs; `None` when no rule applies (they keep their own)
    pub(crate) shadows: Option<Arc<[TextShadow]>>,
    pub(crate) decoration: Option<ResolvedDecoration>,
    /// What `currentcolor` is in the highlights over it, where it gives the text a colour
    current: Option<AbsoluteColor>,
    /// Its style, where some of the above is in the colour that the text has under it
    relative: Option<Relative>,
}

#[derive(Clone, Debug)]
struct Relative(Arc<ComputedStyle>);

impl PartialEq for Relative {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Look {
    /// Of what cannot be selected: the selection goes over it without showing
    fn none() -> Self {
        Self {
            background: Some(Color::TRANSPARENT),
            ..Self::default()
        }
    }

    fn of(own: &Highlight, of: HighlightOf<'_>) -> Self {
        let style = &own.style;
        let is_default = of == HighlightOf::Selection && !own.background && !own.color;
        let colored = own.color && !own.color_from_text;
        let relative = !colored && is_relative(style);
        Self {
            background: (!is_default)
                .then(|| values::color(style, style.groups.background_color())),
            color: colored.then(|| values::current_color(style)),
            shadows: Some(text_shadows(style, style.color()).collect()),
            decoration: resolved_decoration(style, style.color()),
            current: colored.then(|| *style.color()),
            relative: relative.then(|| Relative(style.clone())),
        }
    }

    /// Whether it depends on the highlights under it
    pub(crate) fn is_relative(&self) -> bool {
        self.relative.is_some()
    }

    /// It over text that is `current` without it, which it changes to what that is with it
    pub(crate) fn over(&self, current: &mut AbsoluteColor) -> Cow<'_, Self> {
        *current = self.current.unwrap_or(*current);
        let Some(Relative(style)) = &self.relative else {
            return Cow::Borrowed(self);
        };
        let background = style.groups.background_color();
        Cow::Owned(Self {
            background: (self.background).map(|_| values::color_against(background, current)),
            shadows: Some(text_shadows(style, current).collect()),
            decoration: resolved_decoration(style, current),
            ..self.clone()
        })
    }

    /// The highlight behind the text; `None` when nothing shows
    pub(crate) fn highlight(&self) -> Option<Color> {
        let color = self.background.unwrap_or(SELECTION_COLOR);
        (color.components[3] > 0.0).then_some(color)
    }

    /// Of the character under a caret that is a block
    fn of_caret(caret: CaretLook) -> Self {
        Self {
            background: Some(caret.color),
            color: caret.text,
            ..Self::default()
        }
    }

    /// Whether something of it is painted with the text
    fn is_painted_with_text(&self) -> bool {
        let is_seen = |color: Color| color.components[3] > 0.0;
        self.color.is_some() || self.shadows.is_some() || self.background.is_some_and(is_seen)
    }
}

/// Whether what a highlight with this style paints is in its `color`
fn is_relative(style: &ComputedStyle) -> bool {
    let absolute = |color: &ComputedColor| matches!(color, ComputedColor::Absolute(_));
    let g = &style.groups;
    let mut shadows = g.text_shadow().0.iter();
    !absolute(g.background_color())
        || shadows.any(|shadow| !absolute(&shadow.color))
        || (resolved_decoration(style, style.color()).is_some()
            && !absolute(g.text_decoration_color()))
}

/// The part of an inline root's text that a name highlights
#[derive(Clone, Debug, Default, PartialEq)]
struct Named {
    ranges: Vec<(usize, usize)>,
    looks: Vec<(NodeId, Look)>,
}

/// The selected part of an inline root's (or a text field's) text and the looks of the elements in it, and
/// the parts of it that names highlight
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct Selected {
    pub(crate) range: (usize, usize),
    /// Whether the selection goes on after the end of the text
    pub(crate) goes_on: bool,
    /// Whether some of the text has shadows
    shadowed: bool,
    /// The elements that have a look of their own; the default highlight for any other
    looks: Vec<(NodeId, Look)>,
    /// Those painted first first
    named: Vec<Named>,
}

impl Selected {
    /// How far over and under the text its highlights reach (CSS px)
    pub(crate) fn past_text(&self) -> (f64, f64) {
        let named = self.named.iter().flat_map(|named| &named.looks);
        let looks = self.looks.iter().chain(named);
        let shadows = looks.flat_map(|(_, look)| look.shadows.as_deref().unwrap_or_default());
        shadows.fold((0.0, 0.0), |(over, under), shadow| {
            let past = shadow.past();
            (over.max(past.0), under.max(past.1))
        })
    }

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

    /// Whether the backgrounds of the highlights are painted with the text: over its shadows, and under those of
    /// the highlights
    pub(crate) fn is_painted_with_text(&self) -> bool {
        let has_shadows = |look: &Look| look.shadows.is_some();
        self.shadowed
            || !self.named.is_empty()
            || self.looks.iter().any(|(_, look)| has_shadows(look))
    }

    /// Where the glyphs that are drawn in other colours are, by line; `None` when none are. `behind` is what
    /// is still to be painted behind the selection; the lines that do not show are left out
    pub(crate) fn repainted(
        &self,
        text: &TextLayout,
        behind: Vec<Behind>,
        shown: &ShownLines,
    ) -> Option<Repainted> {
        let cut = shown.cut(&text.layout);
        let places = |ranges: &[(usize, usize)]| {
            let mut places = Vec::new();
            for (start, end) in ranges.iter().filter_map(|&range| cut(range)) {
                text.highlight_geometry(start..end, |rect, line| {
                    places.push((line, rect.x0, rect.x1));
                });
            }
            places
        };
        let named = self.named.iter();
        let mut layers: Vec<_> = named
            .map(|named| Layer::new(places(&named.ranges), named.looks.clone(), None))
            .collect();
        if !behind.is_empty()
            || self
                .looks
                .iter()
                .any(|(_, look)| look.is_painted_with_text())
        {
            layers.push(Layer::new(
                places(&[self.range]),
                self.looks.clone(),
                Some(behind),
            ));
        }
        Repainted::of(layers, self)
    }

    /// The same for the lines of the text field `field`, whose editor knows where its selection is, and the
    /// character under its caret when that is a block. `behind` as for `repainted`
    pub(crate) fn repainted_at(
        &self,
        field: NodeId,
        places: impl Iterator<Item = (usize, f64, f64)>,
        behind: Vec<Behind>,
        caret: Option<((usize, f64, f64), CaretLook)>,
    ) -> Option<Repainted> {
        let any = self
            .looks
            .iter()
            .any(|(_, look)| look.is_painted_with_text());
        let layer = (any || !behind.is_empty())
            .then(|| Layer::new(places.collect(), self.looks.clone(), Some(behind)));
        let caret = caret.map(|(place, look)| {
            let looks = vec![(field, Look::of_caret(look))];
            Layer::new(vec![place], looks, Some(Vec::new()))
        });
        Repainted::of(layer.into_iter().chain(caret).collect(), self)
    }
}

/// What is painted behind a piece of the selected text
#[derive(Clone, Debug)]
pub(crate) struct Behind {
    pub(crate) line: usize,
    /// The element whose look it is of
    pub(crate) node: NodeId,
    /// How far the spans it is in move it
    pub(crate) shift: Vec2,
    pub(crate) rect: Rect,
    /// The square of a vertical line that the letters it is behind are in, with where the pen and the middle of the
    /// line are
    pub(crate) square: Option<(InSquare, f32, f32)>,
    pub(crate) color: Color,
}

impl Behind {
    /// Where the part of it from `x0` to `x1` is
    pub(crate) fn part(&self, (x0, x1): (f64, f64)) -> [f64; 4] {
        match &self.square {
            Some((square, pen, middle)) => square.stretch(*pen, *middle, (x0, x1)),
            None => [x0, self.rect.y0, x1, self.rect.y1],
        }
    }
}

/// The highlights whose glyphs `stroke_text` draws in the colours of their looks
pub(crate) struct Repainted {
    /// Those painted first first
    layers: Vec<Layer>,
    /// Whether some are of names
    pub(crate) named: bool,
    /// See [`Selected::past_text`]
    pub(crate) past_text: (f64, f64),
}

/// The text that one highlight is on
pub(crate) struct Layer {
    /// `(line, x0, x1)`, by line
    places: Vec<(usize, f64, f64)>,
    looks: HashMap<NodeId, Look>,
    /// What is still to be painted behind it; `None` where that is as its looks have it
    behind: Option<Vec<Behind>>,
}

/// That on one line
#[derive(Clone, Copy)]
pub(crate) struct OnLine<'a> {
    layer: &'a Layer,
    pub(crate) places: &'a [(usize, f64, f64)],
    pub(crate) behind: Option<&'a [Behind]>,
}

impl Repainted {
    fn of(layers: Vec<Layer>, of: &Selected) -> Option<Self> {
        (!layers.is_empty()).then(|| Self {
            layers,
            named: !of.named.is_empty(),
            past_text: of.past_text(),
        })
    }

    /// The highlights of line `line`, those painted first first
    pub(crate) fn on_line(&self, line: usize) -> Vec<OnLine<'_>> {
        let on = self.layers.iter().map(|layer| layer.on_line(line));
        on.filter(|on| !on.places.is_empty()).collect()
    }
}

impl Layer {
    fn new(
        mut places: Vec<(usize, f64, f64)>,
        looks: Vec<(NodeId, Look)>,
        behind: Option<Vec<Behind>>,
    ) -> Self {
        places.sort_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)));
        Self {
            places,
            looks: looks.into_iter().collect(),
            behind,
        }
    }

    fn on_line(&self, line: usize) -> OnLine<'_> {
        let start = self.places.partition_point(|p| p.0 < line);
        let end = self.places.partition_point(|p| p.0 <= line);
        let behind = self.behind.as_ref().map(|behind| {
            let first = behind.partition_point(|b| b.line < line);
            let after = behind.partition_point(|b| b.line <= line);
            &behind[first..after]
        });
        OnLine {
            layer: self,
            places: &self.places[start..end],
            behind,
        }
    }
}

impl<'a> OnLine<'a> {
    pub(crate) fn look(&self, node: NodeId) -> Option<&'a Look> {
        self.layer
            .looks
            .get(&node)
            .filter(|look| look.is_painted_with_text())
    }

    /// The parts of what is from `x0` to `x1` on the line that it is on
    pub(crate) fn within(&self, (x0, x1): (f64, f64)) -> impl Iterator<Item = (f64, f64)> + 'a {
        let places = self.places.iter();
        places
            .map(move |&(_, from, to)| (from.max(x0), to.min(x1)))
            .filter(|(from, to)| to > from)
    }
}

/// The highlights of one kind in the elements asked about, and their looks
type Looks = HashMap<NodeId, Option<(Highlight, Look)>>;

/// The parts of a text that names highlight, each by the place of the name among those painted
type NamedRanges = Vec<(usize, Vec<(usize, usize)>)>;

/// The document's selection and named highlights, for one paint
pub(crate) struct Selections<'dom> {
    doc: &'dom BaseDocument,
    ranges: HashMap<NodeId, (usize, usize)>,
    /// The last text the selection is in
    last: Option<NodeId>,
    /// Whether any `::selection` rule is there (nothing to look up otherwise)
    styled: bool,
    looks: RefCell<Looks>,
    /// The names, those painted first first, and the looks they give
    names: Vec<(&'dom str, RefCell<Looks>)>,
    /// What they highlight of each inline root's text, by the place of the name in `names`
    named: HashMap<NodeId, NamedRanges>,
}

impl<'dom> Selections<'dom> {
    pub(crate) fn of(doc: &'dom BaseDocument) -> Self {
        let ranges = doc.get_text_selection_ranges();
        let last = ranges.last().map(|(node, _, _)| *node);
        let ranges: HashMap<_, _> = ranges
            .into_iter()
            .map(|(node, start, end)| (node, (start, end)))
            .collect();
        let highlights = doc.text_highlights();
        let any = !highlights.is_empty() && doc.styles_highlights(HighlightOf::Custom(""));
        let mut names = Vec::new();
        let mut named: HashMap<NodeId, NamedRanges> = HashMap::new();
        for highlight in highlights.iter().filter(|_| any) {
            for &(node, start, end) in &highlight.ranges {
                let of_node = named.entry(node).or_default();
                match of_node.last_mut().filter(|(name, _)| *name == names.len()) {
                    Some((_, ranges)) => ranges.push((start, end)),
                    None => of_node.push((names.len(), vec![(start, end)])),
                }
            }
            names.push((&*highlight.name, RefCell::default()));
        }
        Self {
            doc,
            ranges,
            last,
            styled: doc.styles_highlights(HighlightOf::Selection),
            looks: RefCell::default(),
            names,
            named,
        }
    }

    /// The elements whose text is in that of the inline root `node`
    fn texts_in(&self, node: NodeId) -> Vec<NodeId> {
        let element = self.doc.get_node(node).and_then(|n| n.element_data());
        let layout = element.and_then(|e| e.inline_layout_data.as_deref());
        let texts = layout.into_iter().flat_map(|text| text.layout.styles());
        let mut ids: Vec<NodeId> = texts.map(|style| style.brush.id).collect();
        ids.push(node);
        ids.sort_unstable();
        ids.dedup();
        ids
    }

    fn has_shadows(&self, node: NodeId) -> bool {
        let style = self.doc.get_node(node).and_then(|n| n.style());
        style.is_some_and(|style| !style.groups.text_shadow().0.is_empty())
    }

    /// What names highlight of the text of the inline root `node`
    fn named(&self, node: NodeId) -> Vec<Named> {
        let caret = self.doc.text_caret();
        let caret = caret.filter(|caret| caret.range.0 == node);
        let of_node = self.named.get(&node).map_or(&[][..], Vec::as_slice);
        if of_node.is_empty() && caret.is_none() {
            return Vec::new();
        }
        let texts = self.texts_in(node);
        let named = of_node.iter().map(|(name, ranges)| {
            let (name, known) = &self.names[*name];
            let look = |&id: &NodeId| Some((id, self.look(id, HighlightOf::Custom(name), known)?));
            Named {
                ranges: ranges.clone(),
                looks: texts.iter().filter_map(look).collect(),
            }
        });
        let mut named: Vec<Named> = named.filter(|named| !named.looks.is_empty()).collect();
        named.extend(caret.and_then(|caret| {
            let (_, start, end) = caret.range;
            let style = self.doc.get_node(caret.element)?.style()?;
            let look = Look::of_caret(CaretLook::of(style));
            Some(Named {
                ranges: vec![(start, end)],
                looks: texts.iter().map(|&id| (id, look.clone())).collect(),
            })
        }));
        named
    }

    /// What is selected of the text `node` lays out: an inline root in the selection, or the
    /// focused text field (its range is its editor's, only the looks are told here)
    pub(crate) fn get(&self, node: NodeId) -> Option<Selected> {
        let selection = HighlightOf::Selection;
        let Some(&range) = self.ranges.get(&node) else {
            let field = self.styled
                && self.doc.get_node(node).is_some_and(|n| {
                    n.is_focussed()
                        && n.element_data()
                            .is_some_and(|e| e.text_input_data().is_some())
                });
            let look = field.then(|| self.look(node, selection, &self.looks));
            let looks: Vec<_> = look
                .flatten()
                .map(|look| (node, look))
                .into_iter()
                .collect();
            let named = self.named(node);
            let is_field = self.doc.get_node(node).is_some_and(|n| n.is_focussed());
            let shadowed = is_field && self.has_shadows(node);
            let any = shadowed || !looks.is_empty() || !named.is_empty();
            return any.then_some(Selected {
                looks,
                named,
                shadowed,
                ..Selected::default()
            });
        };
        let layout = self
            .doc
            .get_node(node)
            .and_then(|n| n.element_data())
            .and_then(|e| e.inline_layout_data.as_deref());
        let goes_on =
            self.last != Some(node) && layout.is_some_and(|text| range.1 >= text.text.len());
        let texts = self.texts_in(node);
        let shadowed = texts.iter().any(|&id| self.has_shadows(id));
        let looks = texts.into_iter().filter_map(|id| {
            let look = match self
                .doc
                .get_node(id)
                .is_none_or(|node| node.is_selectable())
            {
                true => (self.styled)
                    .then(|| self.look(id, selection, &self.looks))
                    .flatten()?,
                false => Look::none(),
            };
            Some((id, look))
        });
        Some(Selected {
            range,
            goes_on,
            shadowed,
            looks: looks.collect(),
            named: self.named(node),
        })
    }

    /// The look that a highlight gives `node`'s own text, inherited along its ancestors
    fn look(&self, node: NodeId, of: HighlightOf<'_>, known: &RefCell<Looks>) -> Option<Look> {
        let mut looks = known.borrow_mut();
        let mut path = Vec::new();
        let mut at = Some(node);
        while let Some(id) = at.filter(|id| !looks.contains_key(id)) {
            path.push(id);
            at = self.doc.get_node(id).and_then(|n| n.parent);
        }
        for id in path.into_iter().rev() {
            // (what is no element has the highlight of the one it is in)
            let above = self.doc.get_node(id).and_then(|n| n.parent);
            let above = above.and_then(|above| looks.get(&above)?.as_ref());
            let own = (self.doc).highlight_style(id, of, above.map(|(highlight, _)| highlight));
            let own = own.map(|own| match above {
                Some((highlight, look)) if Arc::ptr_eq(&highlight.style, &own.style) => {
                    (own, look.clone())
                }
                _ => {
                    let look = Look::of(&own, of);
                    (own, look)
                }
            });
            looks.insert(id, own);
        }
        let (_, look) = looks.get(&node)?.as_ref()?;
        Some(look.clone())
    }
}
