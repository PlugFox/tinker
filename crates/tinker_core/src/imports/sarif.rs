//! SARIF 2.1.0 adapter. Resolve the common location and rule references within each run.

use std::borrow::Cow;
use std::sync::LazyLock;

use fluent_uri::{Uri, UriRef};
use regex::{Captures, Regex};
use serde_json::Value;

use super::{Sources, finding, number, parse_json, position};
use crate::{Diagnostic, Location, Position, Severity, Span};

pub(super) fn parse(sources: &mut Sources<'_>, text: &str) -> Result<Vec<Diagnostic>, String> {
    let data = parse_json(text)?;
    if data["version"] != "2.1.0" {
        return Err("expected SARIF 2.1.0".into());
    }
    let runs = data["runs"]
        .as_array()
        .ok_or("expected a SARIF runs array")?;
    let mut diagnostics = Vec::new();
    for run in runs {
        for result in array(&run["results"]) {
            if matches!(result["kind"].as_str(), Some("pass" | "notApplicable")) {
                continue;
            }
            diagnostics.push(diagnostic(sources, run, result)?);
        }
    }
    Ok(diagnostics)
}

fn array(value: &Value) -> &[Value] {
    value.as_array().map_or_default(Vec::as_slice)
}

fn diagnostic(
    sources: &mut Sources<'_>,
    run: &Value,
    result: &Value,
) -> Result<Diagnostic, String> {
    let driver = &run["tool"]["driver"];
    let reference = &result["rule"];
    let component = &reference["toolComponent"];
    let tool = number(&component["index"])
        .and_then(|index| run["tool"]["extensions"].get(index))
        .or_else(|| {
            let name = component["name"].as_str()?;
            array(&run["tool"]["extensions"])
                .iter()
                .find(|extension| extension["name"] == name)
        })
        .unwrap_or(driver);
    let explicit_id = result["ruleId"]
        .as_str()
        .or_else(|| reference["id"].as_str());
    let rule = number(&result["ruleIndex"])
        .or_else(|| number(&reference["index"]))
        .and_then(|index| tool["rules"].get(index))
        .or_else(|| {
            let id = explicit_id?;
            array(&tool["rules"]).iter().find(|rule| rule["id"] == id)
        })
        .unwrap_or(&Value::Null);
    let rule_id = explicit_id
        .or_else(|| rule["id"].as_str())
        .unwrap_or("result");
    let tool_name = tool["name"]
        .as_str()
        .or_else(|| driver["name"].as_str())
        .unwrap_or("unknown");
    let code = if tool_name == "tinker" {
        rule_id.into()
    } else {
        format!("sarif/{tool_name}/{rule_id}")
    };
    let severity = match (
        result["kind"].as_str(),
        result["level"]
            .as_str()
            .or_else(|| rule["defaultConfiguration"]["level"].as_str()),
    ) {
        (Some("informational"), _) | (_, Some("none" | "note")) => Severity::Info,
        (_, Some("error")) => Severity::Error,
        _ => Severity::Warning,
    };

    let location = &result["locations"][0];
    let physical = &location["physicalLocation"];
    let path = artifact_path(run, &physical["artifactLocation"])
        .map_or_else(|| ".".into(), |path| sources.path(&path));
    let span = region(
        sources,
        run,
        &path,
        &physical["region"],
        &physical["contextRegion"],
    );
    let message = message(tool, rule, &result["message"])?;
    let mut diagnostic = finding(path.clone(), span, severity, code, message);
    if let Some(pointer) = location["properties"]["tinkerJsonPointer"].as_str() {
        diagnostic.location = Location::Pointer {
            path,
            pointer: pointer.into(),
        };
    } else if let Some(node) = location["properties"]["tinkerNode"].as_str() {
        diagnostic.location = Location::Node {
            path,
            node: node.into(),
        };
    }
    diagnostic.provenance = rule["helpUri"].as_str().map(String::from);
    Ok(diagnostic)
}

fn message(tool: &Value, rule: &Value, message: &Value) -> Result<String, String> {
    static PLACEHOLDER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"\{\{|\}\}|\{([0-9]+)\}").expect("valid SARIF template syntax")
    });
    if let Some(text) = message["text"]
        .as_str()
        .or_else(|| message["markdown"].as_str())
    {
        return Ok(text.into());
    }
    let id = message["id"]
        .as_str()
        .ok_or("SARIF result has no message")?;
    let template = rule["messageStrings"][id]["text"]
        .as_str()
        .or_else(|| tool["globalMessageStrings"][id]["text"].as_str())
        .ok_or_else(|| format!("unknown SARIF message id {id:?}"))?;
    Ok(PLACEHOLDER
        .replace_all(template, |capture: &Captures<'_>| match &capture[0] {
            "{{" => "{".to_owned(),
            "}}" => "}".to_owned(),
            full => capture[1]
                .parse::<usize>()
                .ok()
                .and_then(|index| message["arguments"][index].as_str())
                .unwrap_or(full)
                .to_owned(),
        })
        .into_owned())
}

