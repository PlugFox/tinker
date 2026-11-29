//! Lossless message and metadata exchange with spreadsheets and CAT tools.

mod xliff;

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};
use tinker_core::Error;

use crate::arb::Bundle;
use crate::icu::{self, Syntax};

#[derive(Debug)]
pub(crate) struct Catalog {
    pub(crate) source_locale: String,
    pub(crate) target_locale: Option<String>,
    pub(crate) rows: Vec<Row>,
}

#[derive(Debug)]
pub(crate) struct Row {
    pub(crate) key: String,
    pub(crate) source: String,
    pub(crate) translation: String,
    description: String,
    placeholders: String,
    metadata: String,
}

impl Row {
    fn new(key: &str, source: &str, metadata: Option<&Map<String, Value>>) -> Self {
        Self {
            key: key.into(),
            source: source.into(),
            translation: source.into(),
            description: metadata
                .and_then(|data| data.get("description"))
                .and_then(Value::as_str)
                .unwrap_or_default()
                .into(),
            placeholders: metadata
                .and_then(|data| data.get("placeholders"))
                .map_or_else(String::new, Value::to_string),
            metadata: metadata.map_or_else(String::new, |data| {
                serde_json::to_string(data).expect("JSON metadata is serializable")
            }),
        }
    }

    fn metadata(&self) -> Result<Option<Map<String, Value>>, Error> {
        if self.description.is_empty() && self.placeholders.is_empty() && self.metadata.is_empty() {
            return Ok(None);
        }
        let parse = |field, error: serde_json::Error| {
            invalid(format!("{}: invalid {field}: {error}", self.key))
        };
        let mut metadata: Map<String, Value> = if self.metadata.is_empty() {
            Map::new()
        } else {
            serde_json::from_str(&self.metadata).map_err(|error| parse("metadata", error))?
        };
        if !self.description.is_empty() {
            metadata.insert(
                "description".into(),
                Value::String(self.description.clone()),
            );
        }
        if !self.placeholders.is_empty() {
            let placeholders = serde_json::from_str(&self.placeholders)
                .map_err(|error| parse("placeholders", error))?;
            metadata.insert("placeholders".into(), placeholders);
        }
        if let Some(placeholders) = metadata.get("placeholders")
            && !placeholders
                .as_object()
                .is_some_and(|list| list.values().all(Value::is_object))
        {
            return Err(invalid(format!(
                "{}: placeholders must map names to objects",
                self.key
            )));
        }
        Ok(Some(metadata))
    }
}

pub(crate) fn export(
    bundle: &Bundle,
    source_locale: String,
    target_locale: Option<String>,
) -> Catalog {
    let rows = bundle
        .messages()
        .map(|(key, source)| {
            // Mutant (`mutant_l10n_export_metadata_dropped`): only send message text.
            let metadata = if cfg!(mutant = "mutant_l10n_export_metadata_dropped") {
                None
            } else {
                bundle.metadata(key)
            };
            Row::new(key, source, metadata)
        })
        .collect();
    Catalog {
        source_locale,
        target_locale,
        rows,
    }
}

