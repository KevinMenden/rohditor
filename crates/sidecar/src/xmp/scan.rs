//! Finds the XMP properties Rohditor reads and writes, with their byte positions.
//!
//! This is not a general XMP reader: it looks only at the rating, the label and the
//! keywords, wherever they sit in the packet (attributes or child elements of any
//! `rdf:Description`, under any namespace prefix), and records where they are so the
//! merge can edit the original text.

use std::ops::Range;

use quick_xml::escape::unescape;
use quick_xml::events::Event;
use quick_xml::name::{QName, ResolveResult};
use quick_xml::reader::NsReader;

use super::XmpError;

pub(super) const RDF_NS: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
pub(super) const XMP_NS: &str = "http://ns.adobe.com/xap/1.0/";
pub(super) const DC_NS: &str = "http://purl.org/dc/elements/1.1/";
const LIGHTROOM_NS: &str = "http://ns.adobe.com/lightroom/1.0/";

/// An XMP property Rohditor knows.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Property {
    /// `xmp:Rating`: -1 rejected, 0 to 5 stars.
    Rating,
    /// `xmp:Label`: a color name.
    Label,
    /// `dc:subject`: the keywords, a bag of `rdf:li`.
    Subject,
    /// `lr:hierarchicalSubject`: keywords as `Place|Europe|Paris` paths. Merging only
    /// takes paths away.
    HierarchicalSubject,
}

impl Property {
    fn from_name(namespace: &str, local: &str) -> Option<Self> {
        match (namespace, local) {
            (XMP_NS, "Rating") => Some(Self::Rating),
            (XMP_NS, "Label") => Some(Self::Label),
            (DC_NS, "subject") => Some(Self::Subject),
            (LIGHTROOM_NS, "hierarchicalSubject") => Some(Self::HierarchicalSubject),
            _ => None,
        }
    }
}

/// How a property is written in the packet.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Form {
    /// `xmp:Rating="3"` in the start tag of a description.
    Attribute,
    /// `<xmp:Rating>3</xmp:Rating>`, `<dc:subject>...</dc:subject>`.
    Element,
    /// `<xmp:Label/>`.
    EmptyElement,
}

/// One occurrence of a [`Property`].
#[derive(Debug, Clone)]
pub(super) struct Value {
    pub property: Property,
    pub form: Form,
    /// The attribute with the whitespace before it, or the whole element.
    pub span: Range<usize>,
    /// The text inside the attribute's quotes or the element's content.
    pub inner: Range<usize>,
    /// The element's name as written; empty for an attribute.
    pub element_name: String,
    /// The text of a simple property, or the `rdf:li` items of a bag.
    pub items: Vec<String>,
}

/// Whether the prefix Rohditor would write a property with can be used in a description.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Prefix {
    Declared,
    Missing,
    /// Bound to another namespace.
    Conflict,
}

/// One `rdf:Description`.
#[derive(Debug, Clone)]
pub(super) struct Description {
    /// The element's name as written, `rdf:Description` usually.
    pub name: String,
    pub tag_start: usize,
    /// Where an attribute can be added: after the last attribute.
    pub attr_insert: usize,
    /// The `/>` of a description without content.
    pub empty_close: Option<Range<usize>>,
    /// The start of `</rdf:Description>`.
    pub close_start: Option<usize>,
    pub xmp_prefix: Prefix,
    pub dc_prefix: Prefix,
    pub values: Vec<Value>,
}

/// Every description of a packet, in order.
#[derive(Debug, Default)]
pub(super) struct Scan {
    pub descriptions: Vec<Description>,
}

impl Scan {
    /// Every occurrence of `property`, in document order.
    pub fn occurrences(&self, property: Property) -> impl Iterator<Item = &Value> {
        self.descriptions
            .iter()
            .flat_map(|description| &description.values)
            .filter(move |value| value.property == property)
    }
}

/// A property element whose content is still being read.
struct OpenValue {
    property: Property,
    start: usize,
    content_start: usize,
    name: String,
    items: Vec<String>,
    item_start: Option<usize>,
}

