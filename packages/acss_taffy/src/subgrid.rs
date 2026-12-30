//! What a grid that has part in the tracks of the grid around it (css-grid-2 §9), or that lends its own, is
//! laid out with. Taffy knows no subgrids: a subgrid is handed the tracks it spans as tracks of its own, of a
//! known size, and the grid around it has the items of the subgrid among its own while it finds those.

use acss::values::calc::ComputedLp;
use acss::values::grid::{
    BreadthOf, ComputedGridTemplate, ComputedTrackSize, GridTemplateOf, NameItem, RepeatCountOf,
    TrackItem, TrackSizeOf,
};

/// Tracks that are laid out instead of those in the style
#[derive(Debug, PartialEq)]
pub struct BorrowedTracks {
    pub(crate) template: Vec<TrackItem<ComputedTrackSize>>,
    /// Between two of them
    pub gap: f32,
    /// How many there are
    pub count: u16,
}

impl BorrowedTracks {
    /// Tracks as large as `sizes`, or as their items where that is not known, with the names of the lines
    /// around them
    pub fn new(sizes: &[Option<f32>], names: &[Vec<String>], gap: f32) -> Self {
        let mut template = Vec::with_capacity(sizes.len() * 2 + 1);
        for line in 0..=sizes.len() {
            if let Some(names) = names.get(line).filter(|names| !names.is_empty()) {
                template.push(TrackItem::Names(names.clone()));
            }
            if let Some(size) = sizes.get(line) {
                let size = size.map_or(BreadthOf::Auto, |px| BreadthOf::Length(ComputedLp::Px(px)));
                template.push(TrackItem::Size(TrackSizeOf::Breadth(size)));
            }
        }
        Self {
            template,
            gap,
            count: u16::try_from(sizes.len()).unwrap_or(u16::MAX),
        }
    }
}

/// How an item of a grid is laid out while the tracks are found that it shares with others
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GridPart {
    /// Its columns and its rows
    pub lines: [Option<taffy::Line<i16>>; 2],
    /// How many columns and rows it spans where its style does not say
    pub spans: [Option<u16>; 2],
    /// What is around it besides its margins, in the axes of the grid
    pub margin: Option<taffy::Rect<f32>>,
    /// Whether it is as wide and as high as its area, whatever its style says
    pub fills: [bool; 2],
    /// Which side of its area it is at, across and down, whatever its style says
    pub at: [Option<taffy::AlignItems>; 2],
    /// How it is aligned (across and down) where its style leaves that to its container
    pub alignment: Option<(taffy::AlignItems, taffy::AlignItems)>,
}

/// Whether `template` is `subgrid`
pub fn is_subgrid(template: &ComputedGridTemplate) -> bool {
    matches!(template, GridTemplateOf::Subgrid(_))
}

/// How many tracks a subgrid spans where its placement does not say: as many as it has names for lines
pub fn span_of_names(template: &ComputedGridTemplate) -> u16 {
    let GridTemplateOf::Subgrid(items) = template else {
        return 1;
    };
    let sets = items.iter().map(|item| match item {
        NameItem::Names(_) => 1,
        NameItem::Repeat(RepeatCountOf::Times(times), sets) => sets
            .len()
            .saturating_mul(usize::try_from(*times).unwrap_or(1)),
        NameItem::Repeat(_, _) => 0,
    });
    let sets: usize = sets.fold(0, usize::saturating_add);
    u16::try_from(sets.saturating_sub(1).max(1)).unwrap_or(u16::MAX)
}

/// Adds the names a subgrid gives its lines to those they have
pub fn add_names(template: &ComputedGridTemplate, lines: &mut [Vec<String>]) {
    let GridTemplateOf::Subgrid(items) = template else {
        return;
    };
    let mut given = 0usize;
    let mut of_repeat = 0usize;
    for item in items {
        match item {
            NameItem::Names(_) => given += 1,
            NameItem::Repeat(RepeatCountOf::Times(times), sets) => {
                given = given.saturating_add(
                    sets.len()
                        .saturating_mul(usize::try_from(*times).unwrap_or(1)),
                )
            }
            NameItem::Repeat(_, sets) => of_repeat += sets.len(),
        }
    }
    let fills = match of_repeat {
        0 => 0,
        sets => lines.len().saturating_sub(given) / sets,
    };
    let mut lines = lines.iter_mut();
    let mut add = |names: &[String]| match lines.next() {
        Some(line) => {
            for name in names {
                if !line.contains(name) {
                    line.push(name.clone());
                }
            }
            true
        }
        None => false,
    };
    for item in items {
        let (times, sets) = match item {
            NameItem::Names(names) => (1, std::slice::from_ref(names)),
            NameItem::Repeat(RepeatCountOf::Times(times), sets) => {
                (usize::try_from(*times).unwrap_or(1), sets.as_slice())
            }
            NameItem::Repeat(_, sets) => (fills, sets.as_slice()),
        };
        for _ in 0..times {
            for names in sets {
                if !add(names) {
                    return;
                }
            }
        }
    }
}
