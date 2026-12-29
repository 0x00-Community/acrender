//! The tracks of lanes that go the other way (`track-reverse`), as they are laid out: turned over,
//! from the last one to the first. The lines keep their numbers and names (css-grid-3 §2.2), so
//! what is said of them is turned over with them.

use acss::ComputedStyle;
use acss::values::grid::{
    ComputedGridTemplate, ComputedTrackSize, GridLineOf, GridTemplateAreas, GridTemplateOf,
    TrackItem,
};

type Item = TrackItem<ComputedTrackSize>;

/// The tracks of lanes, their names and their areas, from the last to the first
#[derive(Debug)]
pub struct TurnedTracks {
    pub(crate) template: ComputedGridTemplate,
    pub(crate) auto: Vec<ComputedTrackSize>,
    pub(crate) areas: GridTemplateAreas,
}

/// The name of a line once its lanes are turned over, or once they are turned back: where an area
/// starts is where it ends then
pub fn turned_name(name: &str) -> String {
    if let Some(area) = name.strip_suffix("-start") {
        return format!("{area}-end");
    }
    match name.strip_suffix("-end") {
        Some(area) => format!("{area}-start"),
        None => name.to_owned(),
    }
}

fn turned_items(items: &[Item]) -> Vec<Item> {
    let turned = items.iter().rev().map(|item| match item {
        TrackItem::Names(names) => {
            TrackItem::Names(names.iter().map(|name| turned_name(name)).collect())
        }
        TrackItem::Size(size) => TrackItem::Size(size.clone()),
        TrackItem::Repeat(count, items) => TrackItem::Repeat(*count, turned_items(items)),
    });
    turned.collect()
}

fn is_named(items: &[Item], name: &str) -> bool {
    items.iter().any(|item| match item {
        TrackItem::Names(names) => names.iter().any(|own| own == name),
        TrackItem::Size(_) => false,
        TrackItem::Repeat(_, items) => is_named(items, name),
    })
}

impl TurnedTracks {
    pub fn new(style: &ComputedStyle, columns: bool) -> Self {
        let g = &style.groups;
        let (template, auto) = match columns {
            true => (g.grid_template_columns(), g.grid_auto_columns()),
            false => (g.grid_template_rows(), g.grid_auto_rows()),
        };
        let template = match template {
            GridTemplateOf::Tracks(items) => GridTemplateOf::Tracks(turned_items(items)),
            template => template.clone(),
        };
        let areas = match g.grid_template_areas() {
            GridTemplateAreas::Rows(rows) => {
                let mut rows = rows.clone();
                match columns {
                    true => rows.iter_mut().for_each(|row| row.reverse()),
                    false => rows.reverse(),
                }
                GridTemplateAreas::Rows(rows)
            }
            GridTemplateAreas::None => GridTemplateAreas::None,
        };
        Self {
            template,
            auto: auto.0.iter().rev().cloned().collect(),
            areas,
        }
    }

    /// The end or the start line of an item, which its `line` to the other side is
    pub(crate) fn line(&self, line: &GridLineOf<i32>, to_start: bool) -> GridLineOf<i32> {
        let GridLineOf::Line { span, number, name } = line else {
            return GridLineOf::Auto;
        };
        let of_area = name.as_deref().filter(|_| !span && number.is_none());
        let side = of_area.and_then(|area| self.side_of_area(area, to_start));
        let turned = side.or_else(|| name.as_deref().map(turned_name));
        GridLineOf::Line {
            span: *span,
            number: match (span, number) {
                (true, number) => *number,
                (false, Some(number)) => Some(-number),
                (false, None) => Some(-1),
            },
            name: turned,
        }
    }

    /// The name of the start or the end of the area `name`, if there is one
    fn side_of_area(&self, name: &str, start: bool) -> Option<String> {
        let side = format!("{name}-{}", if start { "start" } else { "end" });
        let in_lines = match &self.template {
            GridTemplateOf::Tracks(items) => is_named(items, &side),
            _ => false,
        };
        let in_areas = match &self.areas {
            GridTemplateAreas::Rows(rows) => {
                let mut cells = rows.iter().flatten();
                cells.any(|cell| cell.as_deref() == Some(name))
            }
            GridTemplateAreas::None => false,
        };
        (in_lines || in_areas).then_some(side)
    }
}