pub(super) fn scan(xml: &str) -> Result<Scan, XmpError> {
    let mut reader = NsReader::from_str(xml);
    let mut scan = Scan::default();
    let mut current: Option<Description> = None;
    // Elements open inside the current description.
    let mut depth = 0_usize;
    let mut open: Option<OpenValue> = None;

    loop {
        let before = to_index(reader.buffer_position());
        let (namespace, event) = reader.read_resolved_event().map_err(malformed)?;
        let namespace = match namespace {
            ResolveResult::Bound(namespace) => {
                String::from_utf8_lossy(namespace.as_ref()).into_owned()
            }
            _ => String::new(),
        };
        let after = to_index(reader.buffer_position());
        let (element, empty) = match event {
            Event::Eof => break,
            Event::Start(element) => (element, false),
            Event::Empty(element) => (element, true),
            Event::End(end) => {
                if depth == 0 {
                    // The end of the description itself.
                    if let Some(mut finished) = current.take() {
                        finished.close_start = Some(before);
                        scan.descriptions.push(finished);
                    }
                    continue;
                }
                depth -= 1;
                let local = String::from_utf8_lossy(end.local_name().as_ref()).into_owned();
                if let Some(value) = open.as_mut()
                    && namespace == RDF_NS
                    && local == "li"
                    && let Some(item_start) = value.item_start.take()
                {
                    let text = unescape_text(&xml[item_start..before])?;
                    if !text.is_empty() {
                        value.items.push(text);
                    }
                }
                if depth == 0
                    && let Some(mut value) = open.take()
                    && let Some(description) = current.as_mut()
                {
                    // A property without bag items holds its text directly.
                    let content = &xml[value.content_start..before];
                    if value.items.is_empty() && !content.contains('<') {
                        let text = unescape_text(content)?;
                        if !text.is_empty() {
                            value.items.push(text);
                        }
                    }
                    description.values.push(Value {
                        property: value.property,
                        form: Form::Element,
                        span: value.start..after,
                        inner: value.content_start..before,
                        element_name: value.name,
                        items: value.items,
                    });
                }
                continue;
            }
            _ => continue,
        };
        let local = String::from_utf8_lossy(element.local_name().as_ref()).into_owned();
        let name = String::from_utf8_lossy(element.name().as_ref()).into_owned();
        let Some(description) = current.as_mut() else {
            if namespace == RDF_NS && local == "Description" {
                let mut description = read_description(xml, &reader, before..after, name)?;
                if empty {
                    scan.descriptions.push(description);
                } else {
                    description.close_start = None;
                    current = Some(description);
                    depth = 0;
                }
            }
            continue;
        };
        if depth == 0
            && let Some(property) = Property::from_name(&namespace, &local)
        {
            if empty {
                description.values.push(Value {
                    property,
                    form: Form::EmptyElement,
                    span: before..after,
                    inner: after..after,
                    element_name: name,
                    items: Vec::new(),
                });
            } else {
                open = Some(OpenValue {
                    property,
                    start: before,
                    content_start: after,
                    name,
                    items: Vec::new(),
                    item_start: None,
                });
            }
        } else if let Some(value) = open.as_mut()
            && !empty
            && namespace == RDF_NS
            && local == "li"
        {
            value.item_start = Some(after);
        }
        if !empty {
            depth += 1;
        }
    }
    if current.is_some() {
        return Err(XmpError::Malformed("unclosed rdf:Description".to_owned()));
    }
    Ok(scan)
}

/// A start tag of a description, read from its text, with the properties it holds as
/// attributes. `reader` has just read the tag, so its namespace scope includes the tag's own
/// declarations.
fn read_description(
    xml: &str,
    reader: &NsReader<&[u8]>,
    tag: Range<usize>,
    name: String,
) -> Result<Description, XmpError> {
    let tag_text = &xml[tag.clone()];
    let bytes = tag_text.as_bytes();
    let empty = tag_text.ends_with("/>");
    // The tag ends at its closing `>` or `/>`; attributes come after the name.
    let end = tag_text.len() - if empty { 2 } else { 1 };
    let mut position = 1 + name.len();
    let mut attr_insert = tag.start + position;
    let mut values = Vec::new();
    loop {
        let space_start = position;
        while position < end && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        if position >= end {
            break;
        }
        let key_start = position;
        while position < end && bytes[position] != b'=' && !bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        let key = &tag_text[key_start..position];
        while position < end && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        if position >= end || bytes[position] != b'=' {
            return Err(XmpError::Malformed(format!("attribute {key} has no value")));
        }
        position += 1;
        while position < end && bytes[position].is_ascii_whitespace() {
            position += 1;
        }
        let quote = *bytes
            .get(position)
            .filter(|quote| matches!(quote, b'"' | b'\''))
            .ok_or_else(|| XmpError::Malformed(format!("attribute {key} is not quoted")))?;
        position += 1;
        let value_start = position;
        while position < end && bytes[position] != quote {
            position += 1;
        }
        if position >= end {
            return Err(XmpError::Malformed(format!(
                "attribute {key} is not closed"
            )));
        }
        let value_end = position;
        position += 1;
        attr_insert = tag.start + position;
        let (resolved, local) = reader.resolver().resolve_attribute(QName(key.as_bytes()));
        if let ResolveResult::Bound(namespace) = resolved
            && let Some(property) = Property::from_name(
                &String::from_utf8_lossy(namespace.as_ref()),
                &String::from_utf8_lossy(local.as_ref()),
            )
        {
            values.push(Value {
                property,
                form: Form::Attribute,
                span: tag.start + space_start..tag.start + position,
                inner: tag.start + value_start..tag.start + value_end,
                element_name: String::new(),
                items: vec![unescape_text(&tag_text[value_start..value_end])?],
            });
        }
    }
    Ok(Description {
        name,
        tag_start: tag.start,
        attr_insert,
        empty_close: empty.then(|| tag.end - 2..tag.end),
        close_start: None,
        xmp_prefix: prefix_state(reader, "xmp", XMP_NS),
        dc_prefix: prefix_state(reader, "dc", DC_NS),
        values,
    })
}

/// Whether `prefix` can be used for `namespace` in the element just read.
fn prefix_state(reader: &NsReader<&[u8]>, prefix: &str, namespace: &str) -> Prefix {
    let probe = format!("{prefix}:x");
    match reader
        .resolver()
        .resolve_attribute(QName(probe.as_bytes()))
        .0
    {
        ResolveResult::Bound(bound) if bound.as_ref() == namespace.as_bytes() => Prefix::Declared,
        ResolveResult::Bound(_) => Prefix::Conflict,
        _ => Prefix::Missing,
    }
}

fn unescape_text(raw: &str) -> Result<String, XmpError> {
    Ok(unescape(raw).map_err(malformed)?.trim().to_owned())
}

fn malformed(error: impl std::fmt::Display) -> XmpError {
    XmpError::Malformed(error.to_string())
}

fn to_index(position: u64) -> usize {
    usize::try_from(position).unwrap_or(usize::MAX)
}
