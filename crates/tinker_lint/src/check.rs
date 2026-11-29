//! AST pattern matching and read-only rewrite proposals.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use ast_grep_config::{GlobalRules, RuleCollection, RuleConfig, Severity as RuleSeverity};
use ast_grep_core::{AstGrep, NodeMatch, tree_sitter::StrDoc};
use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Applicability, Change, Changes, Check, Command, Ctx, Diagnostic, Effect, Error, Fix, Location,
    Meta, Report, Scope, Severity, TextEdit,
};
use tinker_syntax::{SupportLang, node_span};

use crate::rules::{Catalog, error_chain, invalid};
use crate::{DIALECTS, read_text};

pub(crate) struct Lint<const N: usize>;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {
    /// Check these files or directories, or the workspace when omitted.
    #[arg(value_name = "PATH")]
    #[serde(default)]
    paths: Vec<PathBuf>,

    /// Enable preview rules for this check.
    #[arg(long)]
    #[serde(default)]
    preview: bool,
}

impl<const N: usize> Command for Lint<N> {
    type Input = Input;
    type Output = Report;

    const META: Meta = Meta {
        path: DIALECTS[N].check_path,
        summary: "Run configured pattern rules",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: DIALECTS[N].check_example,
    };

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Report, Error> {
        let catalog = Catalog::load(ctx)?;
        let dialect = &DIALECTS[N];
        let globals = GlobalRules::default();
        let mut rules = Vec::new();
        let mut metadata = BTreeMap::new();
        for (id, rule) in catalog.rules {
            if !dialect.has_language(rule.config.language)
                || !rule.enabled(input.preview || catalog.previews)
            {
                continue;
            }
            let compiled = RuleConfig::try_from(rule.config, &globals).map_err(|error| {
                invalid(&rule.source, format!("`{id}`: {}", error_chain(&error)))
            })?;
            metadata.insert(id, (rule.provenance, rule.applicability));
            rules.push(compiled);
        }
        let mut report = Report::default();
        if rules.is_empty() {
            return Ok(report);
        }
        let rules = RuleCollection::try_new(rules)
            .map_err(|error| Error::Usage(format!("invalid rule file glob: {error}")))?;
        for path in ctx.walk(&input.paths, dialect.extensions)? {
            if catalog.files.contains(&path) {
                continue;
            }
            let syntax = dialect.source_language(&path);
            let language = syntax.ast_grep().expect("lint enables the syntax grammar");
            let candidates = rules.get_rule_from_lang(&path, language);
            if candidates.is_empty() {
                continue;
            }
            let source = read_text(ctx, &path)?;
            let label = ctx.relative(&path);
            let tree = syntax
                .parse(&source)
                .map_err(|error| Error::Failed(format!("{label}: {error}")))?;
            let ast = AstGrep::doc(StrDoc {
                src: source,
                lang: language,
                tree,
            });
            let root = ast.root();
            for rule in candidates {
                let (provenance, applicability) = &metadata[&rule.id];
                for matched in root.find_all(&rule.matcher) {
                    report.diagnostics.push(Diagnostic {
                        location: Location::File {
                            path: label.clone(),
                            span: node_span(matched.get_inner_node(), ast.source()),
                        },
                        severity: severity(&rule.severity),
                        code: rule.id.clone(),
                        message: rule.get_message(&matched),
                        fix: proposal(&path, ast.source(), rule, &matched, *applicability),
                        provenance: Some(provenance.clone()),
                    });
                }
            }
        }
        Ok(report)
    }
}

impl<const N: usize> Check for Lint<N> {
    fn input_for(scope: &Scope) -> Input {
        Input {
            paths: scope.paths.clone(),
            preview: false,
        }
    }
}

fn severity(severity: &RuleSeverity) -> Severity {
    match severity {
        RuleSeverity::Error => Severity::Error,
        RuleSeverity::Warning => Severity::Warning,
        RuleSeverity::Hint | RuleSeverity::Info | RuleSeverity::Off => Severity::Info,
    }
}

fn proposal(
    path: &Path,
    source: &str,
    rule: &RuleConfig<SupportLang>,
    matched: &NodeMatch<'_, StrDoc<SupportLang>>,
    applicability: Applicability,
) -> Option<Fix> {
    // Mutant (`mutant_lint_fix_dropped`): matching rules never propose an edit.
    if cfg!(mutant = "mutant_lint_fix_dropped") {
        return None;
    }
    let edit = matched.make_edit(&rule.matcher, rule.fixer.first()?);
    let start = edit.position;
    let end = start.checked_add(edit.deleted_length)?;
    let text = String::from_utf8(edit.inserted_text).ok()?;
    let previous = source.get(start..end)?;
    (previous != text).then_some(Fix {
        applicability,
        changes: Changes(vec![Change::Edit {
            path: path.into(),
            edits: vec![TextEdit { start, end, text }],
        }]),
    })
}
