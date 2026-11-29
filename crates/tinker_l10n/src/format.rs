//! Format ARB with guarded, semantics-preserving changes.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;
use tinker_core::{
    Applicability, Change, Changes, Command, Ctx, Diagnostic, Effect, Error, Fix, Location, Meta,
    Scope, Severity,
};

use crate::arb::{Bundle, raw_entries};
use crate::write::Output;
use crate::{Project, text};

pub(crate) struct Format;

impl Command for Format {
    type Input = Scope;
    type Output = Output;

    const META: Meta = Meta {
        path: &["flutter", "l10n", "format"],
        summary: "Format Flutter ARB bundles",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter l10n format --dry-run"],
    };

    fn run(&self, ctx: &Ctx, scope: Scope) -> Result<Output, Error> {
        let paths = if scope.paths.is_empty() {
            let directory = Project::load(ctx)?.arb_dir;
            if !ctx.root().join(&directory).is_dir() {
                return Ok(Output::default());
            }
            vec![directory]
        } else {
            scope.paths
        };
        let mut changes = Vec::new();
        for path in ctx.walk(&paths, &["arb"])? {
            ctx.execution().check()?;
            let source = text(ctx, &path)?;
            Bundle::parse(&source).map_err(|error| invalid(ctx, &path, error))?;
            if let Some(change) = change(ctx, path, source)? {
                changes.push(change);
            }
        }
        Ok(Output::new(changes))
    }
}

pub(crate) fn diagnostic(
    ctx: &Ctx,
    path: &Path,
    source: String,
) -> Result<Option<Diagnostic>, Error> {
    let Some(change) = change(ctx, path.to_owned(), source)? else {
        return Ok(None);
    };
    Ok(Some(Diagnostic {
        location: Location::File {
            path: ctx.relative(path),
            span: None,
        },
        severity: Severity::Info,
        code: "l10n/format".into(),
        message: "ARB keys, indentation or metadata placement can be normalized".into(),
        fix: Some(Fix {
            applicability: Applicability::Safe,
            changes: Changes(vec![change]),
        }),
        provenance: None,
    }))
}

fn change(ctx: &Ctx, path: PathBuf, source: String) -> Result<Option<Change>, Error> {
    // Mutant (`mutant_l10n_format_ignored`): leave existing ARB layout unchanged.
    if cfg!(mutant = "mutant_l10n_format_ignored") {
        return Ok(None);
    }
    let raw = raw_entries(&source).map_err(|error| invalid(ctx, &path, error))?;
    let formatted = print(&raw, |value, out| indent_value(value.get(), out));
    Ok((source != formatted).then(|| Change::ReplaceIfUnchanged {
        path,
        bytes: formatted.into_bytes(),
        expected: source.into_bytes().into(),
    }))
}

pub(crate) fn generated(bundle: &Bundle) -> Vec<u8> {
    print(&bundle.entries, |value: &Value, out| {
        let raw = serde_json::to_string(value).expect("JSON value is serializable");
        indent_value(&raw, out);
    })
    .into_bytes()
}

fn print<T>(entries: &BTreeMap<String, T>, value: impl Fn(&T, &mut String)) -> String {
    let mut output = String::from("{");
    let mut first = true;
    let mut entry = |key: &str, data: &T| {
        if !first {
            output.push(',');
        }
        first = false;
        newline(&mut output, 1);
        output.push_str(&serde_json::to_string(key).expect("string is serializable"));
        output.push_str(": ");
        value(data, &mut output);
    };
    for (key, data) in entries.iter().filter(|(key, _)| key.starts_with("@@")) {
        entry(key, data);
    }
    for (key, data) in entries.iter().filter(|(key, _)| !key.starts_with('@')) {
        entry(key, data);
        let metadata = format!("@{key}");
        if let Some(value) = entries.get(&metadata) {
            entry(&metadata, value);
        }
    }
    for (key, data) in entries.iter().filter(|(key, _)| {
        key.strip_prefix('@')
            .is_some_and(|suffix| !suffix.starts_with('@') && !entries.contains_key(suffix))
    }) {
        entry(key, data);
    }
    if !first {
        output.push('\n');
    }
    output.push_str("}\n");
    output
}

// The parser has already validated the value. Reflow JSON tokens without decoding
// them so the formatter retains numeric precision and the spelling of escapes.
fn indent_value(raw: &str, output: &mut String) {
    let mut chars = raw.chars();
    let mut depth = 1;
    let mut previous = '\0';
    while let Some(c) = chars.next() {
        if matches!(c, ' ' | '\n' | '\r' | '\t') {
            continue;
        }
        let after_open = matches!(previous, '{' | '[');
        let closing = matches!(c, '}' | ']');
        if after_open && !closing {
            newline(output, depth);
        }
        match c {
            '"' => {
                output.push(c);
                while let Some(character) = chars.next() {
                    output.push(character);
                    if character == '\\' {
                        output.push(chars.next().expect("valid JSON escape"));
                    } else if character == '"' {
                        break;
                    }
                }
            }
            '{' | '[' => {
                output.push(c);
                depth += 1;
            }
            '}' | ']' => {
                depth -= 1;
                if !after_open {
                    newline(output, depth);
                }
                output.push(c);
            }
            ',' => {
                output.push(c);
                newline(output, depth);
            }
            ':' => output.push_str(": "),
            _ => output.push(c),
        }
        previous = c;
    }
}

fn newline(output: &mut String, depth: usize) {
    output.push('\n');
    output.extend(std::iter::repeat_n(' ', depth * 2));
}

fn invalid(ctx: &Ctx, path: &Path, error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("{}: {error}", ctx.relative(path)))
}
