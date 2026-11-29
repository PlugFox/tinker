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
        // Mutant (`mutant_coverage_prefers_unrooted_cobertura_paths`): take a root-level namesake.
        if absolute(&portable(path))
            || (cfg!(mutant = "mutant_coverage_prefers_unrooted_cobertura_paths")
                && direct
                    .as_ref()
                    .is_some_and(|path| ctx.root().join(path).is_file()))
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
        || flutter_localizations(file)
        || file.contains(".generated.")
        || path.starts_with("target/")
        || path.starts_with("build/")
        || path
            .split('/')
            .any(|segment| matches!(segment, ".dart_tool" | "node_modules"))
}

fn flutter_localizations(file: &str) -> bool {
    if file == "app_localizations.dart" {
        return true;
    }
    let Some(locale) = file
        .strip_prefix("app_localizations_")
        .and_then(|file| file.strip_suffix(".dart"))
    else {
        return false;
    };
    let mut parts = locale.split(['_', '-']);
    let Some(language) = parts.next() else {
        return false;
    };
    if !matches!(language.len(), 2 | 3) || !language.bytes().all(|byte| byte.is_ascii_lowercase()) {
        return false;
    }
    let is_script = |tag: &str| {
        tag.len() == 4
            && tag.as_bytes()[0].is_ascii_uppercase()
            && tag.as_bytes()[1..].iter().all(u8::is_ascii_lowercase)
    };
    let is_region = |tag: &str| {
        tag.len() == 2 && tag.bytes().all(|byte| byte.is_ascii_uppercase())
            || tag.len() == 3 && tag.bytes().all(|byte| byte.is_ascii_digit())
    };
    let Some(part) = parts.next() else {
        return true;
    };
    match parts.next() {
        Some(region) => is_script(part) && is_region(region) && parts.next().is_none(),
        None => is_script(part) || is_region(part),
    }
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
    let mut ignored = Vec::new();
    let mut ignore_start = None;
    let root = tree.root_node();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if matches!(node.kind(), "comment" | "documentation_comment")
            && let Some(mark) = ignore_mark(tinker_syntax::node_text(node, source).unwrap_or_default())
            // Mutant (`mutant_coverage_ignores_dart_directives`): count deliberately ignored lines.
            && !cfg!(mutant = "mutant_coverage_ignores_dart_directives")
        {
            let line = node.start_position().row;
            match mark {
                "file" => return Ok(Lines::new()),
                "line" => ignored.push(line..=line),
                "start" => ignore_start = Some(line),
                "end" => {
                    if let Some(start) = ignore_start.take() {
                        ignored.push(start..=line);
                    }
                }
                _ => {}
            }
        }
        coverable.extend(statement_line(node));
        // Mutant (`mutant_coverage_misses_dart_body_entries`): omit entries and local initializers.
        if !cfg!(mutant = "mutant_coverage_misses_dart_body_entries") {
            coverable.extend(body_entry(node));
            coverable.extend(local_initializer(node));
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return coverable
                    .into_iter()
                    .filter(|line| !ignored.iter().any(|range| range.contains(line)))
                    .map(|line| {
                        u32::try_from(line + 1).map(|line| (line, 0)).map_err(|_| {
                            Error::Failed(format!(
                                "{} exceeds the coverage line range",
                                path.display()
                            ))
                        })
                    })
                    .collect();
            }
        }
    }
}

fn ignore_mark(comment: &str) -> Option<&str> {
    let text = comment
        .strip_prefix("//")?
        .trim_start_matches('/')
        .trim_start();
    let rest = text.strip_prefix("coverage:ignore-")?;
    ["file", "line", "start", "end"].into_iter().find(|mark| {
        rest.strip_prefix(mark).is_some_and(|tail| {
            tail.chars().all(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character.is_whitespace()
            })
        })
    })
}

fn start(node: Node<'_>) -> usize {
    node.start_position().row
}

fn body_entry(node: Node<'_>) -> Option<usize> {
    match node.kind() {
        "function_body"
            if node
                .named_child(0)
                .is_some_and(|child| child.kind() != "native") =>
        {
            std::iter::successors(node.prev_named_sibling(), Node::prev_named_sibling)
                .find(|candidate| !candidate.is_extra())
                .map(start)
        }
        "function_expression_body" => node.parent().map(start),
        "constructor_signature"
            if !node
                .parent()
                .is_some_and(|parent| has_modifier(parent, "external")) =>
        {
            Some(start(node))
        }
        _ => None,
    }
}

fn local_initializer(node: Node<'_>) -> Option<usize> {
    if node.kind() == "initialized_variable_declaration" && !has_modifier(node, "const") {
        return node
            .child_by_field_name("value")
            .filter(|value| runtime_value(*value))
            .map(start);
    }
    None
}

fn has_modifier(node: Node<'_>, modifier: &str) -> bool {
    let mut cursor = node.walk();
    node.children(&mut cursor)
        .take_while(|child| child.kind() != "=")
        .any(|child| child.kind() == modifier)
}

fn runtime_value(node: Node<'_>) -> bool {
    !matches!(
        node.kind(),
        "decimal_integer_literal"
            | "decimal_floating_point_literal"
            | "hex_integer_literal"
            | "true"
            | "false"
            | "null_literal"
            | "symbol_literal"
    )
}

fn statement_line(node: Node<'_>) -> Option<usize> {
    match node.kind() {
        "function_body" | "function_expression_body" if has_modifier(node, "=>") => {
            node.named_child(0).map(start)
        }
        "initialized_identifier" | "static_final_declaration" => {
            let list = node.parent()?;
            let declaration = list.parent()?;
            if declaration.kind() == "declaration"
                && !has_modifier(declaration, "static")
                && !has_modifier(declaration, "late")
                || has_modifier(declaration, "const")
            {
                return None;
            }
            node.child_by_field_name("value").map(start)
        }
        "return_statement" => Some(node.named_child(0).map_or_else(|| start(node), start)),
        "assert_statement"
        | "break_statement"
        | "continue_statement"
        | "do_statement"
        | "expression_statement"
        | "field_initializer"
        | "for_statement"
        | "if_statement"
        | "rethrow_statement"
        | "switch_statement"
        | "while_statement"
        | "yield_each_statement"
        | "yield_statement" => Some(start(node)),
        _ => None,
    }
}
