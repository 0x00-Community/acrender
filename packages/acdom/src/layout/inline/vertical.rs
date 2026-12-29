//! acrender: what is of vertical text only. Its boxes stand on each other's middles, not on the
//! baselines of their letters (css-writing-modes-4 §4.2), and ideographs stand upright in it. The lines are
//! laid out as horizontal ones and turned (`node::LineSpace`): a baseline in the middle is one that is
//! that far under the letters', and text that stands upright is turned back where it is painted.
use std::borrow::Cow;
use std::collections::HashMap;
use std::ops::Range;

use acss::ComputedStyle;
use acss::properties::keywords::{TextOrientation, WritingMode};
use icu_properties::CodePointMapData;
use icu_properties::props::VerticalOrientation;
use parley::{
    FontContext, FontFeature, FontFeatures, Layout, LayoutContext, Run, StyleProperty, TreeBuilder,
};

use super::build::{len_with_space, parent_box_style, push_part};
use super::justify::{Behind, Widened};
use crate::NodeTree;
use crate::acss_to_parley;
use crate::fonts::UprightFont;
use crate::layout::LayoutPassState;
use crate::layout::first_line::Styles;
use crate::layout::text_transform::is_mark;
use crate::node::{LineSpace, TextBrush};
use crate::small_caps::Caps;
use crate::traits::node_id::NodeId;

/// How the letters of vertical text stand, whose line is in the middle of them
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Stand {
    /// Ideographs upright, letters on their side
    Mixed,
    Upright,
}

impl Stand {
    /// `None` for horizontal text, and for text that is all on its side
    pub(crate) fn of(style: &ComputedStyle) -> Option<Self> {
        let is_vertical = cfg!(feature = "writing-mode")
            && matches!(
                style.groups.writing_mode(),
                WritingMode::VerticalRl | WritingMode::VerticalLr
            );
        match style.groups.text_orientation() {
            _ if !is_vertical => None,
            TextOrientation::Mixed => Some(Self::Mixed),
            TextOrientation::Upright => Some(Self::Upright),
            TextOrientation::Sideways => None,
        }
    }

    /// Whether `c` stands upright. The letters of scripts that are only written down the page are drawn on their
    /// side, for lines that go across
    fn has_upright(self, c: char) -> bool {
        let is_vertical_script = matches!(
            c,
            '\u{1800}'..='\u{18af}' | '\u{a840}'..='\u{a87f}' | '\u{11660}'..='\u{1167f}'
        );
        let orientation = CodePointMapData::<VerticalOrientation>::new();
        !is_vertical_script
            && (self == Self::Upright || orientation.get(c) != VerticalOrientation::Rotated)
    }
}

/// Whether `c` stands upright in text styled `style`
pub(super) fn stands_upright(style: &ComputedStyle, c: char) -> bool {
    Stand::of(style).is_some_and(|stand| stand.has_upright(c))
}

/// Whether the boxes in the lines of text styled `style` stand on each other's middles, not on the baseline of
/// their letters
pub fn stands_on_middles(style: &ComputedStyle) -> bool {
    Stand::of(style).is_some()
}

/// How far over the baseline of letters the middle of a font is that goes `ascent` over it and `descent`
/// under it (whole device pixels)
fn middle_of(ascent: f32, descent: f32) -> f32 {
    let height = ascent + descent;
    ascent - (height - (height / 2.0).floor())
}

/// The same for the first font of text styled `style`; nothing where that stands on its letters
pub(crate) fn middle(font_ctx: &mut FontContext, style: &ComputedStyle, scale: f32) -> f32 {
    if Stand::of(style).is_none() {
        return 0.0;
    }
    let font = crate::font_metrics::text_edges(font_ctx, style, scale);
    middle_of(font.ascent, font.descent)
}

/// Where the middles of the fonts are in the lines of vertical text
#[derive(Clone, Debug, Default)]
pub(crate) struct Middles {
    /// Whether what is in the lines stands on them
    stands: bool,
    /// How far each inline element is over its parent, for both to have them in one line, and how far
    /// that of its parent is over the baseline there (CSS px)
    raised: HashMap<NodeId, (f32, f32)>,
    /// How far that of what each atomic box is in is over the baseline there (device px)
    around: HashMap<NodeId, f32>,
}

