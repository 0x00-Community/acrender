//! acrender: rounding every laid-out box into its `final_layout`, the box as painted and hit.
//!
//! Blink lays out in LayoutUnits (1/64 of a device pixel) and snaps each box to whole device
//! pixels where it paints it (`ToPixelSnappedRect`): its edges are rounded half up in page
//! coordinates and its size is the distance between them, at least a pixel when it is wider than
//! 4/64 of one. This does the same at the viewport's scale, so at a scale of 2 a box can sit on a
//! half CSS pixel as in Chrome. Every inner edge is rounded relative to the outer ones, so adjacent
//! boxes never gain gaps or overlaps.
//!
//! acdom lays out in floats, not LayoutUnits, so each edge is cut to a LayoutUnit from its own
//! place in the page. That is Chrome's edge where its LayoutUnits add up to the same place (a flex
//! or grid item, a percentage), and a device pixel short at most where Chrome cuts a box's place
//! and size apart before adding them (`left: 0.3px; width: 10.45px` at a scale of 2).
//!
//! Every length and place is first saturated at what a LayoutUnit holds, 2^25 device pixels, as
//! Blink saturates its LayoutUnits, so a box laid out 1e9px away or wide sits and spans as in
//! Chrome, and a length past f32 (two `calc(infinity * 1px)` borders) no longer reaches the boxes
//! around it. Chrome reports and paints such boxes through floats, which hold 2^25 only to 4 px:
//! its `getBoundingClientRect` there is a few pixels off its LayoutUnits, and a box whose far edge
//! comes back to where it started (`margin-left: -1e9px; width: 3e9px` in an `overflow: hidden`
//! box) paints a 2px sliver of its border there. Those are float artifacts and are not followed:
//! here the far edge lands where the LayoutUnits put it, just short of the container.
//!
//! A box whose transforms do more than move it starts at a whole pixel, and so do the sizes and
//! places in it: Blink leaves out what is between the pixels where it cannot be transformed.
//!
//! Known deviation: hit testing reads these snapped boxes where Blink hit-tests its unsnapped
//! layout, so a point less than half a device pixel past an edge can hit the box beside it.
//!
//! With the `writing-mode` feature each `unrounded_layout`,
//! written by the placing algorithm in its own writing mode, is first converted to physical
//! coordinates (see `layout::writing_mode`).

use super::LayoutPassState;
use crate::dom_node_id;
use taffy::{Layout, NodeId, Point, RoundTree, Size, TraversePartialTree};

/// The box that places a box's layout: the writing mode its algorithm runs in and its physical
/// size, in which the placed layout is written (nothing without the `writing-mode` feature)
#[derive(Clone, Copy)]
struct Placer {
    #[cfg(feature = "writing-mode")]
    wm: acss_taffy::Frame,
    #[cfg(feature = "writing-mode")]
    size: Size<f32>,
}

/// The most and the least a LayoutUnit holds, in 64ths of a device pixel: Blink's saturate at
/// `kIntMaxForLayoutUnit` (33554431.98 px) and its negative, so a box laid out 1e9px away or wide
/// (`margin-left: -1e9px`, `calc(infinity * 1px)`) is placed and sized at the limit, as in Chrome
const MOST_UNITS: f64 = i32::MAX as f64;
const LEAST_UNITS: f64 = i32::MIN as f64;

/// How lengths in CSS px are rounded into `final_layout`: to whole device pixels at `scale`
#[derive(Clone, Copy)]
pub(crate) struct Snap {
    scale: f64,
    /// The least and the most a LayoutUnit holds, in CSS px
    limits: (f64, f64),
}

impl Snap {
    pub(crate) fn new(scale: f32) -> Self {
        let scale = f64::from(scale);
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let limit = |units: f64| units / 64.0 / scale;
        Self {
            scale,
            limits: (limit(LEAST_UNITS), limit(MOST_UNITS)),
        }
    }

    /// `v` in LayoutUnits, 64ths of a device pixel, cut toward zero as Blink makes one from a float
    /// (NaN is none). A box's place and size are each saturated (see [`Self::saturate`]) and its
    /// far edge is not: Blink keeps a rect as a place and a size
    fn units(self, v: f32) -> f64 {
        let units = f64::from(v) * self.scale * 64.0;
        if units.is_nan() {
            return 0.0;
        }
        (units + units.signum() * 1e-3).trunc()
    }

