//! acrender: which picture an `<img>` (or an SVG `<image>`, a `<video>` before it plays, an
//! `<object>` or an `<embed>` of a picture) shows and when it is fetched: HTML
//! "update the image data" and "reacting to environment changes". The picture is the one its source
//! set gives for this screen (`srcset.rs`); a change to what the source set is made of, or a screen
//! that another source suits better, asks for it again. A picture stays until the one asked for after
//! it is here, or cannot be shown.

use crate::layout::damage::ALL_DAMAGE;
use crate::net::{ImageHandler, ResourceHandler};
use crate::node::{ElementData, ImageData, ImageKey, MissingImage, SpecialElementData};
use crate::srcset::{parse_srcset, pick};
use crate::traits::node_id::NodeId;
use crate::util::ImageType;
use crate::{BaseDocument, LocalName, local_name};
use markup5ever::ns;

/// What an image was last asked to show
#[derive(Debug, Clone, PartialEq)]
pub struct ImageRequest {
    /// The URL as written, and how many of its pixels go to a CSS px. None when it has no source
    pub(crate) source: Option<(String, f64)>,
    /// What it waits for
    pub(crate) key: Option<ImageKey>,
    pub(crate) failed: bool,
    /// The screen changed, not the element: a failure leaves things as they were
    pub(crate) for_screen: bool,
}

/// The picture an image shows, or the one it was to show and could not
#[derive(Debug, Clone, PartialEq)]
pub struct ShownImage {
    pub url: String,
    /// How many pixels of the picture go to a CSS px
    pub density: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub(crate) enum ImageUpdate {
    /// Its source set may be another
    Element,
    /// The same one, and it is wanted although `loading=lazy`
    Wanted,
    /// `loading` is no longer `lazy`: the source it picked before is fetched
    Eager,
    /// The viewport or its scale changed, or how wide it is laid out with `sizes=auto`
    Screen,
}

/// The attributes of an `<img>` that make it ask for its picture again
pub(crate) fn of_image(name: &LocalName) -> bool {
    matches!(
        &**name,
        "src" | "srcset" | "sizes" | "crossorigin" | "referrerpolicy"
    )
}

/// What the value of an attribute of an `<img>` stands for: another one with the same meaning
/// changes nothing
pub(crate) fn state_of(name: &LocalName, value: Option<&str>) -> Option<&'static str> {
    const POLICIES: [&str; 8] = [
        "no-referrer",
        "no-referrer-when-downgrade",
        "same-origin",
        "origin",
        "strict-origin",
        "origin-when-cross-origin",
        "strict-origin-when-cross-origin",
        "unsafe-url",
    ];
    match &**name {
        "crossorigin" => Some(ImageKey::cors_of(value)),
        "type" => Some(match value {
            Some(kind) if kind.eq_ignore_ascii_case("image") => "image",
            _ => "other",
        }),
        "referrerpolicy" => {
            let same =
                |policy: &&str| value.is_some_and(|value| value.eq_ignore_ascii_case(policy));
            Some(POLICIES.into_iter().find(|p| same(p)).unwrap_or_default())
        }
        _ => None,
    }
}

/// The attributes of a `<source>` that the images after it follow
pub(crate) fn of_source(name: &LocalName) -> bool {
    matches!(
        &**name,
        "srcset" | "sizes" | "media" | "type" | "width" | "height"
    )
}

impl BaseDocument {
    fn is_html_element(&self, node_id: NodeId, tag: &LocalName) -> bool {
        self.get_node(node_id)
            .and_then(|node| node.element_data())
            .is_some_and(|e| e.name.local == *tag && e.name.ns == ns!(html))
    }

    fn is_img(&self, node_id: NodeId) -> bool {
        self.get_node(node_id)
            .and_then(|node| node.element_data())
            .is_some_and(|e| e.name.local == local_name!("img"))
    }

    fn picture_of(&self, node_id: NodeId) -> Option<NodeId> {
        let parent = self.get_node(node_id)?.dom_parent()?;
        self.is_html_element(parent, &local_name!("picture"))
            .then_some(parent)
    }

    /// The `<img>` asks for its picture again, with the next `flush_image_updates`; at once when
    /// its `src` is all it has and that picture is already here, or it has no source: a script that
    /// clears `src` sees at once that the picture is gone
    pub(crate) fn image_changed(&mut self, node_id: NodeId) {
        let node = &self.nodes[node_id];
        let img = self.is_img(node_id);
        let plain = (!img
            || node
                .attr(local_name!("srcset"))
                .is_none_or(|srcset| srcset.trim().is_empty()))
            && self.picture_of(node_id).is_none();
        let here = plain
            && match (node.element_data().filter(|e| e.is_picture()))
                .and_then(ElementData::image_source)
            {
                None | Some("") => true,
                Some(src) => self.url.resolve_relative(src).is_some_and(|url| {
                    let cors = ImageKey::cors_of(node.attr(local_name!("crossorigin")));
                    self.image_cache
                        .contains_key(&ImageKey::new(url.as_str(), cors))
                }),
            };
        match here {
            true => self.update_image(node_id, ImageUpdate::Element),
            false => {
                self.image_updates.insert(node_id);
                // which `<source>` it takes its sides from does not wait: they are in its computed
                // style
                if img && self.picture_of(node_id).is_some() {
                    self.select_image_source(node_id);
                }
            }
        }
    }

