//! Reads the Lua table of an `.lrtemplate` file as data. Nothing in it is ever run: anything
//! but a table of tables, strings, numbers and switches is an error.

use std::collections::BTreeMap;

use crate::MAX_DEPTH;
use crate::value::Value;

/// The value assigned in `name = value`, which is all such a file holds.
pub(crate) fn parse_assignment(text: &str) -> Result<Value, String> {
    let mut parser = Parser { text, position: 0 };
    parser.word()?;
    parser.expect('=')?;
    (parser.value(0)?).ok_or_else(|| "it holds no table".to_owned())
}

struct Parser<'a> {
    text: &'a str,
    position: usize,
}

impl<'a> Parser<'a> {
    fn rest(&self) -> &'a str {
        &self.text[self.position..]
    }

    /// The next character after spaces and comments, which are skipped.
    fn peek(&mut self) -> Option<char> {
        loop {
            let rest = self.rest();
            let trimmed = rest.trim_start();
            self.position += rest.len() - trimmed.len();
            if !trimmed.starts_with("--") {
                return trimmed.chars().next();
            }
            self.position += trimmed.find('\n').unwrap_or(trimmed.len());
        }
    }

    fn take(&mut self, expected: char) -> bool {
        let found = self.peek() == Some(expected);
        if found {
            self.position += expected.len_utf8();
        }
        found
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        if self.take(expected) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {expected:?}")))
        }
    }

    fn error(&self, reason: &str) -> String {
        let line = self.text[..self.position].matches('\n').count() + 1;
        format!("{reason} in line {line}")
    }

    /// Letters, digits, and what numbers are written with.
    fn word(&mut self) -> Result<&'a str, String> {
        self.peek();
        let rest = self.rest();
        let end = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || "_.+-".contains(c)))
            .unwrap_or(rest.len());
        if end == 0 {
            return Err(self.error("expected a name or a value"));
        }
        self.position += end;
        Ok(&rest[..end])
    }

    /// One value, or `None` for `nil`.
    fn value(&mut self, depth: usize) -> Result<Option<Value>, String> {
        match self.peek() {
            Some('{') => self.table(depth + 1).map(Some),
            Some('"' | '\'') => self.string().map(|text| Some(Value::Text(text))),
            _ => {
                let word = self.word()?;
                match word {
                    "nil" => Ok(None),
                    // `LOC "$$$/Path=Name"`: a name that Lightroom translates.
                    "LOC" => self.string().map(|text| {
                        let name = text.split_once('=').map_or(text.as_str(), |(_, name)| name);
                        Some(Value::Text(name.to_owned()))
                    }),
                    "true" | "false" => Ok(Some(Value::Text(word.to_owned()))),
                    _ if word.parse::<f64>().is_ok() => Ok(Some(Value::Text(word.to_owned()))),
                    _ => Err(self.error("expected a value")),
                }
            }
        }
    }

    /// A table with names, or a list without. In a mix of both the names win.
    fn table(&mut self, depth: usize) -> Result<Value, String> {
        if depth > MAX_DEPTH {
            return Err(self.error("the tables are nested too deep"));
        }
        self.expect('{')?;
        let mut items = Vec::new();
        let mut named = BTreeMap::new();
        while !self.take('}') {
            if let Some(name) = self.entry_name()? {
                if let Some(value) = self.value(depth)? {
                    named.insert(name, value);
                }
            } else if let Some(value) = self.value(depth)? {
                items.push(value);
            }
            if !self.take(',') && !self.take(';') && self.peek() != Some('}') {
                return Err(self.error("expected ',' or '}'"));
            }
        }
        if named.is_empty() {
            Ok(Value::List(items))
        } else {
            Ok(Value::Table(named))
        }
    }

    /// The `name =` or `["name"] =` before a value. Without one nothing is read.
    fn entry_name(&mut self) -> Result<Option<String>, String> {
        if self.take('[') {
            let name = match self.peek() {
                Some('"' | '\'') => self.string()?,
                _ => self.word()?.to_owned(),
            };
            self.expect(']')?;
            self.expect('=')?;
            return Ok(Some(name));
        }
        if !(self.peek()).is_some_and(|first| first.is_ascii_alphabetic() || first == '_') {
            return Ok(None);
        }
        let start = self.position;
        let name = self.word()?;
        if self.take('=') {
            return Ok(Some(name.to_owned()));
        }
        self.position = start;
        Ok(None)
    }

    fn string(&mut self) -> Result<String, String> {
        let Some(quote @ ('"' | '\'')) = self.peek() else {
            return Err(self.error("expected a text"));
        };
        let start = self.position + 1;
        let mut text = String::new();
        let mut characters = self.text[start..].char_indices();
        while let Some((offset, character)) = characters.next() {
            if character == quote {
                self.position = start + offset + 1;
                return Ok(text);
            }
            if character != '\\' {
                text.push(character);
                continue;
            }
            match characters.next() {
                Some((_, 'n' | 'r' | 't')) => text.push(' '),
                // A character by its number (`\065`) is not used in presets.
                Some((_, escaped)) => text.push(escaped),
                None => break,
            }
        }
        Err(self.error("a text without an end"))
    }
}
