//! Tool schemas derived from the registry's JSON Schemas.

use serde_json::{Map, Value, json};

pub(crate) const APPLY: &str = "apply";

pub(crate) fn input_schema(schema: Value, writes: bool) -> Result<Map<String, Value>, String> {
    let Value::Object(mut schema) = inline(schema)? else {
        return Err("input schema must be an object".into());
    };
    if schema.get("type").and_then(Value::as_str) != Some("object") {
        return Err("input schema must have object type".into());
    }
    if writes {
        let properties = schema
            .entry("properties")
            .or_insert_with(|| Value::Object(Map::new()))
            .as_object_mut()
            .ok_or("input schema properties must be an object")?;
        if properties.contains_key(APPLY) {
            return Err(format!("writing tools reserve the input field {APPLY:?}"));
        }
        properties.insert(
            APPLY.into(),
            json!({
                "type": "boolean",
                "default": false,
                "description": "Apply the proposed file changes"
            }),
        );
    }
    Ok(schema)
}

pub(crate) fn output_schema(schema: Value) -> Result<(Map<String, Value>, bool), String> {
    let mut schema = inline(schema)?;
    if schema.get("type").and_then(Value::as_str) == Some("object")
        && let Value::Object(object) = schema
    {
        return Ok((object, false));
    }

    // Older MCP clients require an object for structured results.
    let dialect = schema
        .as_object_mut()
        .and_then(|object| object.remove("$schema"));
    let mut envelope = Map::new();
    if let Some(dialect) = dialect {
        envelope.insert("$schema".into(), dialect);
    }
    envelope.insert("type".into(), json!("object"));
    envelope.insert("properties".into(), json!({"result": schema}));
    envelope.insert("required".into(), json!(["result"]));
    envelope.insert("additionalProperties".into(), json!(false));
    Ok((envelope, true))
}

fn inline(schema: Value) -> Result<Value, String> {
    // Mutant (`mutant_mcp_schema_refs_kept`): advertise the original references.
    if cfg!(mutant = "mutant_mcp_schema_refs_kept") {
        return Ok(schema);
    }
    let mut inliner = Inliner {
        root: &schema,
        active: Vec::new(),
        remaining: 16_384,
    };
    inliner.expand(&schema, 0)
}

struct Inliner<'a> {
    root: &'a Value,
    active: Vec<String>,
    remaining: usize,
}

impl Inliner<'_> {
    fn expand(&mut self, schema: &Value, depth: usize) -> Result<Value, String> {
        if depth > 64 || self.remaining == 0 {
            return Err("inlined schema is too large".into());
        }
        self.remaining -= 1;
        let Value::Object(object) = schema else {
            return if schema.is_boolean() {
                Ok(schema.clone())
            } else {
                Err("expected a JSON Schema object or boolean".into())
            };
        };

        let mut expanded = Map::new();
        for (keyword, value) in object {
            let value = match keyword.as_str() {
                "$defs" | "$ref" => continue,
                "properties" | "patternProperties" | "dependentSchemas" => {
                    let properties = value
                        .as_object()
                        .ok_or_else(|| format!("{keyword} must be an object"))?;
                    let expanded = properties
                        .iter()
                        .map(|(name, schema)| {
                            self.expand(schema, depth + 1)
                                .map(|schema| (name.clone(), schema))
                        })
                        .collect::<Result<_, _>>()?;
                    Value::Object(expanded)
                }
                "allOf" | "anyOf" | "oneOf" | "prefixItems" => {
                    let schemas = value
                        .as_array()
                        .ok_or_else(|| format!("{keyword} must be an array"))?;
                    Value::Array(
                        schemas
                            .iter()
                            .map(|schema| self.expand(schema, depth + 1))
                            .collect::<Result<_, _>>()?,
                    )
                }
                "additionalProperties"
                | "unevaluatedProperties"
                | "propertyNames"
                | "items"
                | "contains"
                | "unevaluatedItems"
                | "not"
                | "if"
                | "then"
                | "else"
                | "contentSchema" => self.expand(value, depth + 1)?,
                _ => value.clone(),
            };
            expanded.insert(keyword.clone(), value);
        }

        if let Some(reference) = object.get("$ref") {
            let reference = reference.as_str().ok_or("$ref must be a string")?;
            let target = self.reference(reference, depth + 1)?;
            if expanded.is_empty() {
                return Ok(target);
            }
            if depth == 0 && target.get("type").and_then(Value::as_str) == Some("object") {
                expanded.entry("type").or_insert_with(|| json!("object"));
            }
            // A reference and its sibling keywords all apply in JSON Schema 2020-12.
            let conjunction = expanded
                .entry("allOf")
                .or_insert_with(|| Value::Array(Vec::new()))
                .as_array_mut()
                .ok_or("allOf must be an array")?;
            conjunction.insert(0, target);
        }
        Ok(Value::Object(expanded))
    }

    fn reference(&mut self, reference: &str, depth: usize) -> Result<Value, String> {
        let pointer = reference
            .strip_prefix('#')
            .and_then(decode_fragment)
            .filter(|pointer| pointer.starts_with("/$defs/"))
            .ok_or_else(|| format!("unsupported schema reference {reference:?}"))?;
        if self.active.contains(&pointer) {
            return Err(format!("recursive schema reference {reference:?}"));
        }
        let root = self.root;
        let target = root
            .pointer(&pointer)
            .ok_or_else(|| format!("missing schema reference {reference:?}"))?;
        self.active.push(pointer);
        let expanded = self.expand(target, depth);
        self.active.pop();
        expanded
    }
}

fn decode_fragment(fragment: &str) -> Option<String> {
    let mut bytes = fragment.bytes();
    let mut decoded = Vec::with_capacity(fragment.len());
    while let Some(byte) = bytes.next() {
        decoded.push(if byte == b'%' {
            let high = char::from(bytes.next()?).to_digit(16)?;
            let low = char::from(bytes.next()?).to_digit(16)?;
            u8::try_from((high << 4) | low).ok()?
        } else {
            byte
        });
    }
    String::from_utf8(decoded).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_references_preserve_siblings_and_ignore_literal_values() {
        let source = json!({
            "type": "object",
            "properties": {
                "entry": {"$ref": "#/$defs/sub~1schema%20name", "description": "Entry"},
                "literal": {"const": {"$ref": "#/$defs/literal"}}
            },
            "$defs": {
                "sub/schema name": {"type": "string", "minLength": 2}
            }
        });
        assert_eq!(
            Value::Object(input_schema(source, false).unwrap()),
            json!({
                "type": "object",
                "properties": {
                    "entry": {"description": "Entry", "allOf": [{"type": "string", "minLength": 2}]},
                    "literal": {"const": {"$ref": "#/$defs/literal"}}
                }
            }),
        );
    }

    #[test]
    fn a_recursive_or_external_reference_fails_with_its_name() {
        for reference in [
            "#/$defs/item",
            "#/$defs/missing",
            "https://example.com/schema",
        ] {
            let source = json!({
                "type": "object",
                "properties": {"entry": {"$ref": reference}},
                "$defs": {"item": {"items": {"$ref": "#/$defs/item"}}}
            });
            assert!(input_schema(source, false).unwrap_err().contains(reference));
        }
    }
}
