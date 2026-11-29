//! Check ARB messages and their Flutter source consumers.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use tinker_core::{
    Check, Command, Ctx, Diagnostic, Effect, Error, Location, Meta, Report, Scope, Severity,
};
use tinker_syntax::parse_dart;

use crate::arb::Bundle;
use crate::icu::{self, Argument, Syntax};
use crate::{Project, dart, format, text};

pub(crate) struct CheckLocalization;

impl Command for CheckLocalization {
    type Input = Scope;
    type Output = Report;

    const META: Meta = Meta {
        path: &["flutter", "l10n", "check"],
        summary: "Check Flutter translations and localization usage",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter l10n check"],
    };

    fn run(&self, ctx: &Ctx, scope: Scope) -> Result<Report, Error> {
        let mut report = arb_report(ctx, &scope.paths)?;
        for path in source_files(ctx, &scope.paths)? {
            ctx.execution().check()?;
            crate::strings::check(ctx, &mut report, &path)?;
        }
        Ok(report)
    }
}

impl Check for CheckLocalization {
    fn input_for(scope: &Scope) -> Scope {
        Scope {
            paths: scope.paths.clone(),
        }
    }
}

pub(crate) fn syntax(project: &Project) -> Syntax {
    Syntax {
        escaping: project.use_escaping,
        relaxed: project.relax_syntax,
    }
}

fn arb_report(ctx: &Ctx, paths: &[PathBuf]) -> Result<Report, Error> {
    let project = Project::load(ctx)?;
    let mut report = Report::default();
    if !ctx.root().join(&project.arb_dir).is_dir() {
        return Ok(report);
    }
    let files = ctx.walk(std::slice::from_ref(&project.arb_dir), &["arb"])?;
    if files.is_empty() {
        return Ok(report);
    }
    let selected: BTreeSet<_> = if paths.is_empty() {
        files.iter().cloned().collect()
    } else {
        ctx.walk(paths, &["arb"])?.into_iter().collect()
    };
    if selected.is_empty() {
        return Ok(report);
    }
    let template_path = project.template();
    let Some(template_file) = files.iter().find(|file| file.as_path() == template_path) else {
        add(
            &mut report,
            ctx,
            &template_path,
            None,
            Severity::Error,
            "l10n/template",
            "template ARB was not found",
        );
        return Ok(report);
    };
    let Some(template) = load(
        &mut report,
        ctx,
        template_file,
        selected.contains(template_file),
    )?
    else {
        return Ok(report);
    };
    let mut template_arguments = BTreeMap::new();
    for (key, message) in template.messages() {
        if let Some(arguments) = parse_message(
            &mut report,
            ctx,
            template_file,
            key,
            message,
            syntax(&project),
            &template.names(key),
        ) {
            validate_metadata(&mut report, ctx, template_file, &template, key, &arguments);
            template_arguments.insert(key, arguments);
        }
    }
    for file in files
        .iter()
        .filter(|file| *file != template_file && selected.contains(*file))
    {
        ctx.execution().check()?;
        let Some(locale) = load(&mut report, ctx, file, true)? else {
            continue;
        };
        translations(
            &mut report,
            ctx,
            file,
            &template,
            &template_arguments,
            &locale,
            syntax(&project),
        );
    }
    if selected.contains(template_file) {
        unused(&mut report, ctx, &project, template_file, &template)?;
    }
    Ok(report)
}

pub(crate) fn source_files(ctx: &Ctx, scope: &[PathBuf]) -> Result<Vec<PathBuf>, Error> {
    let lib = PathBuf::from("lib");
    let paths = if scope.is_empty() {
        if !ctx.root().join(&lib).is_dir() {
            return Ok(Vec::new());
        }
        std::slice::from_ref(&lib)
    } else {
        scope
    };
    ctx.walk(paths, &["dart"])
}

fn load(
    report: &mut Report,
    ctx: &Ctx,
    path: &Path,
    check_formatting: bool,
) -> Result<Option<Bundle>, Error> {
    let source = text(ctx, path)?;
    match Bundle::parse(&source) {
        Ok(bundle) => {
            if check_formatting && let Some(diagnostic) = format::diagnostic(ctx, path, source)? {
                report.diagnostics.push(diagnostic);
            }
            Ok(Some(bundle))
        }
        Err(error) => {
            add(report, ctx, path, None, Severity::Error, "l10n/arb", error);
            Ok(None)
        }
    }
}

