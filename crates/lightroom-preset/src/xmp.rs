//! The newer preset files: an XMP packet with Camera Raw settings.
//!
//! The packet is read into a tree of elements first, and the settings are taken from it. They
//! may be attributes or child elements of the outer `rdf:Description`s. Those of a nested
//! description, such as the profile under `crs:Look`, stay a table of their own.

use std::collections::BTreeMap;

use quick_xml::escape::unescape;
use quick_xml::events::{BytesStart, Event};
use quick_xml::name::{NamespaceResolver, ResolveResult};
use quick_xml::reader::NsReader;

use crate::value::{Settings, Value};
use crate::{LightroomPresetError, MAX_DEPTH, PresetFile};

const RDF_NS: &[u8] = b"http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const CAMERA_RAW_NS: &[u8] = b"http://ns.adobe.com/camera-raw-settings/1.0/";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Namespace {
    Rdf,
    CameraRaw,
    Other,
}

impl From<ResolveResult<'_>> for Namespace {
    fn from(result: ResolveResult<'_>) -> Self {
        match result {
            ResolveResult::Bound(namespace) if namespace.as_ref() == RDF_NS => Self::Rdf,
            ResolveResult::Bound(namespace) if namespace.as_ref() == CAMERA_RAW_NS => {
                Self::CameraRaw
            }
            _ => Self::Other,
        }
    }
}

struct Element {
    namespace: Namespace,
    name: String,
    /// Only the Camera Raw ones.
    attributes: Vec<(String, String)>,
    children: Vec<Element>,
    /// Still escaped.
    text: String,
}

pub(crate) fn read(xml: &str) -> Result<PresetFile, LightroomPresetError> {
    let root = parse(xml).map_err(LightroomPresetError::Damaged)?;
    let mut settings = BTreeMap::new();
    collect_settings(&root, &mut settings);
    // Profiles are files of the same kind.
    let is_profile = settings.get("PresetType").and_then(Value::text) == Some("Look");
    if settings.is_empty() || is_profile {
        return Err(LightroomPresetError::NotAPreset);
    }
    let name = (settings.get("Name"))
        .and_then(|name| match name {
            // One entry per language.
            Value::List(names) => names.first()?.text(),
            name => name.text(),
        })
        .map(str::trim)
        .filter(|name| !name.is_empty())
        .map(str::to_owned);
    Ok(PresetFile {
        name,
        settings: Settings(settings),
    })
}

/// The settings of the outermost descriptions below `element`.
fn collect_settings(element: &Element, settings: &mut BTreeMap<String, Value>) {
    for child in &element.children {
        if child.is(Namespace::Rdf, "Description") {
            settings.extend(child.table());
        } else {
            collect_settings(child, settings);
        }
    }
}

impl Element {
    fn is(&self, namespace: Namespace, name: &str) -> bool {
        self.namespace == namespace && self.name == name
    }

    fn table(&self) -> BTreeMap<String, Value> {
        let attributes = (self.attributes.iter())
            .map(|(name, value)| (name.clone(), Value::Text(value.clone())));
        let children = (self.children.iter())
            .filter(|child| child.namespace == Namespace::CameraRaw)
            .map(|child| (child.name.clone(), child.value()));
        attributes.chain(children).collect()
    }

    fn value(&self) -> Value {
        for child in &self.children {
            if child.namespace != Namespace::Rdf {
                continue;
            }
            match child.name.as_str() {
                "Seq" | "Bag" | "Alt" => {
                    return Value::List(child.children.iter().map(Self::value).collect());
                }
                "Description" => return Value::Table(child.table()),
                _ => {}
            }
        }
        let table = self.table();
        if table.is_empty() {
            Value::Text(self.text.trim().to_owned())
        } else {
            Value::Table(table)
        }
    }
}

/// The packet as an element without a name that holds the outermost ones.
fn parse(xml: &str) -> Result<Element, String> {
    let mut reader = NsReader::from_str(xml);
    let mut open = vec![Element {
        namespace: Namespace::Other,
        name: String::new(),
        attributes: Vec::new(),
        children: Vec::new(),
        text: String::new(),
    }];
    loop {
        let event = reader.read_event().map_err(|error| error.to_string())?;
        match event {
            Event::Start(tag) => {
                if open.len() > MAX_DEPTH {
                    return Err("the elements are nested too deep".to_owned());
                }
                open.push(element(&tag, reader.resolver())?);
            }
            Event::Empty(tag) => {
                let element = element(&tag, reader.resolver())?;
                if let Some(parent) = open.last_mut() {
                    parent.children.push(element);
                }
            }
            // The reader has checked that it closes the element opened last.
            Event::End(_) => {
                if let Some(mut element) = open.pop()
                    && let Some(parent) = open.last_mut()
                {
                    element.text = unescaped(&element.text)?;
                    parent.children.push(element);
                }
            }
            Event::Text(text) => {
                let text = text.decode().map_err(|error| error.to_string())?;
                if let Some(element) = open.last_mut() {
                    element.text.push_str(&text);
                }
            }
            // `&amp;` in a text comes as an event of its own.
            Event::GeneralRef(reference) => {
                let name = reference.decode().map_err(|error| error.to_string())?;
                if let Some(element) = open.last_mut() {
                    element.text.push_str(&format!("&{name};"));
                }
            }
            Event::Eof => break,
            Event::CData(_)
            | Event::Comment(_)
            | Event::Decl(_)
            | Event::PI(_)
            | Event::DocType(_) => {}
        }
    }
    match (open.pop(), open.is_empty()) {
        (Some(root), true) => Ok(root),
        _ => Err("the file ends too early".to_owned()),
    }
}

fn element(tag: &BytesStart<'_>, resolver: &NamespaceResolver) -> Result<Element, String> {
    let (namespace, name) = resolver.resolve_element(tag.name());
    let mut attributes = Vec::new();
    for attribute in tag.attributes() {
        let attribute = attribute.map_err(|error| error.to_string())?;
        let (namespace, name) = resolver.resolve_attribute(attribute.key);
        if Namespace::from(namespace) == Namespace::CameraRaw {
            let value = String::from_utf8_lossy(&attribute.value);
            attributes.push((utf8(name.as_ref()), unescaped(&value)?));
        }
    }
    Ok(Element {
        namespace: namespace.into(),
        name: utf8(name.as_ref()),
        attributes,
        children: Vec::new(),
        text: String::new(),
    })
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

fn unescaped(text: &str) -> Result<String, String> {
    unescape(text)
        .map(|text| text.into_owned())
        .map_err(|error| error.to_string())
}
