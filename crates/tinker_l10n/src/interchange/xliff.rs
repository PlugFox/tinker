//! Read and write XLIFF 2.0 segments and their translator notes.

use std::fmt::Write;

use roxmltree::{Document, Node};
use tinker_core::Error;

use super::{Catalog, Row};

const NS: &str = "urn:oasis:names:tc:xliff:document:2.0";
const NOTES: [&str; 3] = ["description", "placeholders", "arb-metadata"];

pub(crate) fn write_xliff(catalog: &Catalog) -> Result<Vec<u8>, Error> {
    if catalog.rows.is_empty() {
        return Err(invalid("a catalog must contain at least one unit"));
    }
    let mut xml = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
    write!(
        xml,
        "<xliff xmlns=\"{NS}\" version=\"2.0\" srcLang=\"{}\"",
        catalog.source_locale.replace('_', "-"),
    )
    .expect("writing to String cannot fail");
    if let Some(target) = &catalog.target_locale {
        write!(xml, " trgLang=\"{}\"", target.replace('_', "-"))
            .expect("writing to String cannot fail");
    }
    xml.push_str(">\n  <file id=\"arb\" canResegment=\"no\">\n");
    for (index, row) in catalog.rows.iter().enumerate() {
        write!(xml, "    <unit id=\"{}\" name=\"", index + 1)
            .expect("writing to String cannot fail");
        escape(&row.key, &mut xml)?;
        xml.push_str("\">\n");
        let values = [&row.description, &row.placeholders, &row.metadata];
        if values.iter().any(|value| !value.is_empty()) {
            xml.push_str("      <notes>\n");
            for (category, value) in NOTES.into_iter().zip(values) {
                if !value.is_empty() {
                    write!(xml, "        <note category=\"{category}\">")
                        .expect("writing to String cannot fail");
                    escape(value, &mut xml)?;
                    xml.push_str("</note>\n");
                }
            }
            xml.push_str("      </notes>\n");
        }
        xml.push_str("      <segment>\n        <source xml:space=\"preserve\">");
        escape(&row.source, &mut xml)?;
        xml.push_str("</source>\n");
        if catalog.target_locale.is_some() {
            xml.push_str("        <target xml:space=\"preserve\">");
            escape(&row.translation, &mut xml)?;
            xml.push_str("</target>\n");
        }
        xml.push_str("      </segment>\n    </unit>\n");
    }
    xml.push_str("  </file>\n</xliff>\n");
    Ok(xml.into_bytes())
}

fn escape(text: &str, xml: &mut String) -> Result<(), Error> {
    for c in text.chars() {
        match c {
            '&' => xml.push_str("&amp;"),
            '<' => xml.push_str("&lt;"),
            '>' => xml.push_str("&gt;"),
            '"' => xml.push_str("&quot;"),
            '\'' => xml.push_str("&apos;"),
            '\r' => xml.push_str("&#13;"),
            '\n' => xml.push_str("&#10;"),
            '\t' => xml.push_str("&#9;"),
            '\u{20}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}' | '\u{10000}'..='\u{10FFFF}' => {
                xml.push(c);
            }
            _ => {
                return Err(invalid(format!(
                    "cannot represent U+{:04X} as XML text",
                    u32::from(c)
                )));
            }
        }
    }
    Ok(())
}

pub(crate) fn read_xliff(contents: &str) -> Result<Catalog, Error> {
    let document = Document::parse(contents).map_err(|error| invalid(error.to_string()))?;
    let root = document.root_element();
    if !root.has_tag_name((NS, "xliff")) || root.attribute("version") != Some("2.0") {
        return Err(invalid("expected an XLIFF 2.0 document"));
    }
    let source_locale = root
        .attribute("srcLang")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| invalid("missing source language"))?
        .replace('-', "_");
    let target_locale = root
        .attribute("trgLang")
        .map(|value| value.replace('-', "_"));
    let mut rows = Vec::new();
    for unit in root
        .descendants()
        .filter(|unit| unit.has_tag_name((NS, "unit")))
    {
        let id = unit
            .attribute("id")
            .ok_or_else(|| invalid("unit is missing an id"))?;
        let key = unit.attribute("name").unwrap_or(id).into();
        let mut notes = [String::new(), String::new(), String::new()];
        let mut seen = [false; 3];
        for note in unit
            .children()
            .filter(|node| node.has_tag_name((NS, "notes")))
            .flat_map(|node| {
                node.children()
                    .filter(|note| note.has_tag_name((NS, "note")))
            })
        {
            if let Some(index) = NOTES
                .iter()
                .position(|category| note.attribute("category") == Some(*category))
            {
                if seen[index] {
                    return Err(invalid(format!(
                        "unit {id} contains duplicate {} notes",
                        NOTES[index]
                    )));
                }
                seen[index] = true;
                notes[index] = content(note)?;
            }
        }
        let mut source = String::new();
        let mut translation = String::new();
        let mut sections = unit
            .children()
            .filter(|node| {
                node.has_tag_name((NS, "segment")) || node.has_tag_name((NS, "ignorable"))
            })
            .peekable();
        if sections.peek().is_none() {
            return Err(invalid(format!("unit {id} has no source segment")));
        }
        for segment in sections {
            let original = named_child(segment, "source")?
                .ok_or_else(|| invalid(format!("unit {id} has a segment without source text")))?;
            let original = content(original)?;
            let target = named_child(segment, "target")?;
            if target.is_some() && target_locale.is_none() {
                return Err(invalid("a target segment requires a target language"));
            }
            if let Some(target) = target {
                translation.push_str(&content(target)?);
            } else {
                translation.push_str(&original);
            }
            source.push_str(&original);
        }
        let [description, placeholders, metadata] = notes;
        rows.push(Row {
            key,
            source,
            translation,
            description,
            placeholders,
            metadata,
        });
    }
    if rows.is_empty() {
        return Err(invalid("a catalog must contain at least one unit"));
    }
    Ok(Catalog {
        source_locale,
        target_locale,
        rows,
    })
}

fn named_child<'a, 'input>(
    node: Node<'a, 'input>,
    name: &str,
) -> Result<Option<Node<'a, 'input>>, Error> {
    let mut children = node.children().filter(|node| node.has_tag_name((NS, name)));
    let first = children.next();
    if children.next().is_some() {
        return Err(invalid(format!("duplicate {name} element")));
    }
    Ok(first)
}

fn content(node: Node<'_, '_>) -> Result<String, Error> {
    let mut text = String::new();
    for child in node.children() {
        if let Some(contents) = child.text().filter(|_| child.is_text()) {
            text.push_str(contents);
        } else if child.has_tag_name((NS, "ph")) {
            text.push_str(
                child
                    .attribute("equiv")
                    .ok_or_else(|| invalid("inline ph requires equiv text"))?,
            );
        } else if child.has_tag_name((NS, "cp")) {
            let character = child
                .attribute("hex")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .and_then(char::from_u32)
                .ok_or_else(|| invalid("inline cp requires a valid hex code point"))?;
            text.push(character);
        } else if child.is_element() {
            return Err(invalid(format!(
                "unsupported inline element {}",
                child.tag_name().name()
            )));
        }
    }
    Ok(text)
}

fn invalid(message: impl std::fmt::Display) -> Error {
    Error::Failed(format!("XLIFF: {message}"))
}