    /// `<input>` `node_id` became an image button, or is none any more: what it held as the other
    /// control goes, and its picture is asked for, or goes too
    pub(crate) fn image_button_changed(&mut self, node_id: NodeId) {
        let Some(element) = self.nodes[node_id].element_data() else {
            return;
        };
        if element.is_image_button() {
            self.set_picture(node_id, SpecialElementData::None, |_| {});
            self.image_changed(node_id);
        } else {
            self.lazy_images.remove(&node_id);
            self.update_image(node_id, ImageUpdate::Element);
        }
    }

    /// A `<source>` changed, came or left: the images after it in `<picture>` `parent` may have
    /// another source. `at` is where it is, or was, among the children
    pub(crate) fn picture_source_changed(&mut self, parent: NodeId, at: usize) {
        if !self.is_html_element(parent, &local_name!("picture")) {
            return;
        }
        let after = self.nodes[parent].dom_children().get(at..).unwrap_or(&[]);
        let images: Vec<NodeId> = after
            .iter()
            .copied()
            .filter(|id| self.is_img(*id))
            .collect();
        for image in images {
            self.image_changed(image);
        }
    }

    /// `child` is about to leave its parent, or came to it
    pub(crate) fn picture_child_moves(&mut self, child: NodeId) {
        let Some(parent) = self.picture_of(child) else {
            return;
        };
        if self.is_img(child) {
            self.image_changed(child);
        } else if self.is_html_element(child, &local_name!("source"))
            && let Some(at) = self.nodes[parent].index_of_child(child)
        {
            self.picture_source_changed(parent, at + 1);
        }
    }

    pub(crate) fn source_attribute_changed(&mut self, node_id: NodeId) {
        if self.is_html_element(node_id, &local_name!("source")) {
            self.picture_child_moves(node_id);
        }
    }

    /// Whether mutators leave it to [`flush_image_updates`](Self::flush_image_updates) that the
    /// images they changed ask for their pictures; each can say otherwise
    /// ([`DocumentMutator::defer_image_updates`](crate::DocumentMutator::defer_image_updates))
    pub fn set_defers_image_updates(&mut self, defers: bool) {
        self.defers_image_updates = defers;
    }

    /// Whether some `<img>` is to ask for its picture (`flush_image_updates`)
    pub fn has_image_updates(&self) -> bool {
        !self.image_updates.is_empty()
            || !self.resized_images.is_empty()
            || self.screen_changed_for_images
    }

    /// Whether `<img>` `node_id` is to ask for its picture
    pub fn has_image_update(&self, node_id: NodeId) -> bool {
        self.image_updates.contains(&node_id)
    }

    /// The `<img>`s whose source set changed ask for their pictures. A mutator does it as it ends,
    /// unless it leaves that for later ([`set_defers_image_updates`](Self::set_defers_image_updates)):
    /// HTML waits for a microtask, so that a script that sets `src`, `sizes` and `srcset` asks once.
    /// Whether one of them is in a document with a browsing context, and so may load or fail
    pub fn flush_image_updates(&mut self) -> bool {
        let mut updated = self.screen_changed_for_images && !self.responsive_images.is_empty();
        for node_id in std::mem::take(&mut self.image_updates) {
            if self.get_node(node_id).is_some() {
                updated |= self.has_browsing_context(node_id);
                self.update_image(node_id, ImageUpdate::Element);
            }
        }
        let resized = std::mem::take(&mut self.resized_images);
        updated |= !resized.is_empty();
        let others = match std::mem::take(&mut self.screen_changed_for_images) {
            true => self.responsive_images.clone(),
            false => resized,
        };
        for node_id in others {
            match self.get_node(node_id).is_some() {
                true => self.update_image(node_id, ImageUpdate::Screen),
                false => {
                    self.responsive_images.remove(&node_id);
                }
            }
        }
        updated
    }

    /// The same for `<img>` `node_id` alone, whose own attributes changed
    pub fn flush_image_update(&mut self, node_id: NodeId) -> bool {
        if !self.image_updates.contains(&node_id) || self.get_node(node_id).is_none() {
            return false;
        }
        self.update_image(node_id, ImageUpdate::Element);
        self.has_browsing_context(node_id)
    }

    /// The element `width` and `height` of image `element` are taken from, when it is not itself
    pub(crate) fn dimension_source(&self, element: &ElementData) -> Option<&ElementData> {
        self.get_node(element.image_dimensions?)?.element_data()
    }

    fn set_dimension_source(&mut self, node_id: NodeId, source: Option<NodeId>) {
        let Some(element) = self.nodes[node_id].element_data_mut() else {
            return;
        };
        let old = std::mem::replace(&mut element.image_dimensions, source);
        if old.is_some() || source.is_some() {
            self.acss_hints_changed(node_id);
        }
    }