    /// `v` in CSS px held to what a LayoutUnit holds at this scale (NaN is none); itself when it
    /// fits, as every length short of 2^25 device pixels does
    fn saturate(self, v: f32) -> f32 {
        if v.is_nan() {
            return 0.0;
        }
        f64::from(v).clamp(self.limits.0, self.limits.1) as f32
    }

    /// `layout` with every length saturated (see [`Self::saturate`])
    fn saturated(self, mut layout: Layout) -> Layout {
        let point = |p: Point<f32>| p.map(|v| self.saturate(v));
        let rect = |r: taffy::Rect<f32>| r.map(|v| self.saturate(v));
        layout.location = point(layout.location);
        layout.size = layout.size.map(|v| self.saturate(v));
        layout.scrollbar_size = layout.scrollbar_size.map(|v| self.saturate(v));
        layout.border = rect(layout.border);
        layout.padding = rect(layout.padding);
        layout.margin = rect(layout.margin);
        let overflow = layout.scrollable_overflow_rect;
        layout.scrollable_overflow_rect =
            taffy::ScrollableOverflow::new(rect(overflow.rect()), overflow.is_reversed());
        layout
    }

    /// `v` cut to a LayoutUnit, in CSS px
    fn cut(self, v: f32) -> f32 {
        (self.units(v) / 64.0 / self.scale) as f32
    }

    /// `units` rounded half up to a device pixel, as Blink rounds a LayoutUnit (`Round`), in CSS px
    fn px(self, units: f64) -> f32 {
        (((units + 32.0) / 64.0).floor() / self.scale) as f32
    }

    /// The rounded end of an extent from `start` of `size`, both in LayoutUnits: at least a device
    /// pixel from the rounded start when `size` is more than 4/64 of one (`SnapSizeToPixel`)
    fn end(self, start: f64, size: f64) -> f32 {
        let (rounded_start, end) = (self.px(start), self.px(start + size));
        if end == rounded_start && size.abs() > 4.0 {
            return (f64::from(rounded_start) + size.signum() / self.scale) as f32;
        }
        end
    }
}