impl Middles {
    /// Those in the lines of the inline root `root`
    pub(super) fn find(
        nodes: &NodeTree,
        root: NodeId,
        font_ctx: &mut FontContext,
        scale: f32,
    ) -> Self {
        let mut found = Self {
            stands: (nodes[root].style()).is_some_and(|style| stands_on_middles(style)),
            ..Self::default()
        };
        if !found.stands {
            return found;
        }
        let first_line = false;
        let mut pending = nodes.inline_content(root, &nodes[root]);
        while let Some(id) = pending.pop() {
            let node = &nodes[id];
            let contents = node
                .display_style()
                .is_some_and(|display| display.is_contents());
            let is_span = node.is_non_atomic_inline();
            if is_span || contents {
                pending.extend(nodes.inline_content(root, node));
            }
            let around = parent_box_style(Styles { nodes, first_line }, node, root);
            let (Some(style), Some(around)) = (node.style(), around) else {
                continue;
            };
            let around = middle(font_ctx, around, scale);
            if is_span {
                let raised = (around - middle(font_ctx, style, scale)) / scale;
                found.raised.insert(id, (raised, around / scale));
            } else if !contents {
                found.around.insert(id, around);
            }
        }
        found
    }

    pub(super) fn stands(&self) -> bool {
        self.stands
    }

    /// `align` of the element `id`, from the middle of its parent when that is from its baseline
    pub(super) fn raise(&self, id: NodeId, align: parley::VerticalAlign) -> parley::VerticalAlign {
        use parley::{AlignmentBaseline, BaselineShift};
        let (Some(&(raised, around)), BaselineShift::Length(shift)) =
            (self.raised.get(&id), align.shift)
        else {
            return align;
        };
        let more = match align.alignment {
            AlignmentBaseline::Baseline => raised,
            AlignmentBaseline::Middle => around,
            _ => return align,
        };
        parley::VerticalAlign::new(align.alignment, BaselineShift::Length(shift + more))
    }

    /// How far under the middle there the baseline of the line is that the box `id` is in (device px);
    /// `None` when it stands on that
    pub(super) fn around(&self, id: NodeId) -> Option<f32> {
        self.around.get(&id).copied()
    }
}

/// The text that stands upright, as it is added to lines
#[derive(Clone, Debug, Default)]
pub struct Upright {
    /// In bytes, in order, and whether the style asks for the narrow forms of punctuation in it
    ranges: Vec<(Range<usize>, bool)>,
    /// How much more of the line its characters take than they are wide
    pub(super) heights: Widened,
    /// The same for the spaces of each element (CSS px)
    spaces: HashMap<NodeId, f32>,
}

impl Upright {
    /// Whether `run` is to be turned back where it is painted
    pub fn has_run(&self, run: &Run<'_, TextBrush>) -> bool {
        self.range_at(run.text_range().start).is_some()
    }

    pub(crate) fn clear(&mut self) {
        self.ranges.clear();
    }

    /// That of `text`, of a control styled `style`, which is laid out as one of letters on their side: what
    /// takes as much of the line either way
    pub fn of_control(style: &ComputedStyle, text: &str) -> Self {
        let mut upright = Self::default();
        if Stand::of(style).is_none() {
            return upright;
        }
        for (start, c) in text.char_indices() {
            let end = start + c.len_utf8();
            match upright.ranges.last_mut() {
                Some((last, _)) if last.end == start && (Stand::Mixed.has_upright(c)) => {
                    last.end = end;
                }
                _ if Stand::Mixed.has_upright(c) => upright.ranges.push((start..end, false)),
                _ => {}
            }
        }
        upright
    }

    /// The one the text at `byte` is in
    fn range_at(&self, byte: usize) -> Option<&(Range<usize>, bool)> {
        let after = (self.ranges).partition_point(|(range, _)| range.end <= byte);
        (self.ranges.get(after)).filter(|(range, _)| range.contains(&byte))
    }

