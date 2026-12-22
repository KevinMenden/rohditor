//! Merging Rohditor's marks and keywords into an XMP file's text.

use std::ops::Range;

use quick_xml::escape::escape;

use super::edit::{Edits, back_over_whitespace, indentation_at, widen_to_line};
use super::scan::{DC_NS, Description, Form, Prefix, Property, Scan, Value, XMP_NS, scan};
use super::{XmpError, parse_rating};
use crate::marks::{ColorLabel, PhotoMarks, PickFlag};
use crate::photo_metadata::has_keyword;
use crate::photo_metadata::normalize_keywords;

/// What to write into an XMP file.
#[derive(Debug, Clone, Copy)]
pub struct XmpUpdate<'a> {
    /// The rating (a rejected photo is rating -1) and the label.
    pub marks: PhotoMarks,
    /// The keywords, or `None` to leave the file's keywords alone.
    pub keywords: Option<&'a [String]>,
}

/// A packet with one empty description, for a photo that has no XMP file yet.
const NEW_PACKET: &str = concat!(
    "<?xpacket begin=\"\u{feff}\" id=\"W5M0MpCehiHzreSzNTczkc9d\"?>\n",
    "<x:xmpmeta xmlns:x=\"adobe:ns:meta/\">\n",
    " <rdf:RDF xmlns:rdf=\"http://www.w3.org/1999/02/22-rdf-syntax-ns#\">\n",
    "  <rdf:Description rdf:about=\"\" xmlns:xmp=\"http://ns.adobe.com/xap/1.0/\"",
    " xmlns:dc=\"http://purl.org/dc/elements/1.1/\"/>\n",
    " </rdf:RDF>\n",
    "</x:xmpmeta>\n",
    "<?xpacket end=\"w\"?>\n",
);

/// What a property should be after the merge.
enum Desired {
    /// Leave it as the file has it.
    Keep,
    /// Not in the file.
    Absent,
    Text(String),
    Items(Vec<String>),
}

/// `existing` (the text of the XMP file, or `None` if there is none) with the rating, label
/// and, if given, keywords of `update`. Everything else in the file stays byte for byte; a
/// property already there is changed in place, a new one is added to the first description.
pub fn merge(existing: Option<&str>, update: &XmpUpdate<'_>) -> Result<String, XmpError> {
    let xml = existing.unwrap_or(NEW_PACKET);
    let scan = scan(xml)?;
    let target = scan.descriptions.first().ok_or(XmpError::NoDescription)?;

    let rdf = rdf_prefix(&target.name);
    let mut edits = Edits::default();
    let mut additions = Additions::new(target, &rdf);
    for (property, desired) in desired_values(&scan, update) {
        let occurrences: Vec<&Value> = scan.occurrences(property).collect();
        match desired {
            Desired::Keep => {}
            Desired::Absent => {
                for value in &occurrences {
                    edits.delete(removal_range(xml, value));
                }
            }
            Desired::Text(_) | Desired::Items(_) => {
                let Some((first, duplicates)) = occurrences.split_first() else {
                    additions.add(property, &desired)?;
                    continue;
                };
                replace_value(&mut edits, first, &desired, &rdf);
                for value in duplicates {
                    edits.delete(removal_range(xml, value));
                }
            }
        }
    }
    additions.apply(xml, &mut edits);
    edits.apply(xml)
}

/// The properties Rohditor writes and what each should be.
fn desired_values(scan: &Scan, update: &XmpUpdate<'_>) -> Vec<(Property, Desired)> {
    let marks = update.marks;
    let existing = |property| {
        scan.occurrences(property)
            .find_map(|value| value.items.first())
    };

    let rating = existing(Property::Rating);
    // XMP has one number for both: a rejected photo is -1, which gives up its stars in the
    // file (Rohditor itself keeps rating and flag apart in its sidecar).
    let wanted_rating: i8 = if marks.flag == PickFlag::Rejected {
        -1
    } else {
        i8::try_from(marks.rating).unwrap_or(0)
    };
    let rating = match rating {
        _ if rating.and_then(|text| parse_rating(text)) == Some(wanted_rating) => Desired::Keep,
        // An unrated photo has no rating; a rating of 0 is only written over another one.
        None if wanted_rating == 0 => Desired::Keep,
        _ => Desired::Text(wanted_rating.to_string()),
    };

    let current_label = existing(Property::Label);
    let label = match (marks.label, current_label) {
        (Some(label), current)
            if current.and_then(|text| ColorLabel::from_stable_name(text)) == Some(label) =>
        {
            Desired::Keep
        }
        (Some(label), _) => Desired::Text(label.label().to_owned()),
        // A label of another editor's own (not one of ours) is not ours to remove.
        (None, Some(text)) if ColorLabel::from_stable_name(text).is_some() => Desired::Absent,
        (None, _) => Desired::Keep,
    };

    let mut values = vec![(Property::Rating, rating), (Property::Label, label)];
    if let Some(keywords) = update.keywords {
        let keywords = normalize_keywords(keywords);
        let current: Vec<String> = scan
            .occurrences(Property::Subject)
            .flat_map(|value| value.items.iter().cloned())
            .collect();
        let subject = if keywords == current {
            Desired::Keep
        } else if keywords.is_empty() {
            Desired::Absent
        } else {
            Desired::Items(keywords.clone())
        };
        values.push((Property::Subject, subject));
        values.push((
            Property::HierarchicalSubject,
            remaining_paths(scan, &keywords),
        ));
    }
    values
}