impl LayoutPassState<'_> {
    /// acrender: an SVG image is painted once and shown at any place and scale: its boxes keep the
    /// fractions a LayoutUnit has
    fn snap(&self) -> Snap {
        if self.is_svg_image() {
            return Snap::new(64.0);
        }
        Snap::new(self.viewport.scale())
    }

    /// Round the `unrounded_layout` of `root` and every box below it into `final_layout` (see the
    /// module docs)
    pub(crate) fn round_layout(&mut self, root: NodeId) {
        let snap = self.snap();
        let placer = self.root_placer(root);
        self.round_inner(root, placer, snap, Point::ZERO, Point::ZERO);
        if self.is_svg_image() {
            // its edges are those of the image, which may be shown many times as large
            let root = &mut self.nodes[dom_node_id(root)];
            root.final_layout_mut().size = root.unrounded_layout().size;
        }
    }

    fn round_inner(
        &mut self,
        node_id: NodeId,
        placer: Placer,
        snap: Snap,
        parent_pos: Point<f32>,
        rounded_parent_pos: Point<f32>,
    ) {
        let (pos, rounded_pos, size) =
            self.round_one(node_id, placer, snap, parent_pos, rounded_parent_pos);
        // acrender: what is left out keeps the places it had
        if self.nodes[dom_node_id(node_id)].leaves_contents_out() {
            return;
        }
        let placer = self.placer_of(node_id, size);
        for index in 0..self.child_count(node_id) {
            let child = self.get_child_id(node_id, index);
            if !self.is_out_of_flow(child) {
                crate::with_stack(|| self.round_inner(child, placer, snap, pos, rounded_pos));
            }
        }
        for index in 0..self.hoisted_child_count(node_id) {
            let child = self.get_hoisted_child_id(node_id, index);
            crate::with_stack(|| self.round_inner(child, placer, snap, pos, rounded_pos));
        }
        // acrender: a table's rows and row groups are not among its layout children, but have a box
        // placed in its border box as the cells are (`TableContext::part_layouts`)
        let parts: Vec<NodeId> = match &self.nodes[dom_node_id(node_id)]
            .element_data()
            .map(|e| &e.special_data)
        {
            Some(crate::node::SpecialElementData::TableRoot(table)) => {
                let parts = table.parts().chain(table.column_boxes());
                parts.map(crate::taffy_node_id).collect()
            }
            _ => Vec::new(),
        };
        for part in parts {
            if self.nodes.contains_key(dom_node_id(part)) {
                self.round_one(part, placer, snap, pos, rounded_pos);
            }
        }
    }

    /// Round the `unrounded_layout` of `node_id` into its `final_layout`; its position in the page,
    /// unrounded and rounded, and its physical size, for its children
    fn round_one(
        &mut self,
        node_id: NodeId,
        placer: Placer,
        snap: Snap,
        parent_pos: Point<f32>,
        rounded_parent_pos: Point<f32>,
    ) -> (Point<f32>, Point<f32>, Size<f32>) {
        // acrender: saturated as Blink's LayoutUnits are, each length and then the place in the
        // page; a length past f32 (two `calc(infinity * 1px)` borders sum to infinity) no longer
        // reaches the boxes around it
        let unrounded = snap.saturated(self.physical_unrounded_layout(node_id, placer));

        let pos = Point {
            x: snap.saturate(parent_pos.x + unrounded.location.x),
            y: snap.saturate(parent_pos.y + unrounded.location.y),
        };
        let size = unrounded.size;
        // acrender: in LayoutUnits, each edge cut from its own place (see the module docs)
        let (x, y) = (snap.units(pos.x), snap.units(pos.y));
        let rounded_pos = Point {
            x: snap.px(x),
            y: snap.px(y),
        };
        let between = (x, y) != (snap.units(rounded_pos.x), snap.units(rounded_pos.y));
        let is_turned = between && self.nodes[dom_node_id(node_id)].is_turned();
        let (pos, x, y) = match is_turned {
            true => (
                rounded_pos,
                snap.units(rounded_pos.x),
                snap.units(rounded_pos.y),
            ),
            false => (pos, x, y),
        };
        let width = snap.units(pos.x + size.width) - x;
        let height = snap.units(pos.y + size.height) - y;
        let rounded_end = Point {
            x: snap.end(x, width),
            y: snap.end(y, height),
        };
        let from_left = |v: f32| snap.px(snap.units(pos.x + v)) - rounded_pos.x;
        let from_top = |v: f32| snap.px(snap.units(pos.y + v)) - rounded_pos.y;
        let from_right = |v: f32| rounded_end.x - snap.px(snap.units(pos.x + size.width - v));
        let from_bottom = |v: f32| rounded_end.y - snap.px(snap.units(pos.y + size.height - v));

        let mut layout = unrounded;
        layout.location = Point {
            x: rounded_pos.x - rounded_parent_pos.x,
            y: rounded_pos.y - rounded_parent_pos.y,
        };
        layout.size = Size {
            width: rounded_end.x - rounded_pos.x,
            height: rounded_end.y - rounded_pos.y,
        };
        layout.scrollbar_size = unrounded.scrollbar_size.map(|v| snap.px(snap.units(v)));
        layout.border = taffy::Rect {
            left: from_left(unrounded.border.left),
            right: from_right(unrounded.border.right),
            top: from_top(unrounded.border.top),
            bottom: from_bottom(unrounded.border.bottom),
        };
        layout.padding = taffy::Rect {
            left: from_left(unrounded.padding.left),
            right: from_right(unrounded.padding.right),
            top: from_top(unrounded.padding.top),
            bottom: from_bottom(unrounded.padding.bottom),
        };
        let overflow = unrounded.scrollable_overflow_rect;
        layout.scrollable_overflow_rect = taffy::ScrollableOverflow::new(
            taffy::Rect {
                left: from_left(overflow.left()),
                right: from_left(overflow.right()),
                top: from_top(overflow.top()),
                bottom: from_top(overflow.bottom()),
            },
            overflow.is_reversed(),
        );

        // acrender: the parts of a box in more than one column, each on whole pixels where it is
        let fragments = &self.nodes[dom_node_id(node_id)];
        let fragments = fragments.layout_data().fragments.as_deref();
        let parts = fragments.map(|fragments| {
            #[cfg(feature = "writing-mode")]
            let wm = placer.wm;
            #[cfg(not(feature = "writing-mode"))]
            let wm = acss_taffy::Frame::default();
            let end = Size {
                width: layout.size.width,
                height: layout.size.height,
            };
            super::multicol::physical_parts(fragments, wm, unrounded.size)
                .map(|part| {
                    let (area, place) = (part.area, part.place());
                    let across = (from_left(place.left), from_left(place.right));
                    let down = (from_top(place.top), from_top(place.bottom));
                    // The end of the box is that of its last part, its start that of its first
                    let moved = |place: (f32, f32), start: f32, last: bool, end: f32| match last {
                        true => place.1 - end,
                        false => place.0 - start,
                    };
                    let to_right = area.right >= unrounded.size.width && area.left > 0.0;
                    let to_bottom = area.bottom >= unrounded.size.height && area.top > 0.0;
                    let moved = Point {
                        x: moved(across, from_left(area.left), to_right, end.width),
                        y: moved(down, from_top(area.top), to_bottom, end.height),
                    };
                    super::multicol::Part {
                        area: taffy::Rect {
                            left: across.0 - moved.x,
                            right: across.1 - moved.x,
                            top: down.0 - moved.y,
                            bottom: down.1 - moved.y,
                        },
                        moved,
                    }
                })
                .collect::<Box<[_]>>()
        });
        self.nodes[dom_node_id(node_id)].layout_data_mut().parts = parts;

        // acrender: `unrounded_layout` is left as the placer wrote it: Taffy's cache may skip placing
        // this node again on a later layout, and only `final_layout` is read downstream
        self.set_final_layout(node_id, &layout);
        let to_text = |l: &Layout| l.border.left + l.padding.left;
        let down_to_text = |l: &Layout| l.border.top + l.padding.top;
        let frame = self.nodes[dom_node_id(node_id)].writing_mode();
        let text_shift = match frame.swaps_axes() {
            true => {
                snap.cut(pos.y + down_to_text(&unrounded)) - (rounded_pos.y + down_to_text(&layout))
            }
            false => snap.cut(pos.x + to_text(&unrounded)) - (rounded_pos.x + to_text(&layout)),
        };
        // (lines are only at parts of a pixel where they are across the page: `line_tops`)
        let is_across = !frame.is_vertical() && !crate::node::LineSpace::is_upside_down(frame);
        let text_drop = match is_across {
            true => {
                snap.cut(pos.y + down_to_text(&unrounded)) - (rounded_pos.y + down_to_text(&layout))
            }
            false => 0.0,
        };
        let data = self.nodes[dom_node_id(node_id)].layout_data_mut();
        (data.text_shift, data.text_drop) = (text_shift, text_drop);
        data.exact_size = size.map(|length| snap.cut(length));
        data.between_pixels = (between, is_turned);
        (pos, rounded_pos, size)
    }

    /// The box placing the root: the viewport, in the writing mode the root's algorithm runs in
    fn root_placer(&self, root: NodeId) -> Placer {
        #[cfg(feature = "writing-mode")]
        {
            let (width, height) = self.page_size();
            Placer {
                wm: self.layout_wm_of(dom_node_id(root)),
                size: Size { width, height },
            }
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = root;
            Placer {}
        }
    }

    /// `node_id` as the placer of its children, of physical size `size`; with the `writing-mode`
    /// feature this records the writing mode its algorithm ran in, for CSSOM geometry
    fn placer_of(&mut self, node_id: NodeId, size: Size<f32>) -> Placer {
        #[cfg(feature = "writing-mode")]
        {
            let wm = self.layout_wm_of(dom_node_id(node_id));
            self.node_from_id_mut(node_id)
                .layout_data_mut()
                .writing_mode = wm;
            Placer { wm, size }
        }
        #[cfg(not(feature = "writing-mode"))]
        {
            let _ = (node_id, size);
            Placer {}
        }
    }

    /// `node_id`'s `unrounded_layout` in physical coordinates
    fn physical_unrounded_layout(&self, node_id: NodeId, placer: Placer) -> Layout {
        let layout = self.get_unrounded_layout(node_id);
        #[cfg(feature = "writing-mode")]
        let layout = super::writing_mode::physical_layout(layout, placer.wm, placer.size);
        #[cfg(not(feature = "writing-mode"))]
        let _ = placer;
        layout
    }
}