fn artifact_path(run: &Value, artifact: &Value) -> Option<String> {
    let indexed = if cfg!(mutant = "mutant_sarif_loses_artifact_index") {
        &Value::Null
    } else {
        number(&artifact["index"])
            .map_or(&Value::Null, |index| &run["artifacts"][index]["location"])
    };
    let reference = artifact["uri"]
        .as_str()
        .or_else(|| indexed["uri"].as_str())?;
    let uri = UriRef::parse(reference).ok()?;
    let base = artifact["uriBaseId"]
        .as_str()
        .or_else(|| indexed["uriBaseId"].as_str());
    if let Some(base) = base.and_then(|base| uri_base(run, base, 0)) {
        let resolved = uri.resolve_against(&base).ok()?;
        return file_uri(&Uri::parse(resolved.as_str()).ok()?);
    }
    if let Ok(absolute) = Uri::parse(reference) {
        return file_uri(&absolute);
    }
    uri.path().decode().to_string().ok().map(Cow::into_owned)
}

fn uri_base(run: &Value, id: &str, depth: usize) -> Option<Uri<String>> {
    if depth == 32 {
        return None;
    }
    let entry = &run["originalUriBaseIds"][id];
    let uri = entry["uri"].as_str()?;
    if let Ok(absolute) = Uri::parse(uri.to_owned()) {
        return Some(absolute);
    }
    let parent = uri_base(run, entry["uriBaseId"].as_str()?, depth + 1)?;
    UriRef::parse(uri).ok()?.resolve_against(&parent).ok()
}

fn file_uri(uri: &Uri<&str>) -> Option<String> {
    if !uri.scheme().as_str().eq_ignore_ascii_case("file") {
        return None;
    }
    let path = uri.path().decode().to_string().ok()?;
    let host = uri.authority().map_or("", |authority| authority.host());
    if !host.is_empty() && !host.eq_ignore_ascii_case("localhost") {
        return cfg!(windows).then(|| format!("//{host}{path}"));
    }
    if cfg!(windows) && matches!(path.as_bytes(), [b'/', b'A'..=b'Z' | b'a'..=b'z', b':', ..]) {
        return Some(path[1..].into());
    }
    Some(path.into_owned())
}

fn region(
    sources: &mut Sources<'_>,
    run: &Value,
    path: &str,
    region: &Value,
    context: &Value,
) -> Option<Span> {
    let unicode = run["columnKind"] == "unicodeCodePoints";
    if let Some(line) = number(&region["startLine"]) {
        let start = position(line, number(&region["startColumn"]).unwrap_or(1));
        let end_line = number(&region["endLine"]).unwrap_or(line);
        let end = position(
            end_line,
            number(&region["endColumn"]).unwrap_or(if line == end_line { start.column } else { 1 }),
        )
        .max(start);
        return Some(if unicode {
            Span { start, end }
        } else {
            Span {
                start: sources.utf16(path, start),
                end: sources.utf16(path, end),
            }
        });
    }
    let source = sources.source(path);
    let offsets = source.and_then(|source| {
        let (offset, length, chars) = if let Some(offset) = number(&region["charOffset"]) {
            (offset, number(&region["charLength"]).unwrap_or(0), true)
        } else {
            (
                number(&region["byteOffset"])?,
                number(&region["byteLength"]).unwrap_or(0),
                false,
            )
        };
        let at = |index| {
            if chars {
                char_to_byte(source, index, unicode)
            } else {
                Some(index)
            }
            .and_then(|byte| byte_position(source, byte))
        };
        Some(Span {
            start: at(offset)?,
            end: at(offset.checked_add(length)?)?,
        })
    });
    offsets.or_else(|| {
        let start = position(number(&context["startLine"])?, 1);
        Some(Span { start, end: start })
    })
}

fn char_to_byte(source: &str, offset: usize, unicode: bool) -> Option<usize> {
    let mut units = 0;
    for (byte, character) in source.char_indices() {
        if units == offset {
            return Some(byte);
        }
        units += if unicode { 1 } else { character.len_utf16() };
    }
    (units == offset).then_some(source.len())
}

fn byte_position(source: &str, offset: usize) -> Option<Position> {
    let prefix = source.get(..offset)?;
    Some(Position {
        line: prefix.bytes().filter(|&byte| byte == b'\n').count() + 1,
        column: prefix.rsplit('\n').next()?.chars().count() + 1,
    })
}