    /// Finds how high its characters are in `layout`, built of `text`, and says whether they were otherwise
    /// there. Those at some bytes are less high, by what `taken` says (device px).
    pub(crate) fn measure(
        &mut self,
        layout: &mut Layout<TextBrush>,
        text: &str,
        taken: impl Fn(usize) -> f32,
    ) -> bool {
        if self.ranges.is_empty() {
            self.spaces.clear();
            return !std::mem::take(&mut self.heights).is_empty();
        }
        // (runs are only told of lines)
        layout.break_all_lines(None);
        let mut found: Vec<(Range<usize>, f32)> = Vec::new();
        let mut spaces = HashMap::new();
        for run in layout.lines().flat_map(|line| line.runs()) {
            let Some(&(_, is_narrow)) = self.range_at(run.text_range().start) else {
                continue;
            };
            let Some(font) = UprightFont::of(&run) else {
                continue;
            };
            for cluster in run.clusters() {
                let range = cluster.text_range();
                let glyph = cluster.glyphs().find(|glyph| font.width(glyph.id) > 0.0);
                let Some(glyph) = glyph else {
                    continue;
                };
                let narrow = if is_narrow {
                    font.narrowed(glyph.id)
                } else {
                    0.0
                };
                let height = font.height(glyph.id) - narrow - taken(range.start);
                let more = (height - font.width(glyph.id)) / layout.scale();
                if text[range.clone()].starts_with([' ', '\u{a0}']) {
                    spaces.insert(cluster.style().brush.id, more);
                } else if more.abs() > 0.01 {
                    found.push((range, more));
                }
            }
        }
        found.sort_by_key(|(range, _)| range.start);
        let mut heights = Widened::default();
        for (range, more) in found {
            heights.add(range, more);
        }
        let differs = heights != self.heights || spaces != self.spaces;
        self.heights = heights;
        self.spaces = spaces;
        differs
    }

    /// Lays out `text` that is by itself, as that of a marker beside the lines, in the style `of` and in that
    /// for the builder, which `push` adds it to
    pub(crate) fn lay_out_apart(
        (layout_ctx, font_ctx, scale): (&mut LayoutContext<TextBrush>, &mut FontContext, f32),
        look: &parley::TextStyle<'_, '_, TextBrush>,
        text: &str,
        of: (NodeId, &ComputedStyle, Caps),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) -> (Layout<TextBrush>, Self) {
        let mut upright = Self::default();
        let mut build = || {
            let mut builder = layout_ctx.tree_builder(font_ctx, scale, true, look);
            builder.set_base_direction(acss_to_parley::base_direction(of.1));
            upright.clear();
            upright.push_apart(&mut builder, text, of, &mut push);
            let mut layout = builder.build().0;
            let differs = upright.measure(&mut layout, text, |_| 0.0);
            (layout, differs)
        };
        // (how high it is, where it stands upright, is known once it is there)
        let mut layout = match build() {
            (_, true) => build().0,
            (layout, false) => layout,
        };
        layout.break_all_lines(None);
        (layout, upright)
    }

    /// Adds `text` that is by itself, as high as it was found to be
    fn push_apart(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        of: (NodeId, &ComputedStyle, Caps),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        let heights = self.heights.clone();
        let spacing = acss_to_parley::letter_spacing(of.1);
        let behind = &mut Behind {
            gaps: &[],
            features: &[],
            mark: |_: &mut TreeBuilder<TextBrush>| {},
        };
        self.push(builder, text, of, |builder, text| {
            heights.push(builder, text, spacing, behind, &mut push);
        });
    }

