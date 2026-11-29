//! Parse the ICU `MessageFormat` syntax supported by Flutter ARB.

use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Syntax {
    pub(crate) escaping: bool,
    pub(crate) relaxed: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Argument {
    Value,
    Plural,
    Select,
    Date,
}

pub(crate) fn parse<'a>(
    message: &'a str,
    syntax: Syntax,
    known: &BTreeSet<&str>,
    mut literal: impl FnMut(Range<usize>),
) -> Result<BTreeMap<&'a str, Argument>, String> {
    let mut parser = Parser {
        message,
        cursor: 0,
        syntax,
        known,
        literal: &mut literal,
        arguments: BTreeMap::new(),
    };
    parser.message(0)?;
    Ok(parser.arguments)
}

struct Parser<'a, 'b, 'c> {
    message: &'a str,
    cursor: usize,
    syntax: Syntax,
    known: &'b BTreeSet<&'c str>,
    literal: &'b mut dyn FnMut(Range<usize>),
    arguments: BTreeMap<&'a str, Argument>,
}

impl<'a> Parser<'a, '_, '_> {
    fn message(&mut self, depth: usize) -> Result<(), String> {
        if depth >= 64 {
            return Err(self.error("message nesting exceeds 64 levels"));
        }
        let mut start = self.cursor;
        while let Some(character) = self.peek() {
            match character {
                '\'' if self.syntax.escaping => self.quoted()?,
                '{' if !self.syntax.relaxed || self.known_opening() => {
                    self.emit(start);
                    self.argument(depth)?;
                    start = self.cursor;
                }
                '}' if depth > 0 => {
                    self.emit(start);
                    return Ok(());
                }
                '}' if !self.syntax.relaxed => return Err(self.error("unexpected closing brace")),
                _ => self.cursor += character.len_utf8(),
            }
        }
        self.emit(start);
        if depth == 0 {
            Ok(())
        } else {
            Err(self.error("unclosed branch"))
        }
    }

    fn argument(&mut self, depth: usize) -> Result<(), String> {
        self.expect('{')?;
        let name = self.word();
        if name.is_empty() || name.starts_with(|character: char| character.is_ascii_digit()) {
            return Err(self.error("expected a placeholder identifier"));
        }
        if self.consume('}') {
            return self.record(name, Argument::Value);
        }
        self.expect(',')?;
        match self.word() {
            "plural" => {
                self.record(name, Argument::Plural)?;
                self.branches(depth, true)
            }
            "select" => {
                self.record(name, Argument::Select)?;
                self.branches(depth, false)
            }
            "date" | "time" => {
                self.record(name, Argument::Date)?;
                self.expect(',')?;
                self.expect(':')?;
                self.expect(':')?;
                if self.word().is_empty() {
                    return Err(self.error("expected a date or time skeleton"));
                }
                self.expect('}')
            }
            _ => Err(self.error("expected plural, select, date or time")),
        }
    }

    fn branches(&mut self, depth: usize, plural: bool) -> Result<(), String> {
        self.expect(',')?;
        let mut selectors = BTreeSet::new();
        while !self.consume('}') {
            let start = self.cursor;
            if plural && self.consume('=') {
                let number = self.word();
                if number.is_empty() || !number.bytes().all(|byte| byte.is_ascii_digit()) {
                    return Err(self.error("expected an exact plural number"));
                }
            } else {
                let name = self.word();
                if name.is_empty()
                    || plural && !matches!(name, "zero" | "one" | "two" | "few" | "many" | "other")
                {
                    return Err(self.error("invalid plural or select selector"));
                }
            }
            let selector = self.message[start..self.cursor].trim();
            let selector = selector.strip_prefix('=').map_or(selector, str::trim);
            if !selectors.insert(selector) {
                return Err(self.error("duplicate plural or select selector"));
            }
            self.expect('{')?;
            self.message(depth + 1)?;
            self.expect('}')?;
        }
        // Mutant (`mutant_l10n_other_optional`): accept branches without a fallback.
        if !selectors.contains("other") && !cfg!(mutant = "mutant_l10n_other_optional") {
            return Err(self.error("plural and select need an other branch"));
        }
        Ok(())
    }

    fn record(&mut self, name: &'a str, kind: Argument) -> Result<(), String> {
        let previous = self.arguments.entry(name).or_insert(kind);
        if *previous == Argument::Value {
            *previous = kind;
        } else if kind != Argument::Value && kind != *previous {
            return Err(self.error("placeholder has conflicting argument types"));
        }
        Ok(())
    }

    fn quoted(&mut self) -> Result<(), String> {
        self.cursor += 1;
        while let Some(character) = self.peek() {
            self.cursor += character.len_utf8();
            if character == '\'' {
                if self.peek() == Some('\'') {
                    self.cursor += 1;
                } else {
                    return Ok(());
                }
            }
        }
        Err(self.error("unmatched apostrophe"))
    }

    fn known_opening(&self) -> bool {
        let following = self.message[self.cursor + 1..].trim_start();
        self.known.contains(
            following
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .next()
                .unwrap_or(""),
        )
    }

    fn emit(&mut self, start: usize) {
        if start < self.cursor {
            (self.literal)(start..self.cursor);
        }
    }

    fn peek(&self) -> Option<char> {
        self.message[self.cursor..].chars().next()
    }

    fn whitespace(&mut self) {
        self.cursor = self.message.len() - self.message[self.cursor..].trim_start().len();
    }

    fn word(&mut self) -> &'a str {
        self.whitespace();
        let start = self.cursor;
        while let Some(byte) = self.message.as_bytes().get(self.cursor)
            && (byte.is_ascii_alphanumeric() || *byte == b'_')
        {
            self.cursor += 1;
        }
        &self.message[start..self.cursor]
    }

    fn consume(&mut self, expected: char) -> bool {
        self.whitespace();
        if self.peek() == Some(expected) {
            self.cursor += expected.len_utf8();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, expected: char) -> Result<(), String> {
        if self.consume(expected) {
            Ok(())
        } else {
            Err(self.error(&format!("expected {expected:?}")))
        }
    }

    fn error(&self, message: &str) -> String {
        format!(
            "{message} at message column {}",
            self.message[..self.cursor].chars().count() + 1
        )
    }
}