#[cfg(test)]
mod tests {
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{BaseDocument, DocumentConfig, test_html};

    const PAGE: &str = r#"<!doctype html><html><head><style>
body{margin:0} div{position:absolute;background:#4a8}
</style></head><body>
<div id=b0 style="left:8.25px;top:135.5px;width:20.45px;height:18px"></div>
<div id=b1 style="left:10.5px;top:200.5px;width:33.5px;height:26.5px"></div>
<div id=b2 style="left:20.75px;top:250.4px;width:10.3px;height:10.6px"></div>
<div id=b3 style="left:120.66px;top:300.33px;width:25.25px;height:25.25px"></div>
<div id=b4 style="left:3.3px;top:350.25px;width:50.5px;height:20.75px"></div>
<div id=b5 style="left:70.6px;top:400.5px;width:33.4px;height:13.3px"></div>
<div id=b6 style="left:0.4px;top:450.4px;width:10.4px;height:10.4px"></div>
<div style="left:0;top:500px;display:flex;width:100px;margin:3.5px;border:1px solid">
<div id=f0 style="position:static;flex:1 1 0;height:15.5px"></div>
<div id=f1 style="position:static;flex:1 1 0;height:15.5px"></div>
<div id=f2 style="position:static;flex:1 1 0;height:15.5px"></div></div>
</body></html>"#;

    /// A device scale, and the box edges and flex item edges painted at it
    type Painted = (f32, [[f32; 4]; 7], [[f32; 2]; 3]);

    /// The device pixels Chrome 159 paints each box `b0` to `b6` of `PAGE` on (left, top, right,
    /// bottom) and the left and right of each flex item `f0` to `f2`, read from its screenshots at
    /// a device scale (`--force-device-scale-factor`) of 1, 2 and 3
    const CHROME: [Painted; 3] = [
        (
            1.0,
            [
                [8.0, 136.0, 29.0, 154.0],
                [11.0, 201.0, 44.0, 227.0],
                [21.0, 250.0, 31.0, 261.0],
                [121.0, 300.0, 146.0, 326.0],
                [3.0, 350.0, 54.0, 371.0],
                [71.0, 401.0, 104.0, 414.0],
                [0.0, 450.0, 11.0, 461.0],
            ],
            [[5.0, 38.0], [38.0, 71.0], [71.0, 105.0]],
        ),
        (
            2.0,
            [
                [17.0, 271.0, 57.0, 307.0],
                [21.0, 401.0, 88.0, 454.0],
                [42.0, 501.0, 62.0, 522.0],
                [241.0, 601.0, 292.0, 651.0],
                [7.0, 701.0, 108.0, 742.0],
                [141.0, 801.0, 208.0, 828.0],
                [1.0, 901.0, 22.0, 922.0],
            ],
            [[9.0, 76.0], [76.0, 142.0], [142.0, 209.0]],
        ),
        (
            3.0,
            [
                [25.0, 407.0, 86.0, 461.0],
                [32.0, 602.0, 132.0, 681.0],
                [62.0, 751.0, 93.0, 783.0],
                [362.0, 901.0, 438.0, 977.0],
                [10.0, 1051.0, 161.0, 1113.0],
                [212.0, 1202.0, 312.0, 1241.0],
                [1.0, 1351.0, 32.0, 1382.0],
            ],
            [[14.0, 114.0], [114.0, 214.0], [214.0, 314.0]],
        ),
    ];

    fn load(scale: f32) -> BaseDocument {
        let size = |css: f32| (css * scale) as u32;
        let config = DocumentConfig {
            viewport: Some(Viewport::new(
                size(800.0),
                size(600.0),
                scale,
                ColorScheme::Light,
            )),
            ..DocumentConfig::default()
        };
        let mut doc = test_html::load(PAGE, config);
        doc.resolve(0.0);
        doc
    }

    /// Chrome 159: percentages of transforms are of the size a box has before it is rounded to whole
    /// pixels, and one that is turned starts at a whole pixel
    #[test]
    fn transforms_are_of_the_box_before_it_is_rounded() {
        let mut doc = test_html::load(
            "<style>body { margin: 0 } div { position: absolute; top: 0; left: 0.5px; width: 20.5px; height: 10px }</style>\
             <div id=a style='transform: translateX(-50%)'></div><div id=b style='transform: scale(2)'></div>",
            DocumentConfig::default(),
        );
        doc.resolve(0.0);
        let at = |doc: &BaseDocument, id: &str| {
            let node = doc.get_node(doc.get_element_by_id(id).unwrap()).unwrap();
            let moved = node
                .transform()
                .as_ref()
                .map(|transform| transform.as_coeffs()[4]);
            let layout = node.final_layout();
            (layout.location.x, layout.size.width, moved)
        };
        assert_eq!(at(&doc, "a"), (1.0, 20.0, Some(-10.25)));
        assert_eq!(at(&doc, "b"), (1.0, 21.0, Some(-10.25)));
        for (id, transform, size, moved) in [
            ("a", "rotate(180deg) translateX(100%)", 21.0, Some(0.0)),
            ("b", "translateX(100%)", 20.0, Some(20.5)),
            ("b", "none", 20.0, None),
        ] {
            let node = doc.get_element_by_id(id).unwrap();
            doc.mutate()
                .set_style_property(node, "transform", transform);
            doc.resolve(0.0);
            let (left, width, by) = at(&doc, id);
            assert_eq!((left, width), (1.0, size), "{transform}");
            assert_eq!(by.map(|by| (by * 1e3).round() / 1e3), moved, "{transform}");
        }
    }

    #[test]
    fn boxes_sit_on_the_device_pixels_chrome_paints_them_on() {
        for (scale, boxes, items) in CHROME {
            let doc = load(scale);
            let painted = |id: &str| {
                let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
                let at = node.absolute_position(0.0, 0.0);
                let size = node.final_layout().size;
                [at.x, at.y, at.x + size.width, at.y + size.height].map(|v| v * scale)
            };
            let close = |a: &[f32], b: &[f32]| a.iter().zip(b).all(|(a, b)| (a - b).abs() < 1e-3);
            for (i, chrome) in boxes.iter().enumerate() {
                let ours = painted(&format!("b{i}"));
                assert!(
                    close(&ours, chrome),
                    "b{i} at {scale}: {ours:?}, Chrome {chrome:?}"
                );
            }
            for (i, chrome) in items.iter().enumerate() {
                let ours = painted(&format!("f{i}"));
                let ours = [ours[0], ours[2]];
                assert!(
                    close(&ours, chrome),
                    "f{i} at {scale}: {ours:?}, Chrome {chrome:?}"
                );
            }
        }
    }

    #[test]
    fn a_thin_box_keeps_a_device_pixel() {
        let snap = super::Snap::new(2.0);
        let start = snap.units(10.1);
        assert_eq!(
            (snap.px(start), snap.end(start, snap.units(0.1))),
            (10.0, 10.5)
        );
        assert_eq!(
            snap.end(start, snap.units(0.02)),
            10.0,
            "4/64 of a device pixel or less is nothing"
        );
        let round = |v: f32| snap.px(snap.units(v));
        assert_eq!((round(-0.25), round(0.25)), (0.0, 0.5), "half up");
    }

    const HUGE: &str = r#"<!doctype html><html><head><style>
body{margin:0} .c{display:inline-block;vertical-align:top;overflow:hidden;width:180px;height:120px;margin:4px} .c>div{width:60px;height:40px}
</style></head><body>
<div class=c><div id=m5 style="margin-left: -1e9px; width: 3e9px; border: 10px ridge"></div></div>
<div class=c><div id=m6 style="margin-top: -1e9px; height: 2e9px; border: 10px ridge"></div></div>
<div class=c><div id=m11 style="margin-left: -1e9px; width: 3e9px; border: 9px ridge; border-radius: 9px"></div></div>
<div class=c><div id=m12 style="border: calc(infinity * 1px) double"></div></div>
<div class=c><div id=r7 style="position: relative; left: -3e9px; border: 2e9px double"></div></div>
<div class=c><div id=w1 style="width: 1e9px; height: 1e9px; border: 10px double"></div></div>
<div class=c><div id=ab style="position: absolute; left: -2e9px; width: 4e9px; height: 20px"></div></div>
<div class=c><div id=nest style="margin-left: -1e9px; width: 3e9px"><div id=inner style="margin-left: 1e9px; width: 50px; height: 20px"></div></div></div>
</body></html>"#;

    /// A device scale and the boxes of `HUGE` there: id and (x, y, width, height)
    type ChromeRects = (f32, [(&'static str, [f32; 4]); 9]);

    /// Chrome 159's `getBoundingClientRect()` (x, y, width, height) of each box of `HUGE` at a device
    /// scale of 1 and 2: Blink saturates each length at 2^25 device pixels. The page coordinates
    /// past 2^24 are Chrome's floats, a few pixels off the LayoutUnits they come from
    const CHROME_HUGE: [ChromeRects; 2] = [
        (
            1.0,
            [
                ("m5", [-33554426.0, 4.0, 33554432.0, 60.0]),
                ("m6", [196.0, -33554426.0, 80.0, 33554432.0]),
                ("m11", [-33554042.0, 4.0, 33554432.0, 58.0]),
                ("m12", [580.0, 4.0, 33554432.0, 33554432.0]),
                ("r7", [-33554426.0, 132.0, 33554432.0, 33554432.0]),
                ("w1", [196.0, 132.0, 33554432.0, 33554432.0]),
                ("ab", [-33554430.0, 132.0, 33554428.0, 20.0]),
                ("nest", [-33553850.0, 132.0, 33554428.0, 40.0]),
                ("inner", [578.0, 132.0, 50.0, 20.0]),
            ],
        ),
        (
            2.0,
            [
                ("m5", [-16777211.0, 4.0, 16777216.0, 60.0]),
                ("m6", [196.0, -16777211.0, 80.0, 16777216.0]),
                ("m11", [-16776827.0, 4.0, 16777216.0, 58.0]),
                ("m12", [580.0, 4.0, 16777216.0, 16777216.0]),
                ("r7", [-16777211.0, 132.0, 16777216.0, 16777216.0]),
                ("w1", [196.0, 132.0, 16777216.0, 16777216.0]),
                ("ab", [-16777215.0, 132.0, 16777214.0, 20.0]),
                ("nest", [-16776635.0, 132.0, 16777214.0, 40.0]),
                ("inner", [579.0, 132.0, 50.0, 20.0]),
            ],
        ),
    ];

    #[test]
    fn boxes_past_the_layout_unit_limit_are_placed_and_sized_at_it_as_in_chrome() {
        for (scale, boxes) in CHROME_HUGE {
            let size = |css: f32| (css * scale) as u32;
            let config = DocumentConfig {
                viewport: Some(Viewport::new(
                    size(800.0),
                    size(600.0),
                    scale,
                    ColorScheme::Light,
                )),
                ..DocumentConfig::default()
            };
            let mut doc = test_html::load(HUGE, config);
            doc.resolve(0.0);
            let root = doc.root_element().final_layout();
            assert!(
                root.size.height.is_finite() && root.scrollable_overflow_rect.bottom().is_finite(),
                "the root at {scale}: {root:?}"
            );
            for (id, chrome) in boxes {
                let node = &doc.nodes[doc.get_element_by_id(id).unwrap()];
                let at = node.absolute_position(0.0, 0.0);
                let size = node.final_layout().size;
                let ours = [at.x, at.y, size.width, size.height];
                let off = ours
                    .iter()
                    .zip(chrome)
                    .map(|(a, b)| (a - b).abs())
                    .fold(0.0, f32::max);
                assert!(off <= 8.0, "{id} at {scale}: {ours:?}, Chrome {chrome:?}");
            }
        }
    }
}