    /// HTML "update the source set" and "select an image source": the URL as written and its density
    fn select_image_source(&mut self, node_id: NodeId) -> Option<(String, f64)> {
        if self.shows_linked_picture(node_id) {
            let link = self.nodes[node_id].element_data()?.image_source()?;
            return (!link.is_empty()).then(|| (link.to_owned(), 1.0));
        }
        let element = self.nodes[node_id].element_data()?;
        if !element.is_picture() {
            return None;
        }
        let img = self.is_img(node_id);
        let picture = self.picture_of(node_id).filter(|_| img);
        let own = img && element.attr(local_name!("srcset")).is_some();
        match own || picture.is_some() {
            true => self.responsive_images.insert(node_id),
            false => {
                if self.responsive_images.remove(&node_id) {
                    self.set_dimension_source(node_id, None);
                }
                let src = self.nodes[node_id].attr(local_name!("src"))?;
                return (!src.is_empty()).then(|| (src.to_owned(), 1.0));
            }
        };
        let auto = self.auto_source_size(node_id);
        let sources: Vec<NodeId> = picture.map_or_else(Vec::new, |picture| {
            let children = self.nodes[picture].dom_children().iter().copied();
            children
                .take_while(|id| *id != node_id)
                .filter(|id| self.is_html_element(*id, &local_name!("source")))
                .collect()
        });
        for source in sources {
            let attr = |doc: &Self, name| doc.nodes[source].attr(name).map(str::to_owned);
            let Some(srcset) = attr(self, local_name!("srcset")) else {
                continue;
            };
            if attr(self, local_name!("media")).is_some_and(|media| !self.media_matches_now(&media))
                || attr(self, local_name!("type")).is_some_and(|kind| {
                    !kind.trim().is_empty() && !crate::preload::type_supported("image", &kind)
                })
            {
                continue;
            }
            // a <source> that says no sizes has those of a lazy image laid out by `sizes=auto`
            let sizes = attr(self, local_name!("sizes"))
                .or_else(|| auto.is_some().then(|| "auto".to_owned()));
            let set = self.pick_source(&srcset, sizes.as_deref(), None, auto);
            if set.is_some() {
                let sized = attr(self, local_name!("width")).is_some()
                    || attr(self, local_name!("height")).is_some();
                self.set_dimension_source(node_id, sized.then_some(source));
                return set;
            }
        }
        self.set_dimension_source(node_id, None);
        let attr = |name| self.nodes[node_id].attr(name).map(str::to_owned);
        let (src, sizes) = (attr(local_name!("src")), attr(local_name!("sizes")));
        let srcset = attr(local_name!("srcset")).unwrap_or_default();
        self.pick_source(&srcset, sizes.as_deref(), src.as_deref(), auto)
    }

    /// The source for this screen of a source set, as attributes write it
    pub(crate) fn pick_source(
        &mut self,
        srcset: &str,
        sizes: Option<&str>,
        src: Option<&str>,
        auto: Option<f32>,
    ) -> Option<(String, f64)> {
        self.flush_pending_device_changes();
        let engine = self.acss.engine.borrow();
        let dppx = f64::from(engine.device().dppx);
        let size = || f64::from(engine.source_size(sizes.unwrap_or_default(), auto));
        pick(parse_srcset(srcset), src, dppx, size)
            .map(|(url, density)| (url.into_owned(), density))
    }

    fn is_auto_sized(&self, node_id: NodeId) -> bool {
        let first = self.nodes[node_id]
            .attr(local_name!("sizes"))
            .and_then(|sizes| sizes.split(',').next());
        first.is_some_and(|first| first.trim().eq_ignore_ascii_case("auto"))
            && !self.nodes[node_id]
                .element_data()
                .is_some_and(|e| e.is_video())
            && self.is_loading_lazy(node_id)
    }

    /// `sizes=auto` of a lazy image in the document: how wide it is laid out, or was before it had
    /// no box
    fn auto_source_size(&self, node_id: NodeId) -> Option<f32> {
        let node = &self.nodes[node_id];
        if !node.flags.is_in_document() || !self.is_auto_sized(node_id) {
            return None;
        }
        node.element_data()?.image_width
    }

    /// Layout ran: the lazy images with `sizes=auto` that are as wide as they were not before pick
    /// their source again with the next `flush_image_updates`
    pub(crate) fn auto_sized_images_laid_out(&mut self) {
        for node_id in self.responsive_images.clone() {
            let laid_out = self
                .get_node(node_id)
                .is_some_and(|node| node.try_layout_data().is_some());
            if !laid_out || !self.has_box(node_id) || !self.is_auto_sized(node_id) {
                continue;
            }
            let layout = self.nodes[node_id].final_layout();
            let edges = (layout.padding + layout.border).horizontal_axis_sum();
            let width = Some((layout.size.width - edges).max(0.0));
            if let Some(element) = self.nodes[node_id].element_data_mut()
                && element.image_width != width
            {
                element.image_width = width;
                self.resized_images.insert(node_id);
            }
        }
    }

    /// Whether the image already asked for the picture its source set gives (it came, failed or is
    /// on its way), so coming into the document does not ask again
    pub(crate) fn image_known(&mut self, node_id: NodeId) -> bool {
        if self.image_updates.contains(&node_id) {
            return true;
        }
        let asked = |doc: &Self| Some(doc.nodes[node_id].element_data()?.image_request.is_some());
        asked(self) == Some(true) && {
            let source = self.select_image_source(node_id);
            let element = self.nodes[node_id].element_data();
            element.is_some_and(|e| e.image_request.as_ref().is_some_and(|r| r.source == source))
        }
    }

    /// The URL of the picture image `node_id` shows or could not show; none while another one that
    /// was asked for since is on its way, unless only the screen changed
    pub fn image_url(&self, node_id: NodeId) -> Option<&str> {
        let element = self.get_node(node_id)?.element_data()?;
        let waits = |r: &ImageRequest| r.key.is_some() && !r.for_screen;
        if element.image_request.as_deref().is_some_and(waits) {
            return None;
        }
        Some(&element.image_shown.as_ref()?.url)
    }

    /// Whether the picture of `node_id` is on its way, or about to be asked for
    pub fn is_image_pending(&self, node_id: NodeId) -> bool {
        self.image_updates.contains(&node_id)
            || self
                .get_node(node_id)
                .and_then(|node| node.element_data())
                .and_then(|e| e.image_request.as_ref())
                .is_some_and(|request| request.key.is_some())
    }

    pub(crate) fn update_image(&mut self, node_id: NodeId, why: ImageUpdate) {
        let before = self.stand_in(node_id);
        self.update_image_now(node_id, why);
        self.stand_in_changed(node_id, before);
    }

