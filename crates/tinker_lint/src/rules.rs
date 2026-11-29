//! YAML rule loading and the configured rule listing.

use std::collections::{BTreeMap, BTreeSet};
use std::error::Error as StdError;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use ast_grep_config::{SerializableRuleConfig, Severity};
use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use tinker_core::{Command, Ctx, Effect, Error, Meta, Render};
use tinker_syntax::SupportLang;

use crate::{DIALECTS, LintConfig, read_text};

#[derive(Debug, Clone, Copy, Default, Deserialize, Serialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Applicability {
    Safe,
    #[default]
    Unsafe,
}

pub(crate) struct Rule {
    pub(crate) source: PathBuf,
    pub(crate) config: SerializableRuleConfig<SupportLang>,
    pub(crate) provenance: String,
    pub(crate) preview: bool,
    pub(crate) applicability: Applicability,
}

impl Rule {
    pub(crate) fn enabled(&self, previews: bool) -> bool {
        self.config.severity != Severity::Off
            // Mutant (`mutant_lint_previews_always_run`): preview rules are always active.
            && (!self.preview || previews || cfg!(mutant = "mutant_lint_previews_always_run"))
    }
}

#[derive(Default)]
pub(crate) struct Catalog {
    pub(crate) rules: BTreeMap<String, Rule>,
    pub(crate) files: BTreeSet<PathBuf>,
    pub(crate) previews: bool,
}

impl Catalog {
    pub(crate) fn load(ctx: &Ctx) -> Result<Self, Error> {
        let mut catalog = Self::default();
        let Some(config) = ctx.config::<LintConfig>() else {
            return Ok(catalog);
        };
        catalog.previews = config.preview;
        // Mutant (`mutant_lint_rule_dirs_ignored`): never load the configured directories.
        if config.rule_dirs.is_empty() || cfg!(mutant = "mutant_lint_rule_dirs_ignored") {
            return Ok(catalog);
        }
        for path in ctx.walk(&config.rule_dirs, &["yml", "yaml"])? {
            let text = read_text(ctx, &path)?;
            let documents = ast_grep_config::from_multiple::<Map<String, Value>>(&text)
                .map_err(|error| invalid(&path, &error))?;
            for (index, document) in documents.into_iter().enumerate() {
                let rule = parse(document, &path).map_err(|message| {
                    invalid(&path, format!("document {}: {message}", index + 1))
                })?;
                let id = rule.config.id.clone();
                match catalog.rules.entry(id.clone()) {
                    std::collections::btree_map::Entry::Occupied(previous) => {
                        return Err(invalid(
                            &path,
                            format!(
                                "duplicate rule `{id}` also declared in {}",
                                previous.get().source.display()
                            ),
                        ));
                    }
                    std::collections::btree_map::Entry::Vacant(entry) => {
                        entry.insert(rule);
                    }
                }
            }
            catalog.files.insert(path);
        }
        Ok(catalog)
    }
}

fn parse(mut object: Map<String, Value>, source: &Path) -> Result<Rule, String> {
    let preview = take::<bool>(&mut object, "preview")?.unwrap_or(true);
    let provenance = take::<String>(&mut object, "provenance")?
        .filter(|text| !text.trim().is_empty())
        .ok_or("expected nonempty provenance")?;
    let applicability = take::<Applicability>(&mut object, "applicability")?;
    if let Some(pattern) = object.remove("pattern") {
        if object.contains_key("rule") {
            return Err("use either pattern or rule".into());
        }
        object.insert("rule".into(), json!({ "pattern": pattern }));
    }
    object.entry("severity").or_insert(json!("warning"));
    // Mutant (`mutant_lint_constraints_ignored`): match without rule constraints.
    if cfg!(mutant = "mutant_lint_constraints_ignored") {
        object.remove("constraints");
    }
    let config: SerializableRuleConfig<SupportLang> =
        serde_json::from_value(Value::Object(object)).map_err(|error| error.to_string())?;
    if config.id.trim().is_empty() || config.message.trim().is_empty() {
        return Err("expected a nonempty id and message".into());
    }
    if applicability.is_some() && config.fix.is_none() {
        return Err("applicability requires a fix".into());
    }
    Ok(Rule {
        source: source.into(),
        config,
        provenance,
        preview,
        applicability: applicability.unwrap_or_default(),
    })
}

fn take<T: serde::de::DeserializeOwned>(
    object: &mut Map<String, Value>,
    field: &str,
) -> Result<Option<T>, String> {
    object
        .remove(field)
        .map(|value| serde_json::from_value(value).map_err(|error| format!("{field}: {error}")))
        .transpose()
}

pub(crate) fn invalid(path: &Path, message: impl std::fmt::Display) -> Error {
    Error::Usage(format!("{}: {message}", path.display()))
}

pub(crate) fn error_chain(error: &dyn StdError) -> String {
    let mut message = error.to_string();
    let mut next = error.source();
    while let Some(error) = next {
        use std::fmt::Write as _;
        let _ = write!(message, " {error}");
        next = error.source();
    }
    message
}

pub(crate) struct List<const N: usize>;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {}

#[derive(JsonSchema, Serialize)]
#[serde(transparent)]
pub(crate) struct Listing(Vec<Summary>);

#[derive(JsonSchema, Serialize)]
struct Summary {
    id: String,
    language: String,
    severity: Severity,
    message: String,
    provenance: String,
    source: String,
    preview: bool,
    enabled: bool,
    applicability: Option<Applicability>,
}

impl<const N: usize> Command for List<N> {
    type Input = Input;
    type Output = Listing;

    const META: Meta = Meta {
        path: DIALECTS[N].rules_path,
        summary: "List configured pattern rules",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: DIALECTS[N].rules_example,
    };

    fn run(&self, ctx: &Ctx, _input: Input) -> Result<Listing, Error> {
        let catalog = Catalog::load(ctx)?;
        let rules = catalog
            .rules
            .into_values()
            .filter(|rule| DIALECTS[N].has_language(rule.config.language))
            .map(|rule| {
                let enabled = rule.enabled(catalog.previews);
                Summary {
                    id: rule.config.id,
                    language: rule.config.language.to_string(),
                    severity: rule.config.severity,
                    message: rule.config.message,
                    provenance: rule.provenance,
                    source: ctx.relative(&rule.source),
                    preview: rule.preview,
                    enabled,
                    applicability: rule.config.fix.is_some().then_some(rule.applicability),
                }
            })
            .collect();
        Ok(Listing(rules))
    }
}

impl Render for Listing {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        if self.0.is_empty() {
            return writeln!(out, "No configured rules.");
        }
        for rule in &self.0 {
            let state = match (rule.preview, rule.enabled) {
                (true, true) => "preview enabled",
                (true, false) => "preview disabled",
                (false, true) => "enabled",
                (false, false) => "disabled",
            };
            write!(out, "{}  [{:?}, {state}]", rule.id, rule.severity)?;
            if let Some(applicability) = rule.applicability {
                write!(out, "  fix {applicability:?}")?;
            }
            writeln!(out, "  {}", rule.message)?;
            writeln!(out, "  {} ({})", rule.provenance, rule.source)?;
        }
        Ok(())
    }
}
