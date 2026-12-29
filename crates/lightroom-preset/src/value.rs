//! The settings of a preset, in one form for both file formats.

use std::collections::BTreeMap;

/// One value. Numbers and switches stay the text they were written as.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum Value {
    Text(String),
    List(Vec<Value>),
    Table(BTreeMap<String, Value>),
}

impl Value {
    pub fn text(&self) -> Option<&str> {
        match self {
            Self::Text(text) => Some(text),
            Self::List(_) | Self::Table(_) => None,
        }
    }

    pub fn table(&self) -> Option<&BTreeMap<String, Self>> {
        match self {
            Self::Table(table) => Some(table),
            Self::Text(_) | Self::List(_) => None,
        }
    }
}

/// The develop settings, by Lightroom's names (`Exposure2012`).
#[derive(Debug, Clone, Default)]
pub(crate) struct Settings(pub BTreeMap<String, Value>);

impl Settings {
    pub fn get(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    /// The settings nested under `key`.
    pub fn table(&self, key: &str) -> Option<Self> {
        self.get(key)?.table().cloned().map(Self)
    }

    pub fn text(&self, key: &str) -> Option<&str> {
        self.get(key)?.text()
    }

    /// The number under `key`, if there is a finite one.
    pub fn number(&self, key: &str) -> Option<f32> {
        parse_number(self.text(key)?)
    }

    /// The number under the first of `keys` that has one.
    pub fn first_number(&self, keys: &[&str]) -> Option<f32> {
        keys.iter().find_map(|key| self.number(key))
    }

    /// Whether any of `keys` holds a number other than 0.
    pub fn any_set(&self, keys: &[&str]) -> bool {
        keys.iter()
            .any(|key| self.number(key).is_some_and(|value| value != 0.0))
    }

    /// The switch under `key`, if there is one.
    pub fn switch(&self, key: &str) -> Option<bool> {
        match self.text(key)?.to_ascii_lowercase().as_str() {
            "true" | "1" => Some(true),
            "false" | "0" => Some(false),
            _ => None,
        }
    }

    /// Whether the group of settings that `key` (`EnableSplitToning`) switches is in use.
    /// Lightroom writes the switch only sometimes; without it the group is on.
    pub fn group_on(&self, key: &str) -> bool {
        self.switch(key) != Some(false)
    }

    /// The points of a curve, 0 to 255: `"x, y"` texts in `.xmp`, one flat list of numbers in
    /// `.lrtemplate`.
    pub fn points(&self, key: &str) -> Option<Vec<[f32; 2]>> {
        let Value::List(items) = self.get(key)? else {
            return None;
        };
        let mut numbers = Vec::with_capacity(items.len() * 2);
        for item in items {
            for number in item.text()?.split(',') {
                numbers.push(parse_number(number)?);
            }
        }
        let (points, rest) = numbers.as_chunks::<2>();
        rest.is_empty().then(|| points.to_vec())
    }
}

pub(crate) fn parse_number(text: &str) -> Option<f32> {
    text.trim()
        .parse()
        .ok()
        .filter(|number: &f32| number.is_finite())
}
