//! Project-defined syntax rules and proposed rewrites.

use std::fs;
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::Deserialize;
use tinker_core::{Access, ConfigSection, Ctx, Error, Registry};
use tinker_syntax::{Language, SupportLang};

mod check;
mod rules;

#[cfg(test)]
mod tests;

/// Project settings for the registered language checkers.
#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LintConfig {
    /// Workspace-relative directories containing YAML rule files.
    #[serde(default)]
    pub rule_dirs: Vec<PathBuf>,

    /// Enable preview rules in direct and aggregate checks.
    #[serde(default)]
    pub preview: bool,
}

impl ConfigSection for LintConfig {
    const PATH: &'static [&'static str] = &["lint"];
}

const DART: usize = 0;
const RUST: usize = 1;
const TYPESCRIPT: usize = 2;
const PYTHON: usize = 3;
const YAML: usize = 4;

struct Dialect {
    syntax: Language,
    extensions: &'static [&'static str],
    check_path: &'static [&'static str],
    rules_path: &'static [&'static str],
    check_example: &'static [&'static str],
    rules_example: &'static [&'static str],
}

const DIALECTS: [Dialect; 5] = [
    Dialect {
        syntax: Language::Dart,
        extensions: &["dart"],
        check_path: &["dart", "lint", "check"],
        rules_path: &["dart", "lint", "rules"],
        check_example: &["dart lint check lib"],
        rules_example: &["dart lint rules"],
    },
    Dialect {
        syntax: Language::Rust,
        extensions: &["rs"],
        check_path: &["rust", "lint", "check"],
        rules_path: &["rust", "lint", "rules"],
        check_example: &["rust lint check src"],
        rules_example: &["rust lint rules"],
    },
    Dialect {
        syntax: Language::TypeScript,
        extensions: &["ts", "mts", "cts", "tsx"],
        check_path: &["ts", "lint", "check"],
        rules_path: &["ts", "lint", "rules"],
        check_example: &["ts lint check src"],
        rules_example: &["ts lint rules"],
    },
    Dialect {
        syntax: Language::Python,
        extensions: &["py", "pyi", "py3"],
        check_path: &["python", "lint", "check"],
        rules_path: &["python", "lint", "rules"],
        check_example: &["python lint check src"],
        rules_example: &["python lint rules"],
    },
    Dialect {
        syntax: Language::Yaml,
        extensions: &["yaml", "yml"],
        check_path: &["yaml", "lint", "check"],
        rules_path: &["yaml", "lint", "rules"],
        check_example: &["yaml lint check config"],
        rules_example: &["yaml lint rules"],
    },
];

impl Dialect {
    fn has_language(&self, language: SupportLang) -> bool {
        self.syntax.ast_grep() == Some(language)
            || (self.syntax == Language::TypeScript && language == SupportLang::Tsx)
    }

    fn source_language(&self, path: &Path) -> Language {
        if self.syntax == Language::TypeScript
            && path.extension().is_some_and(|extension| extension == "tsx")
        {
            Language::Tsx
        } else {
            self.syntax
        }
    }
}

/// Register the five language checkers, their rule listings and shared project config.
pub fn register(registry: &mut Registry) {
    registry.add_config::<LintConfig>();
    // Mutant (`mutant_lint_not_aggregated`): Rust lint is available only as a direct command.
    if cfg!(mutant = "mutant_lint_not_aggregated") {
        registry.add(check::Lint::<RUST>);
    } else {
        registry.add_check(check::Lint::<RUST>);
    }
    registry.add_check(check::Lint::<DART>);
    registry.add_check(check::Lint::<TYPESCRIPT>);
    registry.add_check(check::Lint::<PYTHON>);
    registry.add_check(check::Lint::<YAML>);
    registry.add(rules::List::<DART>);
    registry.add(rules::List::<RUST>);
    registry.add(rules::List::<TYPESCRIPT>);
    registry.add(rules::List::<PYTHON>);
    registry.add(rules::List::<YAML>);
}

fn read_text(ctx: &Ctx, path: &Path) -> Result<String, Error> {
    let bytes = fs::read(ctx.resolve(path, Access::Read)?)
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(path))))?;
    String::from_utf8(bytes)
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(path))))
}
