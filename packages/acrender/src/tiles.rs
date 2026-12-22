//! acrender: one recorded picture replayed as many tiles (SVG background and mask layers, SVG patterns). There is no
//! raster to repeat with an image brush, so every tile is replayed as vector commands; a [`Budget`] bounds the work of
//! all replays it pays for, whatever the tile size and the picture's complexity.

use acde_scene::{RenderCommand, Scene};

/// acrender: the most work (see [`weight`]) one budget pays for
pub(crate) const MAX_TILED_WORK: u64 = 1 << 18;

/// acrender: the farthest tile index a tiled area may reach from the origin of its tiling; past it the offsets lose
/// precision and the tiles are not drawn
const MAX_TILE_INDEX: f64 = 1e9;

/// acrender: how much of a tile is as good as none of it
const NOTHING: f64 = 1e-7;

/// acrender: what replaying `scene` once costs: the path elements of its shapes and clips, its glyphs, and one for
/// every command
pub(crate) fn weight(scene: &Scene) -> u64 {
    let commands = scene.commands.iter().map(|command| match command {
        RenderCommand::PushLayer(c) => c.clip.elements().len(),
        RenderCommand::PushClipLayer(c) => c.clip.elements().len(),
        RenderCommand::Stroke(c) => c.shape.elements().len(),
        RenderCommand::Fill(c) => c.shape.elements().len(),
        RenderCommand::GlyphRun(c) => c.glyphs.len(),
        RenderCommand::PopLayer | RenderCommand::BoxShadow(_) => 0,
    });
    commands.map(|n| n as u64 + 1).sum()
}

/// acrender: the tiles of length `size` from `origin` that meet `from..to`: the first one's index and how many.
/// `None` when the numbers are not finite or the indices are past [`MAX_TILE_INDEX`]. A tile is not met by less than
/// [`NOTHING`] of it: an area that ends where a tile does would have another row by a rounding error, twice the work
/// and a trace of it in the pixels of the edge
pub(crate) fn span(origin: f64, size: f64, from: f64, to: f64) -> Option<(i64, u64)> {
    let first = ((from - origin) / size + NOTHING).floor();
    let end = ((to - origin) / size - NOTHING).ceil();
    let near = |i: f64| i.is_finite() && i.abs() <= MAX_TILE_INDEX;
    (near(first) && near(end)).then(|| (first as i64, (end - first).max(0.0) as u64))
}

/// acrender: the work left to replay tiles with: [`MAX_TILED_WORK`] for one background layer, or for one SVG tree
/// with every pattern in it, nested pattern tiles included
#[derive(Debug)]
pub(crate) struct Budget(u64);

impl Budget {
    pub(crate) fn new() -> Self {
        Self(MAX_TILED_WORK)
    }

    /// acrender: pays for `tiles` replays of `tile` and says yes, or says no (logging `what`) when the work left
    /// does not cover them
    pub(crate) fn spend(&mut self, what: &str, tiles: u64, tile: &Scene) -> bool {
        let work = tiles.saturating_mul(weight(tile));
        if work > self.0 {
            log::warn!(
                "{what} not painted: {tiles} tiles of {} commands (work {work}, {} left of {MAX_TILED_WORK})",
                tile.commands.len(),
                self.0
            );
            return false;
        }
        self.0 -= work;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::span;

    #[test]
    fn an_area_that_ends_where_a_tile_does_has_no_more_of_them() {
        assert_eq!(span(0.0, 8.0, 0.0, 32.0), Some((0, 4)));
        assert_eq!(span(0.0, 8.0, -1e-12, 32.0 + 1e-12), Some((0, 4)));
        assert_eq!(span(18.0, 8.0, 10.0, 33.0), Some((-1, 3)));
        assert_eq!(span(0.0, 8.0, 3.0, 4.0), Some((0, 1)));
        assert_eq!(span(0.0, 8.0, 3.0, 3.0), Some((0, 1)));
        assert_eq!(span(0.0, 1e-9, 0.0, 32.0), None);
        assert_eq!(span(0.0, 0.0, 0.0, 32.0), None);
    }
}
