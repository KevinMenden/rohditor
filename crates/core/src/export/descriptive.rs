//! What the photographer wrote about a photo (title, caption, keywords, creator, copyright),
//! as an export embeds it: Dublin Core properties in an XMP packet, and the EXIF tags older
//! programs read (`exif.rs`).

use std::fmt::Write;

use rohditor_raw::RawFileInfo;

/// Namespace URI bound to the `dc:` prefix.
pub(super) const DC_NAMESPACE: &str = "http://purl.org/dc/elements/1.1/";

/// The words written into an exported file. An empty field is left out of the file.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct DescriptiveMetadata {
    pub title: String,
    pub caption: String,
    pub keywords: Vec<String>,
    pub creator: String,
    pub copyright: String,
}

impl DescriptiveMetadata {
    #[must_use]
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// The Dublin Core elements to put in an `rdf:Description` that binds `dc:` to
    /// [`DC_NAMESPACE`].
    pub(super) fn dublin_core(&self) -> String {
        let mut xml = String::new();
        push_language_alternative(&mut xml, "title", &self.title);
        push_language_alternative(&mut xml, "description", &self.caption);
        push_list(&mut xml, "subject", "Bag", &self.keywords);
        push_list(
            &mut xml,
            "creator",
            "Seq",
            std::slice::from_ref(&self.creator),
        );
        push_language_alternative(&mut xml, "rights", &self.copyright);
        xml
    }

    /// A complete XMP packet with only these properties.
    pub(super) fn xmp_packet(&self) -> String {
        format!(
            concat!(
                "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>",
                "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">",
                "<rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">",
                "<rdf:Description rdf:about=\"\" xmlns:dc=\"{dc}\">{properties}</rdf:Description>",
                "</rdf:RDF></x:xmpmeta><?xpacket end=\"w\"?>"
            ),
            dc = DC_NAMESPACE,
            properties = self.dublin_core(),
        )
    }
}

/// The photo an export is written for: what its RAW file says, and what the photographer wrote
/// about it, if anything.
#[derive(Debug, Clone, Copy)]
pub struct ExportSource<'a> {
    pub info: &'a RawFileInfo,
    pub descriptive: Option<&'a DescriptiveMetadata>,
}

impl<'a> From<&'a RawFileInfo> for ExportSource<'a> {
    fn from(info: &'a RawFileInfo) -> Self {
        Self {
            info,
            descriptive: None,
        }
    }
}

/// A text that XMP can hold in several languages, given in the default one.
fn push_language_alternative(xml: &mut String, name: &str, text: &str) {
    if !text.is_empty() {
        // Writing to a String cannot fail.
        let _ = write!(
            xml,
            "<dc:{name}><rdf:Alt><rdf:li xml:lang=\"x-default\">{}</rdf:li></rdf:Alt></dc:{name}>",
            escape(text)
        );
    }
}

fn push_list(xml: &mut String, name: &str, container: &str, items: &[String]) {
    let items: String = items
        .iter()
        .filter(|item| !item.is_empty())
        .map(|item| format!("<rdf:li>{}</rdf:li>", escape(item)))
        .collect();
    if !items.is_empty() {
        let _ = write!(
            xml,
            "<dc:{name}><rdf:{container}>{items}</rdf:{container}></dc:{name}>"
        );
    }
}

/// `text` as XML character data. Control characters XML cannot hold are dropped.
fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '\n' | '\t' => escaped.push(character),
            _ if character.is_control() => {}
            '\u{fffe}' | '\u{ffff}' => {}
            _ => escaped.push(character),
        }
    }
    escaped
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn properties_are_escaped_and_empty_ones_left_out() {
        let metadata = DescriptiveMetadata {
            title: "Tide <low> & \u{1}high".to_owned(),
            keywords: ["sea", "", "Zürich"].map(str::to_owned).to_vec(),
            ..DescriptiveMetadata::default()
        };
        assert_eq!(
            metadata.dublin_core(),
            "<dc:title><rdf:Alt><rdf:li xml:lang=\"x-default\">Tide &lt;low&gt; &amp; high\
             </rdf:li></rdf:Alt></dc:title>\
             <dc:subject><rdf:Bag><rdf:li>sea</rdf:li><rdf:li>Zürich</rdf:li></rdf:Bag></dc:subject>"
        );
        assert!(DescriptiveMetadata::default().is_empty());
        assert_eq!(DescriptiveMetadata::default().dublin_core(), "");
    }
}
