//! XML helpers for WordprocessingML, on top of those shared with the other format crates in
//! [`libertum_formats_common::xml`]. Its errors turn into [`DocxError`] so the rest of this
//! crate keeps its own error vocabulary.

use libertum_formats_common::xml::XmlError;
pub(crate) use libertum_formats_common::xml::{
    XmlNode, escape_attr, escape_text, parse, read_node, xml_error,
};

use crate::DocxError;

impl From<XmlError> for DocxError {
    fn from(error: XmlError) -> Self {
        match error {
            XmlError::Xml { part, message } => Self::Xml { part, message },
            XmlError::Content { part, message } => Self::Content { part, message },
        }
    }
}

/// Stands in for a properties element that is not there.
static EMPTY: XmlNode = XmlNode {
    name: String::new(),
    attrs: Vec::new(),
    content: Vec::new(),
};

/// Shorthands for the shapes WordprocessingML repeats: small child elements with their value in
/// `w:val`, and lengths in twips (twentieths of a point).
pub(crate) trait WordNode {
    /// The element at the end of a path of child names.
    fn path(&self, names: &[&str]) -> Option<&XmlNode>;
    /// The child `name`, or an empty element when there is none.
    fn props(&self, name: &str) -> &XmlNode;
    /// The `w:val` of the child `name`.
    fn val(&self, name: &str) -> Option<&str>;
    /// Whether the on/off child `name` is on. `None` when it is not there.
    fn switch(&self, name: &str) -> Option<bool>;
    /// The length in attribute `name`, in points.
    fn pt(&self, name: &str) -> Option<f32>;
}

impl WordNode for XmlNode {
    fn path(&self, names: &[&str]) -> Option<&XmlNode> {
        names.iter().try_fold(self, |node, name| node.child(name))
    }

    fn props(&self, name: &str) -> &XmlNode {
        self.child(name).unwrap_or(&EMPTY)
    }

    fn val(&self, name: &str) -> Option<&str> {
        self.child(name)?.attr("val")
    }

    fn switch(&self, name: &str) -> Option<bool> {
        self.child(name).map(XmlNode::on)
    }

    fn pt(&self, name: &str) -> Option<f32> {
        self.attr_f32(name).map(|twips| twips / 20.0)
    }
}