fn translations(
    report: &mut Report,
    ctx: &Ctx,
    path: &Path,
    template: &Bundle,
    template_arguments: &BTreeMap<&str, BTreeMap<&str, Argument>>,
    locale: &Bundle,
    syntax: Syntax,
) {
    for (key, _) in template.messages() {
        // Mutant (`mutant_l10n_missing_key_ignored`): a locale may omit a template entry.
        if !locale.entries.contains_key(key) && !cfg!(mutant = "mutant_l10n_missing_key_ignored") {
            add(
                report,
                ctx,
                path,
                Some(key),
                Severity::Error,
                "l10n/missing-key",
                format!("missing translation for `{key}`"),
            );
        }
    }
    for (key, message) in locale.messages() {
        let known = template.names(key);
        let Some(arguments) = parse_message(report, ctx, path, key, message, syntax, &known) else {
            continue;
        };
        validate_metadata(report, ctx, path, locale, key, &arguments);
        if let Some(expected) = template_arguments.get(key)
            && (different_arguments(expected, &arguments) || different_types(template, locale, key))
            // Mutant (`mutant_l10n_placeholder_mismatch_ignored`): different placeholders pass.
            && !cfg!(mutant = "mutant_l10n_placeholder_mismatch_ignored")
        {
            add(
                report,
                ctx,
                path,
                Some(key),
                Severity::Error,
                "l10n/placeholders",
                format!(
                    "placeholders differ from the template (expected [{}], found [{}])",
                    expected.keys().copied().collect::<Vec<_>>().join(", "),
                    arguments.keys().copied().collect::<Vec<_>>().join(", ")
                ),
            );
        }
    }
}

pub(crate) fn different_arguments(
    left: &BTreeMap<&str, Argument>,
    right: &BTreeMap<&str, Argument>,
) -> bool {
    left.len() != right.len()
        || left.iter().any(|(name, kind)| {
            right.get(name).is_none_or(|other| {
                kind != other && *kind != Argument::Value && *other != Argument::Value
            })
        })
}

fn different_types(template: &Bundle, locale: &Bundle, key: &str) -> bool {
    let Some(expected) = template.placeholders(key) else {
        return false;
    };
    let Some(actual) = locale.placeholders(key) else {
        return false;
    };
    expected.iter().any(|(name, metadata)| {
        let expected = metadata.get("type").and_then(serde_json::Value::as_str);
        let actual = actual
            .get(name)
            .and_then(|metadata| metadata.get("type"))
            .and_then(serde_json::Value::as_str);
        expected
            .zip(actual)
            .is_some_and(|(expected, actual)| expected != actual)
    })
}

fn validate_metadata(
    report: &mut Report,
    ctx: &Ctx,
    path: &Path,
    bundle: &Bundle,
    key: &str,
    arguments: &BTreeMap<&str, Argument>,
) {
    if bundle.placeholders(key).is_some()
        && bundle.names(key) != arguments.keys().copied().collect()
    {
        add(
            report,
            ctx,
            path,
            Some(key),
            Severity::Error,
            "l10n/placeholders",
            "declared placeholders do not match the message",
        );
    }
}

fn parse_message<'a>(
    report: &mut Report,
    ctx: &Ctx,
    path: &Path,
    key: &str,
    message: &'a str,
    syntax: Syntax,
    known: &BTreeSet<&str>,
) -> Option<BTreeMap<&'a str, Argument>> {
    match icu::parse(message, syntax, known, |_| {}) {
        Ok(arguments) => Some(arguments),
        Err(error) => {
            add(
                report,
                ctx,
                path,
                Some(key),
                Severity::Error,
                "l10n/icu",
                error,
            );
            None
        }
    }
}

fn unused(
    report: &mut Report,
    ctx: &Ctx,
    project: &Project,
    path: &Path,
    template: &Bundle,
) -> Result<(), Error> {
    let files = source_files(ctx, &[])?;
    if files.is_empty() {
        return Ok(());
    }
    let mut used = BTreeSet::new();
    for file in files {
        ctx.execution().check()?;
        let source = text(ctx, &file)?;
        let tree = parse_dart(&source)
            .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(&file))))?;
        used.extend(
            dart::references(tree.root_node(), &source, &project.output_class)
                .into_iter()
                .map(str::to_owned),
        );
    }
    for (key, _) in template.messages() {
        // Mutant (`mutant_l10n_unused_keys_ignored`): keys do not need a reference.
        if !used.contains(key) && !cfg!(mutant = "mutant_l10n_unused_keys_ignored") {
            add(
                report,
                ctx,
                path,
                Some(key),
                Severity::Warning,
                "l10n/unused-key",
                format!("no Dart localization reference to `{key}`"),
            );
        }
    }
    Ok(())
}

fn add(
    report: &mut Report,
    ctx: &Ctx,
    path: &Path,
    key: Option<&str>,
    severity: Severity,
    code: &str,
    message: impl Into<String>,
) {
    let path = ctx.relative(path);
    let location = key.map_or_else(
        || Location::File {
            path: path.clone(),
            span: None,
        },
        |key| Location::Pointer {
            path: path.clone(),
            pointer: format!("/{}", key.replace('~', "~0").replace('/', "~1")),
        },
    );
    report.diagnostics.push(Diagnostic {
        location,
        severity,
        code: code.into(),
        message: message.into(),
        fix: None,
        provenance: None,
    });
}
