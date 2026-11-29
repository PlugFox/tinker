//! ARB resource values and their metadata.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::marker::PhantomData;

use serde::de::{self, MapAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::value::RawValue;
use serde_json::{Map, Value};

#[derive(Debug)]
pub(crate) struct Bundle {
    pub(crate) entries: BTreeMap<String, Value>,
}

fn unique_entries<'de, D: Deserializer<'de>, T: Deserialize<'de>>(
    deserializer: D,
) -> Result<BTreeMap<String, T>, D::Error> {
    struct Entries<T>(PhantomData<T>);
    impl<'de, T: Deserialize<'de>> Visitor<'de> for Entries<T> {
        type Value = BTreeMap<String, T>;
        fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            f.write_str("an ARB object")
        }
        fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
            let mut entries = BTreeMap::new();
            while let Some((key, value)) = map.next_entry::<String, T>()? {
                if entries.insert(key.clone(), value).is_some() {
                    return Err(de::Error::custom(format!("duplicate ARB key `{key}`")));
                }
            }
            Ok(entries)
        }
    }
    deserializer.deserialize_map(Entries(PhantomData))
}

pub(crate) fn raw_entries(text: &str) -> Result<BTreeMap<String, &RawValue>, serde_json::Error> {
    let mut input = serde_json::Deserializer::from_str(text);
    let entries = unique_entries(&mut input)?;
    input.end()?;
    Ok(entries)
}

impl Bundle {
    pub(crate) fn parse(text: &str) -> Result<Self, String> {
        let mut input = serde_json::Deserializer::from_str(text);
        let entries: BTreeMap<String, Value> =
            unique_entries(&mut input).map_err(|error| error.to_string())?;
        input.end().map_err(|error| error.to_string())?;
        for (key, value) in &entries {
            if key.starts_with("@@") {
                continue;
            }
            if key.starts_with('@') {
                let data = value
                    .as_object()
                    .ok_or_else(|| format!("`{key}` must be an object"))?;
                if let Some(placeholders) = data.get("placeholders")
                    && !placeholders
                        .as_object()
                        .is_some_and(|entries| entries.values().all(Value::is_object))
                {
                    return Err(format!("`{key}.placeholders` must map names to objects"));
                }
            } else if !value.is_string() {
                return Err(format!("message `{key}` must be a string"));
            }
        }
        Ok(Self { entries })
    }

    pub(crate) fn messages(&self) -> impl Iterator<Item = (&str, &str)> {
        self.entries
            .iter()
            .filter(|(key, _)| !key.starts_with('@'))
            .filter_map(|(key, value)| value.as_str().map(|text| (key.as_str(), text)))
    }

    pub(crate) fn metadata(&self, key: &str) -> Option<&Map<String, Value>> {
        self.entries.get(&format!("@{key}"))?.as_object()
    }

    pub(crate) fn placeholders(&self, key: &str) -> Option<&Map<String, Value>> {
        self.metadata(key)?.get("placeholders")?.as_object()
    }

    pub(crate) fn names(&self, key: &str) -> BTreeSet<&str> {
        self.placeholders(key)
            .into_iter()
            .flat_map(|items| items.keys().map(String::as_str))
            .collect()
    }
}
