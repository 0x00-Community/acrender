//! acrender: the markers of list items that are shapes: bullets and the triangles of disclosures, as
//! Blink's `ListMarkerPainter` draws them

use acde_scene::PaintScene;
use acdom::acss::properties::keywords::Visibility;
use acdom::node::{MarkerShape, MarkerSymbol, Pointing};
use acdom::{BaseDocument, NodeId};
use kurbo::{Affine, BezPath, Ellipse, Point, Rect, Stroke};
use peniko::Fill;

use crate::values;

/// Draws `symbol` in the colour of `node` from `at`, its start on the baseline (device px)
pub(crate) fn draw(
    scene: &mut impl PaintScene,
    symbol: &MarkerSymbol,
    doc: &BaseDocument,
    node: NodeId,
    transform: Affine,
    at: Point,
) {
    let Some(style) = doc.get_node(node).and_then(|node| node.style()) else {
        return;
    };
    if *style.groups.visibility() != Visibility::Visible {
        return;
    }
    let color = values::current_color(style);
    let size = f64::from(symbol.size());
    let origin = at + (0.0, f64::from(symbol.top()));
    // on whole pixels, as Blink's `ToPixelSnappedRect` of the marker's box
    let place = [origin.x, origin.y, origin.x + size, origin.y + size];
    let [x0, y0, x1, y1] = crate::text::snap_to_device(transform, place);
    let place = Rect::new(x0, y0, x1, y1);
    let (origin, size) = (place.origin(), place.width());
    match symbol.shape {
        MarkerShape::Disc => {
            let disc = Ellipse::from_rect(place);
            scene.fill(Fill::NonZero, transform, color, None, &disc);
        }
        MarkerShape::Circle => {
            let circle = Ellipse::from_rect(place);
            scene.stroke(&Stroke::new(1.0), transform, color, None, &circle);
        }
        MarkerShape::Square => scene.fill(Fill::NonZero, transform, color, None, &place),
        MarkerShape::Triangle(pointing) => {
            let corners = match pointing {
                Pointing::Right => [(0.0, 0.0), (0.86, 0.5), (0.0, 1.0)],
                Pointing::Left => [(1.0, 0.0), (0.14, 0.5), (1.0, 1.0)],
                Pointing::Down => [(0.0, 0.07), (0.5, 0.93), (1.0, 0.07)],
                Pointing::Up => [(0.0, 0.93), (0.5, 0.07), (1.0, 0.93)],
            };
            let [first, second, third] = corners.map(|(x, y)| origin + (x * size, y * size));
            let mut path = BezPath::new();
            path.move_to(first);
            path.line_to(second);
            path.line_to(third);
            path.close_path();
            scene.fill(Fill::NonZero, transform, color, None, &path);
        }
    }
}