    /// How image `node_id` is laid out without a picture
    fn stand_in(&self, node_id: NodeId) -> Option<MissingImage<'static>> {
        let missing = self.get_node(node_id)?.element_data()?.missing_image()?;
        Some(match missing {
            MissingImage::Text(_) => MissingImage::Text(""),
            MissingImage::Icon => MissingImage::Icon,
            MissingImage::Nothing => MissingImage::Nothing,
        })
    }

    fn stand_in_changed(&mut self, node_id: NodeId, before: Option<MissingImage<'static>>) {
        if self.stand_in(node_id) != before {
            self.lay_out_image_again(node_id);
        }
    }

    /// What stands in for the picture of `node_id` is another thing
    pub(crate) fn lay_out_image_again(&mut self, node_id: NodeId) {
        let node = &mut self.nodes[node_id];
        if let Some(element) = node.element_data_mut() {
            element.repaint();
        }
        node.clear_layout_cache();
        node.insert_damage(ALL_DAMAGE);
    }

    fn update_image_now(&mut self, node_id: NodeId, why: ImageUpdate) {
        self.image_updates.remove(&node_id);
        // an image in a document without a browsing context is not fetched (HTML "update the image
        // data" step 1); it is once the element is adopted into one
        if !self.has_browsing_context(node_id) {
            return;
        }
        let source = match why {
            ImageUpdate::Eager => self.nodes[node_id]
                .element_data()
                .and_then(|e| e.image_request.as_ref()?.source.clone()),
            _ => self.select_image_source(node_id),
        };
        let Some(element) = self.nodes[node_id].element_data() else {
            return;
        };
        let shows = element.image_data().is_some();
        if why == ImageUpdate::Screen {
            let asked = element
                .image_request
                .as_ref()
                .and_then(|r| r.source.as_ref());
            if asked == source.as_ref() {
                return;
            }
            if let Some(((asked, _), (url, density))) = asked.zip(source.as_ref())
                && asked == url
            {
                return self.image_density_changed(node_id, *density);
            }
        }
        let asks = source.is_some()
            || (element.is_picture() && element.attr(local_name!("src")).is_some());
        let cors = ImageKey::cors_of(element.attr(local_name!("crossorigin")));
        // a picture that is shown follows the screen however far the page is from it
        let lazy = !matches!(why, ImageUpdate::Wanted | ImageUpdate::Eager)
            && !(why == ImageUpdate::Screen && shows)
            && self.defers_lazy_images
            && self.is_loading_lazy(node_id);
        let url = source.as_ref().and_then(|(raw, _)| self.resolve_url(raw));
        self.lazy_images.remove(&node_id);
        let shown = shows.then_some(element.image_shown.as_ref()).flatten();
        let is_here = url.as_ref().is_some_and(|url| {
            let key = ImageKey::new(url.as_str(), cors);
            shown.is_some_and(|shown| shown.url == key.url) && self.image_cache.contains_key(&key)
        });

        let element = self.nodes[node_id].element_data_mut().unwrap();
        element.image_asks += 1;
        element.image_changes += u32::from(!is_here);
        element.image_request = asks.then(|| {
            Box::new(ImageRequest {
                source,
                key: None,
                failed: false,
                for_screen: why == ImageUpdate::Screen && shows,
            })
        });
        if !asks {
            return self.drop_picture(node_id);
        }
        let Some(url) = url else {
            return self.picture_failed(node_id);
        };
        let key = ImageKey::new(url.as_str(), cors);
        if let Some(image) = self.image_cache.get(&key).cloned() {
            self.net_provider.reused(&url, "image");
            return self.show_picture(node_id, key.url, image);
        }
        // a lazy image is fetched once the page comes near it (one that is already here is shown at
        // once, as the "list of available images" has it)
        if lazy {
            self.lazy_images.insert(node_id);
            return;
        }
        if let Some(element) = self.nodes[node_id].element_data_mut()
            && let Some(request) = &mut element.image_request
        {
            request.key = Some(key.clone());
        }
        if let Some(waiting) = self.pending_images.get_mut(&key) {
            waiting.push((node_id, ImageType::Image));
            self.net_provider.reused(&url, "image");
            return;
        }
        self.pending_images
            .insert(key, vec![(node_id, ImageType::Image)]);
        let handler = ImageHandler::new(&url, cors).parsing_into(self.svg_images());
        self.net_provider.fetch(
            self.id(),
            self.build_request(url),
            // no node: `pending_images` has those that wait
            ResourceHandler::boxed(self.tx.clone(), None, self.shell_provider.clone(), handler),
        );
    }

    /// The picture at `key` is here (None: it cannot be shown): `node_id`, which waited for it, shows
    /// it, unless it asked for another one since
    pub(crate) fn image_answered(
        &mut self,
        node_id: NodeId,
        key: &ImageKey,
        image: Option<ImageData>,
    ) {
        let request = self
            .get_node_mut(node_id)
            .and_then(|node| node.element_data_mut())
            .and_then(|element| element.image_request.as_mut());
        let Some(request) = request.filter(|request| request.key.as_ref() == Some(key)) else {
            return;
        };
        request.key = None;
        match image {
            Some(image) => self.show_picture(node_id, key.url.clone(), image),
            None => {
                self.picture_failed(node_id);
                self.lay_out_image_again(node_id);
            }
        }
    }

    fn show_picture(&mut self, node_id: NodeId, url: String, image: ImageData) {
        self.set_picture(
            node_id,
            SpecialElementData::Image(Box::new(image)),
            |element| {
                let source = element
                    .image_request
                    .as_ref()
                    .and_then(|r| r.source.as_ref());
                let density = source.map_or(1.0, |(_, density)| *density);
                element.image_shown = Some(Box::new(ShownImage { url, density }));
                element.image_loads += 1;
            },
        );
    }

    fn picture_failed(&mut self, node_id: NodeId) {
        let Some(element) = self.nodes[node_id].element_data_mut() else {
            return;
        };
        let Some(request) = &mut element.image_request else {
            return;
        };
        request.failed = true;
        if request.for_screen {
            return;
        }
        let source = request.source.clone();
        element.image_loads += 1;
        self.drop_picture(node_id);
        let shown = source.map(|(raw, density)| {
            let url = self.resolve_url(&raw).map_or(raw, String::from);
            Box::new(ShownImage { url, density })
        });
        if let Some(element) = self.nodes[node_id].element_data_mut() {
            element.image_shown = shown;
        }
    }

    fn drop_picture(&mut self, node_id: NodeId) {
        let shows = self.nodes[node_id]
            .element_data()
            .is_some_and(|e| e.image_data().is_some() || e.image_shown.is_some());
        if shows {
            self.set_picture(node_id, SpecialElementData::None, |element| {
                element.image_shown = None;
            });
        }
    }

    fn image_density_changed(&mut self, node_id: NodeId, density: f64) {
        let node = &mut self.nodes[node_id];
        let Some(element) = node.element_data_mut() else {
            return;
        };
        let mut waits = false;
        if let Some(request) = &mut element.image_request {
            waits = request.key.is_some();
            if let Some(source) = &mut request.source {
                source.1 = density;
            }
        }
        if !waits && let Some(shown) = &mut element.image_shown {
            shown.density = density;
            element.repaint();
            node.clear_layout_cache();
            node.insert_damage(ALL_DAMAGE);
        }
    }

    fn set_picture(
        &mut self,
        node_id: NodeId,
        data: SpecialElementData,
        also: impl FnOnce(&mut ElementData),
    ) {
        let node = &mut self.nodes[node_id];
        let Some(element) = node.element_data_mut() else {
            return;
        };
        element.special_data = data;
        also(element);
        element.repaint();
        node.clear_layout_cache();
        node.insert_damage(ALL_DAMAGE);
        self.note_moving_images(node_id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::traits::net::{NetHandler, NetProvider, Request};
    use crate::traits::shell::{ColorScheme, Viewport};
    use crate::{DocumentConfig, qual_name};
    use std::sync::{Arc, Mutex};

    type Asked = (String, Box<dyn NetHandler>);

    #[derive(Default)]
    struct Net(Mutex<Vec<Asked>>);
    impl NetProvider for Net {
        fn fetch(&self, _: usize, request: Request, handler: Box<dyn NetHandler>) {
            let name = request.url.path().trim_start_matches('/').to_owned();
            self.0.lock().unwrap().push((name, handler));
        }
    }

    struct Page {
        doc: BaseDocument,
        net: Arc<Net>,
    }

    impl Page {
        fn new(html: &str, scale: f32) -> Self {
            let net = Arc::new(Net::default());
            let config = DocumentConfig {
                net_provider: Some(net.clone()),
                base_url: Some("https://page.example/".into()),
                viewport: Some(Viewport::new(
                    (800.0 * scale) as u32,
                    (600.0 * scale) as u32,
                    scale,
                    ColorScheme::Light,
                )),
                ..DocumentConfig::default()
            };
            let doc = match html.starts_with("<!-- quirks -->") {
                true => crate::test_html::load_in_mode(html, config),
                false => crate::test_html::load(html, config),
            };
            Self { doc, net }
        }

        fn id(&self, id: &str) -> NodeId {
            self.doc.get_element_by_id(id).unwrap()
        }

        fn asked(&self) -> Vec<String> {
            let asked = self.net.0.lock().unwrap();
            asked.iter().map(|(name, _)| name.clone()).collect()
        }

        /// Answers what is asked for: `WxH.png` with a picture of that size, others with nothing
        fn answer(&mut self) {
            for (name, handler) in std::mem::take(&mut *self.net.0.lock().unwrap()) {
                let size = name.trim_end_matches(".png").split_once('x');
                let size = size.and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
                let mut bytes = Vec::new();
                if let Some((w, h)) = size {
                    image::RgbaImage::new(w, h)
                        .write_to(
                            &mut std::io::Cursor::new(&mut bytes),
                            image::ImageFormat::Png,
                        )
                        .unwrap();
                }
                handler.bytes(name, bytes.into());
            }
            self.doc.handle_messages();
        }

        fn size(&mut self, id: &str) -> (f32, f32) {
            self.doc.resolve(0.0);
            let size = self.doc.get_node(self.id(id)).unwrap().final_layout().size;
            (size.width, size.height)
        }

        fn shown(&self, id: &str) -> (Option<String>, f64, u32) {
            let element = self
                .doc
                .get_node(self.id(id))
                .unwrap()
                .element_data()
                .unwrap();
            let url = element.image_shown.as_ref().map(|shown| {
                shown
                    .url
                    .trim_start_matches("https://page.example/")
                    .to_owned()
            });
            (url, element.image_density(), element.image_loads)
        }

        fn set(&mut self, id: &str, name: &str, value: &str) {
            let id = self.id(id);
            let name = crate::QualName::new(None, ns!(), LocalName::from(name));
            self.doc.mutate().set_attribute(id, name, value);
        }

        fn window(&mut self, width: u32) {
            self.doc.viewport_mut().window_size.0 = width;
        }
    }

    #[test]
    fn an_image_shows_the_source_for_the_screen_at_its_density() {
        let html = "<img id=i src=10x10.png srcset='20x20.png 2x, 40x40.png 4x'>";
        for (scale, name, size) in [
            (1.0, "10x10.png", 10.0),
            (2.0, "20x20.png", 10.0),
            (4.0, "40x40.png", 10.0),
        ] {
            let mut page = Page::new(html, scale);
            assert_eq!(page.asked(), [name]);
            page.answer();
            assert_eq!(page.size("i"), (size, size), "{scale}");
        }
        let mut page = Page::new(
            "<img id=i sizes=50vw srcset='100x50.png 100w, 800x400.png 800w'>",
            1.0,
        );
        assert_eq!(page.asked(), ["800x400.png"]);
        page.answer();
        assert_eq!(page.size("i"), (400.0, 200.0));
        assert_eq!(page.shown("i"), (Some("800x400.png".into()), 2.0, 1));
    }

    #[test]
    fn a_picture_takes_its_first_source_that_fits_and_its_sides() {
        let mut page = Page::new(
            "<picture id=p><source media=print srcset=1x1.png><source type=image/nope srcset=2x2.png><source srcset=''>\
             <source id=s media='(min-width: 700px)' srcset=30x30.png width=60 height=20><img id=i src=4x4.png width=8 height=8></picture>",
            1.0,
        );
        assert_eq!(page.asked(), ["30x30.png"]);
        assert_eq!(page.size("i"), (60.0, 20.0));
        page.answer();
        page.window(600);
        assert_eq!(page.size("i"), (8.0, 8.0));
        assert_eq!(page.asked(), ["4x4.png"]);
        assert_eq!(
            page.shown("i"),
            (Some("30x30.png".into()), 1.0, 1),
            "the old one stays until the new one is here"
        );
        page.answer();
        assert_eq!(page.shown("i"), (Some("4x4.png".into()), 1.0, 2));
        page.window(800);
        page.set("s", "width", "90");
        assert_eq!(page.size("i"), (90.0, 20.0));
        assert_eq!(
            page.shown("i").0,
            Some("30x30.png".into()),
            "from the cache"
        );
        let (picture, source) = (page.id("p"), page.id("s"));
        page.doc.mutate().remove_node(source);
        assert_eq!(page.size("i"), (8.0, 8.0));
        page.doc.mutate().prepend_nodes(picture, &[source]);
        assert_eq!(page.size("i"), (90.0, 20.0));
    }

    #[test]
    fn a_resize_that_changes_the_density_alone_asks_for_nothing() {
        let mut page = Page::new("<img id=i srcset='100x100.png 100w'>", 1.0);
        page.answer();
        assert_eq!(page.size("i"), (800.0, 800.0));
        page.window(400);
        assert_eq!(page.size("i"), (400.0, 400.0));
        assert_eq!((page.asked().len(), page.shown("i").2), (0, 1));
    }

    #[test]
    fn a_script_that_sets_several_attributes_asks_once() {
        let mut page = Page::new("<img id=i>", 1.0);
        let id = page.id("i");
        let mut m = page.doc.mutate();
        m.defer_image_updates(true);
        m.set_attribute(id, qual_name!("src"), "1x1.png");
        m.set_attribute(id, qual_name!("srcset"), "2x2.png");
        drop(m);
        assert_eq!(page.asked(), [""; 0]);
        assert!(page.doc.is_image_pending(id) && page.doc.has_image_updates());
        page.doc.flush_image_updates();
        assert_eq!(page.asked(), ["2x2.png"]);
        page.answer();
        page.set("i", "srcset", "1x1.png");
        page.answer();
        let mut m = page.doc.mutate();
        m.defer_image_updates(true);
        m.clear_attribute(id, qual_name!("srcset"));
        drop(m);
        assert_eq!(
            page.shown("i").0,
            Some("1x1.png".into()),
            "what is here is shown at once"
        );
        assert!(!page.doc.is_image_pending(id));
    }

    #[test]
    fn the_sides_of_another_source_do_not_wait_for_its_picture() {
        let mut page = Page::new(
            "<picture><source id=s srcset=1x1.png width=100 height=100><source srcset=1x1.png width=300 height=150>\
             <img id=i></picture>",
            1.0,
        );
        let source = page.id("s");
        let mut m = page.doc.mutate();
        m.defer_image_updates(true);
        m.set_attribute(source, qual_name!("type"), "x-foo/x-bar");
        drop(m);
        assert!(page.doc.has_image_updates());
        assert_eq!(page.size("i"), (300.0, 150.0));
    }

    #[test]
    fn only_the_last_picture_asked_for_is_shown() {
        let mut page = Page::new("<img id=i src=1x1.png>", 1.0);
        page.set("i", "src", "2x2.png");
        page.set("i", "src", "3x3.png");
        assert_eq!(page.asked(), ["1x1.png", "2x2.png", "3x3.png"]);
        page.answer();
        assert_eq!(page.shown("i"), (Some("3x3.png".into()), 1.0, 1));
        page.set("i", "src", "broken");
        page.answer();
        assert_eq!(page.shown("i"), (Some("broken".into()), 1.0, 2));
        assert_eq!(page.size("i"), (16.0, 16.0), "the icon of a broken image");
        page.set("i", "src", "");
        assert_eq!(page.shown("i"), (None, 1.0, 3));
    }

    #[test]
    fn sizes_auto_is_how_wide_the_image_is_laid_out() {
        let mut page = Page::new(
            "<picture><source srcset='50x5.png 50w, 500x50.png 500w' type=''>\
             <img id=a loading=lazy sizes=auto style='width: 40px; height: 10px'></picture>",
            1.0,
        );
        page.doc.set_defers_lazy_images(true);
        page.answer();
        page.size("a");
        let id = page.id("a");
        page.doc.update_image(id, ImageUpdate::Wanted);
        page.answer();
        assert_eq!(page.shown("a").0.as_deref(), Some("50x5.png"));
        // wider: another one; without a box: the last width counts
        page.set("a", "style", "width: 400px; height: 10px");
        page.size("a");
        page.size("a");
        page.answer();
        assert_eq!(page.shown("a").0.as_deref(), Some("500x50.png"));
        page.set("a", "style", "display: none");
        page.size("a");
        assert_eq!(page.doc.auto_source_size(id), Some(400.0));
    }

    #[test]
    fn the_sides_of_a_picture_give_its_ratio_until_it_is_here() {
        let mut page = Page::new(
            "<div style='width: 200px'><img id=i src=30x10.png width=100 height=50 style='width: 100%; height: auto; display: block'></div>",
            1.0,
        );
        assert_eq!(page.size("i"), (200.0, 100.0));
        page.answer();
        let (width, height) = page.size("i");
        assert_eq!((width, height.round()), (200.0, 67.0));
    }

    /// Chrome 159
    #[test]
    fn an_image_without_a_source_has_no_size_of_its_own() {
        let mut page = Page::new(
            "<img id=a><img id=b src=''><img id=c width=200 height=100><img id=d width=200>\
             <img id=e width=200 height=100 style='width: auto; height: auto'>\
             <img id=f width=200 height=100 style='width: 80px; height: auto'>\
             <img id=g style='width: 100%; display: block'>\
             <div style='float: left'><img id=h width=200 height=100 style='max-width: 100%'></div>",
            1.0,
        );
        let sizes = ["a", "b", "c", "d", "e", "f", "g", "h"].map(|id| page.size(id));
        let of_none = (0.0, 0.0);
        let own = (200.0, 100.0);
        let expected = [
            of_none,
            of_none,
            own,
            (200.0, 0.0),
            of_none,
            (80.0, 40.0),
            (784.0, 0.0),
            own,
        ];
        assert_eq!(sizes, expected);
    }

    /// Chrome 159: a box as wide as what it holds is no wider than its room for a picture that would
    /// fit in it
    #[test]
    fn a_picture_wider_than_the_room_does_not_make_its_box_so() {
        let img = "<img src=1000x500.png style='max-width: 100%'>";
        let block = "<img src=1000x500.png style='max-width: 100%; display: block'>";
        let set = "<img src=1000x500.png style='max-width: 100%; display: block; width: 900px'>";
        for around in [
            "display: inline-block",
            "float: left",
            "display: table",
            "position: absolute",
            "display: inline-flex; flex-direction: column",
        ] {
            for (img, height) in [(img, 200.0), (block, 200.0), (set, 200.0)] {
                let mut page = Page::new(
                    &format!(
                        "<div style='position: relative; width: 400px; font: 0/0 a'>\
                         <div id=box style='{around}'>{}</div></div>",
                        img.replace("<img", "<img id=i")
                    ),
                    1.0,
                );
                page.answer();
                let got = (page.size("box"), page.size("i"));
                assert_eq!(got, ((400.0, height), (400.0, height)), "{around}: {img}");
            }
        }
    }

    #[test]
    fn a_preload_takes_the_source_for_the_screen() {
        let page = Page::new(
            "<link rel=preload as=image href=1x1.png imagesrcset='2x2.png 100w, 3x3.png 400w' imagesizes=400px>",
            1.0,
        );
        assert_eq!(page.asked(), ["3x3.png"]);
    }

    /// Sizes measured in Chrome 159: the box is the icon and the text beside it
    #[test]
    fn an_image_that_cannot_be_shown_is_laid_out_as_its_text() {
        let mut page = Page::new(
            "<style>body { font: 16px/20px sans-serif; width: 600px } .t { display: inline-block }</style>\
             <span class=t id=word>testing</span><span class=t id=tip>tip</span><br>\
             <div id=row><img id=alt src=x alt=testing></div> <img id=none src=x> <img id=empty src=x alt=''>\
             <img id=bare> <img id=title src=x title=tip> <img id=nosrc alt=testing>\
             <img id=sized src=x width=200 height=100 alt=testing> <img id=place src=x width=200 height=100>\
             <img id=block src=x alt=testing style='display: block; width: 200px; aspect-ratio: 2'>\
             <div style='display: flex'><img id=flex src=x width=200 height=100 alt=testing></div>\
             <div style='width: 60px'><img id=wrap src=x alt='testing words that wrap'></div>\
             <img id=edges src=x alt=testing style='border: 3px solid; padding: 2px; min-width: 300px'>",
            1.0,
        );
        assert_eq!(page.size("alt"), (0.0, 0.0), "nothing yet while it loads");
        page.answer();
        let (word, tip) = (page.size("word").0, page.size("tip").0);
        let near = |got: (f32, f32), width: f32, height: f32| {
            assert!(
                (got.0 - width).abs() < 1.01 && got.1 == height,
                "{got:?}, not {width}x{height}"
            );
        };
        near(page.size("alt"), 16.0 + word, 20.0);
        assert_eq!(
            page.size("row").1,
            20.0,
            "its text is on the line's baseline"
        );
        assert_eq!(page.size("none"), (16.0, 16.0));
        assert_eq!(page.size("empty"), (0.0, 0.0));
        assert_eq!(page.size("bare"), (0.0, 0.0));
        near(page.size("title"), 16.0 + tip, 20.0);
        near(page.size("nosrc"), 16.0 + word, 20.0);
        near(page.size("sized"), 16.0 + word, 20.0);
        assert_eq!(page.size("place"), (200.0, 100.0));
        assert_eq!(page.size("block"), (200.0, 100.0));
        assert_eq!(page.size("flex"), (200.0, 100.0));
        let wrapped = page.size("wrap");
        assert!(wrapped.0 < 17.0 + word && wrapped.1 >= 60.0, "{wrapped:?}");
        assert_eq!(page.size("edges"), (310.0, 30.0));

        page.set("alt", "alt", "tip");
        near(page.size("alt"), 16.0 + tip, 20.0);
        page.set("alt", "alt", "");
        assert_eq!(page.size("alt"), (0.0, 0.0));
        page.set("alt", "alt", "testing");
        page.set("alt", "src", "30x40.png");
        page.doc.flush_image_updates();
        assert_eq!(page.size("alt"), (0.0, 0.0), "another one is on its way");
        page.answer();
        assert_eq!(page.size("alt"), (30.0, 40.0));
        page.set("alt", "src", "");
        near(page.size("alt"), 16.0 + word, 20.0);
    }

    /// Sizes measured in Chrome 159: such an image is a block as any other
    #[test]
    #[cfg(feature = "floats")]
    fn a_block_of_an_image_without_a_picture_is_as_wide_as_its_container() {
        let html = "<style>body { margin: 0; font: 16px/20px sans-serif; width: 64px } img { display: block }</style>\
             <img id=icon src=x><img id=empty src=x alt=''><img id=bare>\
             <img id=wide src=x style='width: 200px'><img id=most src=x style='max-width: 40px'>\
             <div id=under style='width: 20px'><img id=wrap src=x alt=testing></div>";
        let mut page = Page::new(html, 1.0);
        page.answer();
        assert_eq!(page.size("icon"), (64.0, 16.0));
        assert_eq!(page.size("empty"), (64.0, 0.0));
        assert_eq!(page.size("bare"), (0.0, 0.0));
        assert_eq!(page.size("wide"), (200.0, 16.0));
        assert_eq!(page.size("most"), (40.0, 16.0));
        assert_eq!(
            page.size("wrap"),
            (20.0, 36.0),
            "a word that does not fit beside the icon is under it"
        );
    }

    #[test]
    fn an_image_with_a_size_keeps_it_with_its_text_in_quirks_mode() {
        let html = "<!-- quirks --><img id=i src=x width=200 height=100 alt=testing>";
        let mut page = Page::new(html, 1.0);
        page.answer();
        assert_eq!(page.size("i"), (200.0, 100.0));
    }

    #[test]
    fn an_image_may_be_any_kind_of_box_whatever_it_shows() {
        for display in [
            "table",
            "inline-table",
            "table-cell",
            "table-row",
            "flex",
            "inline-flex",
            "grid",
            "list-item",
            "contents",
            "flow-root",
            "inline-block",
            "table-caption",
            "none",
            "block",
        ] {
            let html =
                format!("<div><img id=i src=x alt=testing style='display: {display}'>text</div>");
            let mut page = Page::new(&html, 1.0);
            page.size("i");
            page.answer();
            page.size("i");
            for (name, value) in [
                ("alt", ""),
                ("alt", "words that wrap"),
                ("src", "30x40.png"),
                ("src", "y"),
                ("alt", ""),
                ("src", ""),
                ("alt", "testing"),
                ("src", "30x40.png"),
                ("alt", "x"),
                ("src", "z"),
                ("style", "display: table"),
                ("style", ""),
                ("alt", ""),
                ("style", "display: table"),
                ("alt", "a"),
                ("src", "10x10.png"),
                ("style", ""),
            ] {
                page.set("i", name, value);
                page.size("i");
                page.doc.flush_image_updates();
                page.size("i");
                page.answer();
                page.size("i");
            }
            assert_eq!(page.size("i"), (10.0, 10.0), "{display}");
        }
    }

    #[test]
    fn an_image_button_shows_its_picture() {
        let mut page = Page::new(
            "<style>input{font:20px monospace;border:0;padding:0}</style>\
             <input id=a type=image src=30x20.png width=60><input id=b type=IMAGE src=no.png alt=''>\
             <input id=c src=10x10.png srcset='7x7.png'><input id=d type=image>",
            1.0,
        );
        assert_eq!(page.asked(), ["30x20.png", "no.png"]);
        page.answer();
        assert_eq!(page.size("a"), (60.0, 40.0));
        assert_eq!(page.size("b"), (0.0, 0.0));
        assert_eq!(page.shown("a"), (Some("30x20.png".into()), 1.0, 1));
        let text = |page: &Page, id: &str| {
            let node = page.doc.get_node(page.id(id)).unwrap();
            let element = node.element_data().unwrap();
            element.input_button_text().map(str::to_owned)
        };
        assert_eq!(text(&page, "d").as_deref(), Some("Submit"));
        let (width, _) = page.size("d");
        assert!(width > 16.0, "{width}");

        let field = page.size("c");
        page.set("c", "type", "image");
        page.answer();
        assert_eq!(page.size("c"), (10.0, 10.0));
        page.set("c", "type", "text");
        assert_eq!(page.size("c"), field);
        assert_eq!(page.shown("c").0, None);
        page.set("c", "type", "image");
        assert_eq!(page.size("c"), (10.0, 10.0));
        let c = page.id("c");
        page.doc.mutate().clear_attribute(c, qual_name!("src"));
        assert_eq!(text(&page, "c").as_deref(), Some("Submit"));
        page.set("c", "value", "Go");
        assert_eq!(text(&page, "c").as_deref(), Some("Go"));
        page.set("c", "alt", "Send");
        assert_eq!(text(&page, "c").as_deref(), Some("Send"));
    }
}