pub(crate) fn import(
    catalog: &Catalog,
    locale: String,
    syntax: Syntax,
    template: Option<&Bundle>,
) -> Result<Bundle, Error> {
    let mut entries = BTreeMap::new();
    if let Some(template) = template {
        entries.extend(
            template
                .entries
                .iter()
                .filter(|(key, _)| key.starts_with("@@"))
                .map(|(key, value)| (key.clone(), value.clone())),
        );
    }
    entries.insert("@@locale".into(), Value::String(locale));
    let mut keys = BTreeSet::new();
    for row in &catalog.rows {
        let key = &row.key;
        if key.is_empty() || key.starts_with('@') || !keys.insert(key.as_str()) {
            return Err(invalid(format!(
                "invalid or duplicate localization key `{key}`"
            )));
        }
        let source_meta = template.and_then(|bundle| bundle.metadata(key));
        let mut metadata = row.metadata()?;
        if let Some(template) = template
            && template.entries.get(key).and_then(Value::as_str) != Some(row.source.as_str())
        {
            return Err(invalid(format!(
                "`{key}`: source message differs from the ARB template"
            )));
        }
        if let Some(source_meta) = source_meta {
            let metadata = metadata.get_or_insert_with(Map::new);
            for (name, value) in source_meta {
                if name == "placeholders"
                    && metadata.get(name).is_some_and(|actual| actual != value)
                {
                    return Err(invalid(format!(
                        "`{key}`: placeholder metadata differs from the ARB template"
                    )));
                }
                metadata
                    .entry(name.clone())
                    .or_insert_with(|| value.clone());
            }
        }
        let declared = metadata
            .as_ref()
            .and_then(|data| data.get("placeholders"))
            .and_then(Value::as_object);
        let known: BTreeSet<_> = declared
            .into_iter()
            .flat_map(|items| items.keys().map(String::as_str))
            .collect();
        let parse = |message, field| {
            icu::parse(message, syntax, &known, |_| {})
                .map_err(|error| invalid(format!("`{key}`: invalid {field} ICU message: {error}")))
        };
        let source = parse(row.source.as_str(), "source")?;
        let target = parse(row.translation.as_str(), "translated")?;
        // Mutant (`mutant_l10n_import_placeholders_unchecked`): accept incompatible translations.
        if !cfg!(mutant = "mutant_l10n_import_placeholders_unchecked")
            && (crate::check::different_arguments(&source, &target)
                || declared.is_some() && known != source.keys().copied().collect())
        {
            return Err(invalid(format!(
                "`{key}`: placeholders differ from the source or metadata"
            )));
        }
        entries.insert(key.clone(), Value::String(row.translation.clone()));
        if let Some(metadata) = metadata {
            entries.insert(format!("@{key}"), Value::Object(metadata));
        }
    }
    if let Some(template) = template
        && let Some((missing, _)) = template.messages().find(|(key, _)| !keys.contains(key))
    {
        return Err(invalid(format!(
            "translation catalog is missing `{missing}`"
        )));
    }
    Ok(Bundle { entries })
}

const CSV_FIELDS: [&str; 8] = [
    "key",
    "source",
    "translation",
    "description",
    "placeholders",
    "metadata",
    "source_locale",
    "target_locale",
];

pub(crate) fn write_csv(catalog: &Catalog) -> Result<Vec<u8>, Error> {
    let mut writer = csv::Writer::from_writer(Vec::new());
    writer.write_record(CSV_FIELDS).map_err(csv_error)?;
    for row in &catalog.rows {
        writer
            .write_record([
                &row.key,
                &row.source,
                &row.translation,
                &row.description,
                &row.placeholders,
                &row.metadata,
                &catalog.source_locale,
                catalog.target_locale.as_deref().unwrap_or_default(),
            ])
            .map_err(csv_error)?;
    }
    writer.into_inner().map_err(csv_error)
}

pub(crate) fn read_csv(contents: &str) -> Result<Catalog, Error> {
    let mut reader = csv::Reader::from_reader(contents.as_bytes());
    let headers = reader.headers().map_err(csv_error)?;
    if !["key", "source", "translation"]
        .iter()
        .all(|name| headers.iter().any(|field| field == *name))
    {
        return Err(invalid("CSV: expected key, source and translation columns"));
    }
    if headers.iter().collect::<BTreeSet<_>>().len() != headers.len() {
        return Err(invalid("CSV: duplicate column name"));
    }
    let columns = CSV_FIELDS.map(|name| headers.iter().position(|title| title == name));
    let mut rows = Vec::new();
    let mut source = None;
    let mut target = None;
    for record in reader.records() {
        let record = record.map_err(csv_error)?;
        let [
            key,
            original,
            translation,
            description,
            placeholders,
            metadata,
            source_locale,
            target_locale,
        ] = columns.map(|index| {
            index
                .and_then(|index| record.get(index))
                .unwrap_or_default()
                .to_owned()
        });
        merge_locale(&mut source, source_locale)?;
        merge_locale(&mut target, target_locale)?;
        rows.push(Row {
            key,
            source: original,
            translation,
            description,
            placeholders,
            metadata,
        });
    }
    Ok(Catalog {
        source_locale: source.unwrap_or_default(),
        target_locale: target,
        rows,
    })
}

fn merge_locale(locale: &mut Option<String>, value: String) -> Result<(), Error> {
    if !value.is_empty() {
        if locale.as_ref().is_some_and(|locale| *locale != value) {
            return Err(invalid("CSV: conflicting locale values"));
        }
        *locale = Some(value);
    }
    Ok(())
}

fn csv_error(error: impl std::fmt::Display) -> Error {
    invalid(format!("CSV: {error}"))
}

fn invalid(message: impl Into<String>) -> Error {
    Error::Failed(message.into())
}

pub(crate) use xliff::{read_xliff, write_xliff};