/// The hierarchical paths (`Place|Europe|Paris`) whose keyword, the last part, is still one of
/// `keywords`. The others would bring a removed keyword back in Lightroom. New keywords get no
/// path: Rohditor's have no hierarchy.
fn remaining_paths(scan: &Scan, keywords: &[String]) -> Desired {
    let paths = || {
        scan.occurrences(Property::HierarchicalSubject)
            .flat_map(|value| &value.items)
    };
    let remaining: Vec<String> = paths()
        .filter(|path| {
            let keyword = path.rsplit('|').next().unwrap_or_default();
            has_keyword(keywords, keyword.trim())
        })
        .cloned()
        .collect();
    if remaining.len() == paths().count() {
        Desired::Keep
    } else if remaining.is_empty() {
        Desired::Absent
    } else {
        Desired::Items(remaining)
    }
}

/// Change one existing occurrence in place, in the form it has.
fn replace_value(edits: &mut Edits, value: &Value, desired: &Desired, rdf: &str) {
    let content = match desired {
        Desired::Text(text) => escape(text.as_str()).into_owned(),
        Desired::Items(items) => bag(items, rdf),
        Desired::Keep | Desired::Absent => return,
    };
    match value.form {
        Form::Attribute | Form::Element => edits.replace(value.inner.clone(), content),
        Form::EmptyElement => edits.replace(
            value.span.clone(),
            format!("<{name}>{content}</{name}>", name = value.element_name),
        ),
    }
}

/// What deleting `value` removes: the attribute with the space before it, or the element with
/// its line.
fn removal_range(xml: &str, value: &Value) -> Range<usize> {
    match value.form {
        Form::Attribute => value.span.clone(),
        Form::Element | Form::EmptyElement => widen_to_line(xml, value.span.clone()),
    }
}

/// An `rdf:Bag` of `rdf:li` items, with `rdf` the prefix the file binds to the RDF namespace.
fn bag(items: &[String], rdf: &str) -> String {
    let (bag, item) = (qualify(rdf, "Bag"), qualify(rdf, "li"));
    let items: String = items
        .iter()
        .map(|text| format!("<{item}>{}</{item}>", escape(text.as_str())))
        .collect();
    format!("<{bag}>{items}</{bag}>")
}

fn qualify(prefix: &str, local: &str) -> String {
    if prefix.is_empty() {
        local.to_owned()
    } else {
        format!("{prefix}:{local}")
    }
}

/// Properties new to the file, collected for the first description.
struct Additions<'a> {
    description: &'a Description,
    rdf: &'a str,
    attributes: String,
    children: String,
}

impl<'a> Additions<'a> {
    fn new(description: &'a Description, rdf: &'a str) -> Self {
        Self {
            description,
            rdf,
            attributes: String::new(),
            children: String::new(),
        }
    }

    fn add(&mut self, property: Property, desired: &Desired) -> Result<(), XmpError> {
        match (property, desired) {
            (Property::Rating | Property::Label, Desired::Text(text)) => {
                check_prefix(self.description.xmp_prefix, "xmp")?;
                let local = if property == Property::Rating {
                    "Rating"
                } else {
                    "Label"
                };
                self.attributes
                    .push_str(&format!(" xmp:{local}=\"{}\"", escape(text.as_str())));
            }
            (Property::Subject, Desired::Items(items)) => {
                check_prefix(self.description.dc_prefix, "dc")?;
                self.children.push_str(&format!(
                    "<dc:subject>{}</dc:subject>",
                    bag(items, self.rdf)
                ));
            }
            _ => {}
        }
        Ok(())
    }

    /// Queue the additions as edits to the description, declaring the `xmp` and `dc`
    /// prefixes there if it does not have them yet.
    fn apply(self, xml: &str, edits: &mut Edits) {
        let description = self.description;
        let mut attributes = String::new();
        if self.attributes.contains(" xmp:") && description.xmp_prefix == Prefix::Missing {
            attributes.push_str(&format!(" xmlns:xmp=\"{XMP_NS}\""));
        }
        if self.children.contains("<dc:") && description.dc_prefix == Prefix::Missing {
            attributes.push_str(&format!(" xmlns:dc=\"{DC_NS}\""));
        }
        attributes.push_str(&self.attributes);
        if !attributes.is_empty() {
            edits.insert(description.attr_insert, attributes);
        }
        if self.children.is_empty() {
            return;
        }
        let indent = indentation_at(xml, description.tag_start);
        let child = format!("\n{indent}  {}", self.children);
        if let Some(close) = &description.empty_close {
            // `<rdf:Description .../>` becomes an element with content.
            edits.replace(
                close.clone(),
                format!(">{child}\n{indent}</{}>", description.name),
            );
        } else if let Some(close_start) = description.close_start {
            edits.insert(back_over_whitespace(xml, close_start), child);
        }
    }
}

fn check_prefix(state: Prefix, prefix: &'static str) -> Result<(), XmpError> {
    if state == Prefix::Conflict {
        return Err(XmpError::PrefixConflict(prefix));
    }
    Ok(())
}

/// The prefix of the `rdf:Description` element's own name, which is the one the file binds to
/// the RDF namespace; empty if the file uses it as the default namespace.
fn rdf_prefix(description_name: &str) -> String {
    description_name
        .split_once(':')
        .map_or_else(String::new, |(prefix, _)| prefix.to_owned())
}