    /// Adds `text` of the element `node`, styled `style`, with `push`, what stands upright of it apart
    pub(super) fn push(
        &mut self,
        builder: &mut TreeBuilder<TextBrush>,
        text: &str,
        (node, style, caps): (NodeId, &ComputedStyle, Caps),
        mut push: impl FnMut(&mut TreeBuilder<TextBrush>, &str),
    ) {
        let Some(stand) = Stand::of(style) else {
            return push(builder, text);
        };
        let is_upright = |c| stand.has_upright(c);
        let mut rest = text;
        while let Some(first) = rest.chars().next() {
            let upright = is_upright(first);
            let end = rest
                .char_indices()
                .find(|&(_, c)| !is_mark(c) && is_upright(c) != upright)
                .map_or(rest.len(), |(at, _)| at);
            let (piece, after) = rest.split_at(end);
            rest = after;
            if !upright {
                push(builder, piece);
                continue;
            }
            let start = len_with_space(builder);
            let features = vertical_features(style, caps);
            let vhal = acss_to_parley::feature(b"vhal", 1).tag;
            let is_narrow = features.iter().any(|f| f.tag == vhal && f.value != 0);
            let features = Cow::Owned(features);
            let space = self.spaces.get(&node).copied().unwrap_or_default();
            let space = acss_to_parley::word_spacing(style) + space;
            builder.push_shaping_split();
            push_part(
                builder,
                &[
                    StyleProperty::FontFeatures(FontFeatures::List(features)),
                    StyleProperty::WordSpacing(space),
                ],
            );
            push(builder, piece);
            builder.pop_style_span();
            builder.push_shaping_split();
            let end = builder.text().len();
            if end > start {
                self.ranges.push((start..end, is_narrow));
            }
        }
    }
}

/// The features of the glyphs of text that stands upright: those for vertical lines, and none of those
/// that glyphs beside each other have, but where the style asks for them
pub(super) fn vertical_features(style: &ComputedStyle, caps: Caps) -> Vec<FontFeature> {
    let mut features = acss_to_parley::font_features(style, caps);
    let own = [
        (b"vert", 1),
        (b"calt", 0),
        (b"clig", 0),
        (b"kern", 0),
        (b"liga", 0),
    ];
    for (tag, value) in own {
        let feature = acss_to_parley::feature(tag, value);
        if !features.iter().any(|known| known.tag == feature.tag) {
            features.push(feature);
        }
    }
    features.sort_by_key(|feature| feature.tag);
    features
}

/// `features` of the text of a control styled `style`, and the forms its characters have where they stand
/// upright (see [`Upright::of_control`])
pub(crate) fn with_vertical_forms(style: &ComputedStyle, features: &mut FontFeatures<'_>) {
    let vert = acss_to_parley::feature(b"vert", 1);
    let FontFeatures::List(list) = features else {
        return;
    };
    if Stand::of(style).is_some() && !list.iter().any(|own| own.tag == vert.tag) {
        list.to_mut().push(vert);
    }
}

impl LayoutPassState<'_> {
    /// How far the baseline that the inline root `node` has for the boxes around it is over that of
    /// its letters (device px)
    pub(in crate::layout) fn central_baseline_of(&self, node: NodeId) -> f32 {
        let Some(style) = self.nodes[node].style().filter(|s| Stand::of(s).is_some()) else {
            return 0.0;
        };
        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
        middle(&mut fonts, style, self.viewport.scale())
    }

    /// Gives the item `node` of a flex or grid container the baseline it has in the lines of that where
    /// nothing in it has one: its middle, where the letters around it stand on theirs
    pub(in crate::layout) fn stand_on_middle(
        &self,
        node: NodeId,
        output: &mut taffy::LayoutOutput,
    ) {
        if output.baselines.first.is_some() || !self.frame().is_vertical() {
            return;
        }
        let container = self.nodes[node].layout_parent.get();
        let container = container.map(|id| &self.nodes[id]).filter(|container| {
            container.table_context().is_none()
                && matches!(
                    container.taffy_display(),
                    taffy::Display::Flex | taffy::Display::Grid
                )
        });
        let is_central =
            |container: &crate::Node| container.style().is_some_and(|s| Stand::of(s).is_some());
        if container.is_some_and(is_central) {
            let middle = Some(output.size.height / 2.0);
            output.baselines = taffy::Baselines {
                first: middle,
                last: output.baselines.last.or(middle),
            };
        }
    }

    /// What the control `node` has for a baseline, from where its block axis starts, when that of its letters
    /// is `under` its side that their tops are at, and it is `height` high (CSS px)
    pub(in crate::layout) fn baseline_of_control(
        &self,
        node: NodeId,
        height: f32,
        under: f32,
    ) -> f32 {
        let under = under - self.central_baseline_of(node) / self.viewport.scale();
        match LineSpace::is_upside_down(self.nodes[node].writing_mode()) {
            true => height - under,
            false => under,
        }
    }
}

#[cfg(all(test, feature = "writing-mode"))]
mod tests;
