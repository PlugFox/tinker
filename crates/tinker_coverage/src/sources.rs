//! Normalize paths from any runner and account for uncovered Dart source files.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use globset::{GlobBuilder, GlobMatcher};
use schemars::JsonSchema;
use serde::Deserialize;
use tinker_core::{Access, Ctx, Error};
use tinker_syntax::tree_sitter::Node;

use crate::Lines;

#[derive(Clone, Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    /// Prefix used by a test runner for source paths.
    pub from: String,
    /// Replacement prefix, relative to the workspace.
    pub to: String,
}

pub(crate) struct SourcePaths {
    mappings: Vec<Mapping>,
    excluded: Vec<GlobMatcher>,
}

impl SourcePaths {
    pub(crate) fn new(
        ctx: &Ctx,
        mut mappings: Vec<Mapping>,
        ignore_globs: &[String],
    ) -> Result<Self, Error> {
        for mapping in &mut mappings {
            portable(&mapping.from)
                .trim_end_matches('/')
                .clone_into(&mut mapping.from);
            if mapping.from.is_empty() || relative(&portable(&mapping.to)).is_none() {
                return Err(Error::Usage("coverage mappings require a source prefix and a workspace-relative destination".into()));
            }
        }
        for path in [
            ctx.root().to_owned(),
            ctx.resolve(Path::new("."), Access::Read)?,
        ] {
            mappings.push(Mapping {
                from: portable(&path.to_string_lossy()),
                to: String::new(),
            });
        }
        mappings.sort_by_key(|mapping| std::cmp::Reverse(mapping.from.len()));
        let excluded = ignore_globs
            .iter()
            .map(|pattern| glob(pattern))
            .collect::<Result<_, _>>()?;
        Ok(Self { mappings, excluded })
    }

    pub(crate) fn normalize(&self, path: &str) -> Option<String> {
        let path = portable(path);
        // Mutant (`mutant_coverage_ignores_path_mappings`): ignore build-runner prefixes.
        if !cfg!(mutant = "mutant_coverage_ignores_path_mappings") {
            for mapping in &self.mappings {
                if let Some(suffix) = relative_suffix(&path, &mapping.from) {
                    return relative(
                        format!("{}/{suffix}", portable(&mapping.to)).trim_start_matches('/'),
                    )
                    .filter(|path| !path.is_empty());
                }
            }
        }
        relative(&path).filter(|path| !path.is_empty())
    }

    pub(crate) fn resolve_report_path(
        &self,
        ctx: &Ctx,
        path: &str,
        roots: &[String],
    ) -> Option<String> {
        let direct = self.normalize(path);
        if absolute(&portable(path))
            || direct
                .as_ref()
                .is_some_and(|path| ctx.root().join(path).is_file())
        {
            return direct;
        }
        roots
            .iter()
            .filter_map(|root| self.normalize(&format!("{root}/{path}")))
            .find(|path| ctx.root().join(path).is_file())
            .or(direct)
    }

    pub(crate) fn includes(&self, path: &str) -> bool {
        // Mutant (`mutant_coverage_includes_generated`): count generated paths.
        (cfg!(mutant = "mutant_coverage_includes_generated") || !generated(path))
            && !self.excluded.iter().any(|glob| glob.is_match(path))
    }
}

fn portable(path: &str) -> String {
    path.replace('\\', "/")
}

fn relative_suffix<'a>(path: &'a str, prefix: &str) -> Option<&'a str> {
    if path == prefix {
        return Some("");
    }
    path.strip_prefix(prefix)?.strip_prefix('/')
}

fn absolute(path: &str) -> bool {
    path.starts_with('/') || path.as_bytes().get(1) == Some(&b':') || path.contains("://")
}

fn relative(path: &str) -> Option<String> {
    if absolute(path) || path.contains('\0') {
        return None;
    }
    let mut parts = Vec::new();
    for part in path.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            normal => parts.push(normal),
        }
    }
    Some(parts.join("/"))
}

fn generated(path: &str) -> bool {
    let file = path.rsplit('/').next().unwrap_or(path);
    [".g.dart", ".freezed.dart", ".gr.dart", ".gen.dart"]
        .iter()
        .any(|suffix| file.ends_with(suffix))
        || file.contains(".generated.")
        || path.starts_with("target/")
        || path.starts_with("build/")
        || path
            .split('/')
            .any(|segment| matches!(segment, ".dart_tool" | "node_modules"))
}

pub(crate) fn glob(pattern: &str) -> Result<GlobMatcher, Error> {
    GlobBuilder::new(pattern)
        .literal_separator(true)
        .build()
        .map(|glob| glob.compile_matcher())
        .map_err(|error| Error::Usage(format!("invalid coverage glob {pattern:?}: {error}")))
}

pub(crate) fn dart_files(ctx: &Ctx, roots: &[PathBuf]) -> Result<Vec<PathBuf>, Error> {
    if !roots.is_empty() {
        return ctx.walk(roots, &["dart"]);
    }
    if ctx.root().join("pubspec.yaml").is_file() && ctx.root().join("lib").is_dir() {
        return ctx.walk(&["lib".into()], &["dart"]);
    }
    Ok(Vec::new())
}

pub(crate) fn missed_dart_lines(ctx: &Ctx, path: &Path) -> Result<Lines, Error> {
    let bytes = ctx.read(path)?;
    let source = std::str::from_utf8(&bytes)
        .map_err(|error| Error::Failed(format!("{}: {error}", path.display())))?;
    let tree = tinker_syntax::parse_dart(source)
        .map_err(|error| Error::Failed(format!("{}: {error}", path.display())))?;
    let mut coverable = BTreeSet::new();
    let root = tree.root_node();
    let mut cursor = root.walk();
    loop {
        if let Some(position) = statement_line(cursor.node()) {
            let number = u32::try_from(position + 1).map_err(|_| {
                Error::Failed(format!(
                    "{} exceeds the coverage line range",
                    path.display()
                ))
            })?;
            coverable.insert(number);
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(coverable.into_iter().map(|line| (line, 0)).collect());
            }
        }
    }
}

fn statement_line(node: Node<'_>) -> Option<usize> {
    match node.kind() {
        "function_body" if node.child(0).is_some_and(|child| child.kind() == "=>") => node
            .named_child(0)
            .map(|expression| expression.start_position().row),
        "initialized_identifier" if node.child(1).is_some_and(|child| child.kind() == "=") => {
            Some(node.start_position().row)
        }
        "assert_statement"
        | "break_statement"
        | "continue_statement"
        | "do_statement"
        | "expression_statement"
        | "field_initializer"
        | "for_statement"
        | "if_statement"
        | "rethrow_statement"
        | "return_statement"
        | "switch_statement"
        | "while_statement"
        | "yield_each_statement"
        | "yield_statement" => Some(node.start_position().row),
        _ => None,
    }
}
