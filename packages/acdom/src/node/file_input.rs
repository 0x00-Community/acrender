//! acrender: what a file input says beside its button: the name of the file chosen in it, how many there are, or
//! that there is none. A name that does not fit is cut in its middle, as Chrome does, so that how it ends (the
//! kind of the file) stays readable.

use std::ops::Range;

use crate::layout::damage::ALL_DAMAGE;
use crate::node::SpecialElementData;
use crate::text_fonts::Fonts;
use crate::{BaseDocument, NodeId};

/// The files chosen in a file input, as far as they are shown
#[derive(Clone, Debug, Default)]
pub struct FileData {
    label: Option<String>,
    /// `label` with its middle left out, when the box is too narrow for all of it
    cut: Option<String>,
}

impl FileData {
    fn new(names: Vec<String>) -> Self {
        let label = match names.len() {
            0 => None,
            1 => names.into_iter().next(),
            n => Some(format!("{n} files")),
        };
        Self { label, cut: None }
    }

    /// The text to show, `None` when no file is chosen
    pub(crate) fn shown(&self) -> Option<&str> {
        self.cut.as_deref().or(self.label.as_deref())
    }
}

/// `text` with as much of its middle left out as it takes for the rest and "…" (`ellipsis` wide) to fit `room`;
/// `clusters` are its parts in order, with their widths. `None` when all of it fits
fn cut_middle(
    text: &str,
    clusters: &[(Range<usize>, f32)],
    ellipsis: f32,
    room: f32,
) -> Option<String> {
    const ROUNDING: f32 = 1.0 / 64.0;
    let room = room + ROUNDING;
    if clusters.iter().map(|(_, width)| width).sum::<f32>() <= room {
        return None;
    }
    let (mut first, mut last) = (0, clusters.len());
    let mut used = ellipsis;
    while first < last {
        let from_start = first <= clusters.len() - last;
        let next = if from_start { first } else { last - 1 };
        used += clusters[next].1;
        if used > room {
            break;
        }
        if from_start {
            first += 1;
        } else {
            last -= 1;
        }
    }
    let start = clusters
        .get(first)
        .map_or(text.len(), |(range, _)| range.start);
    let end = clusters
        .get(last)
        .map_or(text.len(), |(range, _)| range.start);
    Some(format!("{}\u{2026}{}", &text[..start], &text[end..]))
}

impl BaseDocument {
    /// The files chosen in the file input `node_id`, by name: it shows them beside its button
    pub fn set_input_files(&mut self, node_id: NodeId, names: Vec<String>) {
        let Some(node) = self.nodes.get_mut(node_id) else {
            return;
        };
        if let Some(element) = node.element_data_mut() {
            element.special_data = SpecialElementData::FileInput(FileData::new(names));
            node.insert_damage(ALL_DAMAGE);
        }
    }

    /// Cuts the names that the last layout left too little room for, and brings back those that fit now. Whether any
    /// changed, and with it what has to be laid out. A file input's size does not depend on them
    pub(crate) fn fit_file_names(&mut self) -> bool {
        let inputs: Vec<NodeId> = self.file_inputs.iter().copied().collect();
        let mut changed = false;
        for input in inputs {
            let Some(cut) = self.cut_file_name(input) else {
                continue;
            };
            let node = &mut self.nodes[input];
            if let Some(data) = node.element_data_mut().and_then(|e| e.file_data_mut())
                && data.cut != cut
            {
                data.cut = cut;
                node.insert_damage(ALL_DAMAGE);
                changed = true;
            }
        }
        changed
    }

    /// What `FileData::cut` should be by the last layout; `None` for what shows no file's name
    fn cut_file_name(&mut self, input: NodeId) -> Option<Option<String>> {
        let node = self.nodes.get(input)?;
        let text = node.element_data()?.file_data()?.label.clone()?;
        let style = node.style()?;
        let button = self.nodes.get(node.before()?)?.final_layout();
        let room = node.final_layout().content_box_width()
            - button.size.width
            - button.margin.horizontal_components().sum();
        let scale = self.viewport.scale();
        let own = crate::acss_to_parley::style(input, style, node.language(), scale);

        let mut fonts = (self.font_ctx.lock()).unwrap_or_else(std::sync::PoisonError::into_inner);
        let in_fonts = Fonts::of(&mut fonts, style, &self.nodes.web_fonts);
        let style = in_fonts.first().styled_at(scale, own, style);
        let marked = format!("{text}\u{2026}");
        crate::fonts::seed_fallbacks(&mut fonts.collection, &marked);
        let mut builder = (self.layout_ctx).tree_builder(&mut fonts, scale, true, &style);
        builder.push_text(&marked);
        let mut layout = builder.build().0;
        layout.break_all_lines(None);
        let mut clusters: Vec<(Range<usize>, f32)> = layout
            .lines()
            .flat_map(|line| line.runs())
            .flat_map(|run| run.clusters())
            .map(|cluster| (cluster.text_range(), cluster.advance() / scale))
            .collect();
        clusters.sort_by_key(|(range, _)| range.start);
        let (_, ellipsis) = clusters.pop()?;
        Some(cut_middle(&text, &clusters, ellipsis, room))
    }
}

#[cfg(test)]
mod tests {
    use super::cut_middle;

    #[test]
    fn a_name_loses_its_middle_from_both_sides_alike() {
        let cut = |text: &str, room| {
            let clusters: Vec<_> = text
                .char_indices()
                .map(|(at, c)| (at..at + c.len_utf8(), 10.0))
                .collect();
            cut_middle(text, &clusters, 10.0, room)
        };
        assert_eq!(cut("photo.png", 90.0), None);
        assert_eq!(cut("photo.png", 89.0).as_deref(), Some("phot…png"));
        assert_eq!(cut("photo.png", 45.0).as_deref(), Some("ph…g"));
        assert_eq!(cut("照片一二三", 45.0).as_deref(), Some("照片…三"));
        assert_eq!(cut("photo.png", 5.0).as_deref(), Some("…"));
        assert_eq!(cut("", 0.0), None);
    }
}
