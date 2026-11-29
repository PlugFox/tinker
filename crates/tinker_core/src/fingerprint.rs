//! Stable report identities for SARIF and baselines.

use std::collections::HashMap;
use std::path::Path;

use crate::{Access, Ctx, Diagnostic, Location, Position, Span};

/// Computes fingerprints against the original workspace, reading each source file once.
#[derive(Debug)]
pub struct Fingerprints<'a> {
    ctx: &'a Ctx,
    sources: HashMap<String, Option<String>>,
}

impl<'a> Fingerprints<'a> {
    #[must_use]
    pub fn new(ctx: &'a Ctx) -> Self {
        Self {
            ctx,
            sources: HashMap::new(),
        }
    }

    /// Hash the rule, relative path and normalized source snippet.
    ///
    /// Locations without source text use their pointer or node and the diagnostic message.
    pub fn of(&mut self, diagnostic: &Diagnostic) -> String {
        let path = self.ctx.relative(Path::new(diagnostic.location.path()));
        let span = diagnostic
            .location
            .span()
            .filter(|_| !cfg!(mutant = "mutant_fingerprint_without_snippet"));
        let snippet = span.and_then(|span| {
            let source = self.sources.entry(path.clone()).or_insert_with(|| {
                let path = Path::new(&path);
                if path.is_absolute() {
                    return None;
                }
                let resolved = self.ctx.resolve(path, Access::Read).ok()?;
                if !resolved.is_file() {
                    return None;
                }
                String::from_utf8(self.ctx.read(&resolved).ok()?).ok()
            });
            source.as_deref().and_then(|source| snippet(source, span))
        });
        let (kind, fragment) = match &diagnostic.location {
            Location::File { .. } => ("file", ""),
            Location::Pointer { pointer, .. } => ("pointer", pointer.as_str()),
            Location::Node { node, .. } => ("node", node.as_str()),
        };
        let (source, text) = match snippet {
            Some(text) => ("source", text),
            None => ("message", diagnostic.message.as_str()),
        };
        let normalized = text.split_whitespace().collect::<Vec<_>>().join(" ");
        let mut hash = blake3::Hasher::new();
        for field in [
            "tinker-diagnostic-v1",
            &diagnostic.code,
            &path,
            kind,
            fragment,
            source,
            &normalized,
        ] {
            hash.update(&(field.len() as u64).to_le_bytes());
            hash.update(field.as_bytes());
        }
        hash.finalize().to_hex().to_string()
    }
}

fn snippet(source: &str, span: Span) -> Option<&str> {
    let start = offset(source, span.start)?;
    let end = offset(source, span.end)?;
    if start >= end {
        let line = source.get(start..)?.lines().next()?;
        return Some(line);
    }
    source.get(start..end)
}

fn offset(source: &str, position: Position) -> Option<usize> {
    let line_number = position.line.checked_sub(1)?;
    let mut lines = source.split_inclusive('\n');
    let mut start = 0;
    for _ in 0..line_number {
        start += lines.next()?.len();
    }
    let line = lines
        .next()
        .unwrap_or_default()
        .trim_end_matches(['\n', '\r']);
    let column = position.column.checked_sub(1)?;
    let end = line
        .char_indices()
        .map(|(index, _)| index)
        .chain([line.len()])
        .nth(column)?;
    Some(start + end)
}
