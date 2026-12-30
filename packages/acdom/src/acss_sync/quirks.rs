//! acrender: quirks mode, the document mode of HTML without a doctype (or with an old one)
//! (<https://quirks.spec.whatwg.org/>). acss takes unitless lengths, colors without `#` and
//! classes and ids in any case; the sheet here is what Chrome adds to the user-agent styles.
//! The quirks of layout are in `layout::quirks`, that of the height of lines in
//! `layout::inline::spans`.

use std::sync::LazyLock;

use crate::{BaseDocument, UserAgentStylesheet};

/// The user-agent sheet Chrome adds in quirks mode (`quirks.css`)
pub(super) const QUIRKS_CSS: &str = r#"@namespace "http://www.w3.org/1999/xhtml";
img[align="left" i] { margin-right: 3px }
img[align="right" i] { margin-left: 3px }
table {
  white-space: normal; line-height: normal; font-weight: normal; font-size: medium; font-variant: normal;
  font-style: normal; color: -internal-quirk-inherit; text-align: start
}
input:not([type=image i]), textarea { box-sizing: border-box }
form { margin-block-end: 1em }
li { list-style-position: inside }
li :is(dir, menu, ol, ul) { list-style-position: outside }
:is(dir, menu, ol, ul) :is(dir, menu, ol, ul, li) { list-style-position: unset }
"#;

static QUIRKS_SHEET: LazyLock<UserAgentStylesheet> =
    LazyLock::new(|| UserAgentStylesheet::parse(QUIRKS_CSS));

impl BaseDocument {
    /// Puts the document in quirks mode, or takes it out. The mode is what the parser finds
    /// before the first element (`TreeSink::set_quirks_mode`): false, with nothing changed, when
    /// the document has elements or author style sheets
    pub fn set_quirks_mode(&mut self, on: bool) -> bool {
        if !self.acss.engine.get_mut().set_quirks_mode(on) {
            return false;
        }
        match on {
            true => self.add_user_agent_stylesheet(QUIRKS_SHEET.clone()),
            false => self.remove_user_agent_stylesheet(&QUIRKS_SHEET),
        }
        self.nodes.line_height_quirk = on;
        true
    }

    /// Puts the document in limited-quirks mode, or takes it out: one with an old doctype of XHTML or
    /// HTML 4, where only the line height calculation quirk applies
    /// (<https://quirks.spec.whatwg.org/#the-line-height-calculation-quirk>). To be called as
    /// [`Self::set_quirks_mode`] is
    pub fn set_limited_quirks_mode(&mut self, on: bool) {
        self.nodes.line_height_quirk = on || self.quirks_mode();
    }

    pub fn quirks_mode(&self) -> bool {
        self.acss.engine.borrow().quirks_mode()
    }
}

#[cfg(test)]
mod tests {
    use crate::{BaseDocument, DocumentConfig};

    const PAGE: &str = "<style>.Note { width: 40; color: ff0000 } #ID { height: 70 }</style>\
                        <b style='font-weight: bold'><table id=id class=note><tr><td>x</table></b>";

    fn load(html: &str) -> BaseDocument {
        let mut doc = crate::test_html::load_in_mode(html, DocumentConfig::default());
        doc.resolve(0.0);
        doc
    }

    fn values(doc: &BaseDocument) -> [String; 4] {
        let table = doc.query_selector("table").unwrap().unwrap();
        ["width", "color", "height", "font-weight"].map(|p| doc.resolved_style_value(table, p))
    }

    #[test]
    fn a_page_without_a_doctype_is_in_quirks_mode() {
        let doc = load(PAGE);
        assert!(doc.quirks_mode());
        assert_eq!(
            values(&doc),
            ["40px", "rgb(255, 0, 0)", "70px", "400"].map(str::to_owned)
        );
        let mut doc = load(&format!("<!doctype html>{PAGE}"));
        assert!(!doc.quirks_mode());
        let standards = values(&doc);
        assert_eq!([&standards[1], &standards[3]], ["rgb(0, 0, 0)", "700"]);
        assert!(
            !doc.set_quirks_mode(true),
            "the mode is set before the first element"
        );
    }
}
