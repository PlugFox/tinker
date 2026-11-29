//! Read coverage reports, merge line counts and check coverage policies.

mod formats;
mod sources;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Check, Command, ConfigSection, Ctx, Diagnostic, Effect, Error, Location, Meta, Registry,
    Render, Report, Scope, Severity,
};

use sources::{Mapping, SourcePaths};

pub(crate) type Lines = BTreeMap<u32, u64>;
type Files = BTreeMap<String, Lines>;

/// Register coverage commands and the shared `[coverage]` settings.
pub fn register(registry: &mut Registry) {
    registry.add_config::<Settings>();
    registry.add(Merge);
    registry.add(Diff);
    registry.add_check(CheckCoverage);
}

#[derive(Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// LCOV, Cobertura or Istanbul reports to read by default.
    reports: Vec<PathBuf>,
    /// Workspace-relative source paths to exclude.
    exclude: Vec<String>,
    /// Map path prefixes from other test runners into this workspace.
    mappings: Vec<Mapping>,
    /// Dart source roots to check for files missing from all reports.
    dart_roots: Vec<PathBuf>,
    /// Overall minimum line coverage as a percent.
    minimum: Option<f64>,
    /// Minimum line coverage for a path glob as a percent.
    thresholds: Vec<Threshold>,
}

impl ConfigSection for Settings {
    const PATH: &'static [&'static str] = &["coverage"];
}

#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Threshold {
    /// Workspace-relative glob of the files included in this threshold.
    glob: String,
    /// Minimum percent of covered lines across the matching files.
    minimum: f64,
}

#[derive(Args, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Inputs {
    /// LCOV, Cobertura or Istanbul report files, replacing configured inputs.
    #[arg(value_name = "REPORT")]
    #[serde(default)]
    reports: Vec<PathBuf>,
    /// Add a report prefix mapping FROM=TO, with TO relative to the workspace.
    #[arg(long = "map-prefix", value_name = "FROM=TO")]
    #[serde(default)]
    map_prefix: Vec<String>,
    /// Add a workspace-relative path glob to exclude.
    #[arg(long, value_name = "GLOB")]
    #[serde(default)]
    exclude: Vec<String>,
    /// Dart source roots for files omitted by reports, replacing configured roots.
    #[arg(long = "dart-root", value_name = "PATH")]
    #[serde(default)]
    dart_roots: Vec<PathBuf>,
}

impl Inputs {
    fn load(self, ctx: &Ctx, settings: &Settings) -> Result<Data, Error> {
        let reports = if self.reports.is_empty() {
            &settings.reports
        } else {
            &self.reports
        };
        if reports.is_empty() {
            return Err(Error::Usage(
                "provide coverage reports or set [coverage].reports".into(),
            ));
        }
        let mut mappings = self
            .map_prefix
            .iter()
            .map(|entry| {
                let (from, to) = entry.split_once('=').ok_or_else(|| {
                    Error::Usage(format!("expected --map-prefix FROM=TO, found {entry:?}"))
                })?;
                Ok(Mapping {
                    from: from.into(),
                    to: to.into(),
                })
            })
            .collect::<Result<Vec<_>, Error>>()?;
        mappings.extend(settings.mappings.iter().cloned());
        let mut excludes = self.exclude;
        excludes.extend(settings.exclude.iter().cloned());
        let paths = SourcePaths::new(ctx, mappings, &excludes)?;
        let mut data = Data::default();
        let mut seen = BTreeSet::new();
        for report in reports {
            ctx.execution().check()?;
            if !seen.insert(ctx.resolve(report, tinker_core::Access::Read)?) {
                continue;
            }
            data.read(ctx, report, &paths)?;
        }
        let dart_roots = if self.dart_roots.is_empty() {
            &settings.dart_roots
        } else {
            &self.dart_roots
        };
        // Mutant (`mutant_coverage_drops_unloaded_dart`): count only files present in reports.
        if !cfg!(mutant = "mutant_coverage_drops_unloaded_dart") {
            for path in sources::dart_files(ctx, dart_roots)? {
                ctx.execution().check()?;
                let name = ctx.relative(&path);
                if paths.includes(&name) && !data.files.contains_key(&name) {
                    let lines = sources::missed_dart_lines(ctx, &path)?;
                    if !lines.is_empty() {
                        data.files.insert(name, lines);
                    }
                }
            }
        }
        Ok(data)
    }
}

#[derive(Default)]
struct Data {
    files: Files,
    unmapped: BTreeSet<String>,
}

impl Data {
    fn read(&mut self, ctx: &Ctx, report: &Path, paths: &SourcePaths) -> Result<(), Error> {
        let bytes = ctx.read(report)?;
        let invalid = |error| Error::Usage(format!("{}: {error}", report.display()));
        let text = std::str::from_utf8(&bytes).map_err(|error| invalid(error.to_string()))?;
        let parsed = formats::parse(text).map_err(invalid)?;
        for file in parsed.files {
            let Some(path) = paths.resolve_report_path(ctx, &file.path, &parsed.roots) else {
                self.unmapped.insert(file.path);
                continue;
            };
            if paths.includes(&path) {
                let merged = self.files.entry(path).or_default();
                for (number, hits) in file.lines {
                    // Mutant (`mutant_coverage_replaces_previous_hits`): discard earlier reports hits.
                    if cfg!(mutant = "mutant_coverage_replaces_previous_hits") {
                        merged.insert(number, hits);
                    } else {
                        formats::add(merged, number, hits);
                    }
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, JsonSchema, Serialize)]
struct Summary {
    covered: usize,
    total: usize,
    percent: Option<f64>,
}

impl Summary {
    fn from_lines<'a>(lines: impl Iterator<Item = &'a u64>) -> Self {
        let (covered, total) = lines.fold((0, 0), |(covered, total), hits| {
            (covered + usize::from(*hits > 0), total + 1)
        });
        #[expect(clippy::cast_precision_loss, reason = "a percentage is approximate")]
        let percent = (total > 0).then(|| 100.0 * covered as f64 / total as f64);
        Self {
            covered,
            total,
            percent,
        }
    }

    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        if let Some(value) = self.percent {
            write!(out, "{value:.2}% ({}/{})", self.covered, self.total)
        } else {
            write!(out, "no coverable lines")
        }
    }
}

#[derive(Debug, JsonSchema, Serialize)]
struct Output {
    summary: Summary,
    files: BTreeMap<String, FileOutput>,
    #[serde(skip_serializing_if = "BTreeSet::is_empty")]
    unmapped: BTreeSet<String>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct FileOutput {
    summary: Summary,
    lines: Lines,
}

impl From<Data> for Output {
    fn from(data: Data) -> Self {
        let summary = Summary::from_lines(data.files.values().flat_map(|lines| lines.values()));
        let files = data
            .files
            .into_iter()
            .map(|(name, lines)| {
                let summary = Summary::from_lines(lines.values());
                (name, FileOutput { summary, lines })
            })
            .collect();
        Self {
            summary,
            files,
            unmapped: data.unmapped,
        }
    }
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        for (path, file) in &self.files {
            write!(out, "{path}: ")?;
            file.summary.render(out)?;
            writeln!(out)?;
        }
        write!(out, "Total: ")?;
        self.summary.render(out)?;
        writeln!(out)?;
        if !self.unmapped.is_empty() {
            writeln!(
                out,
                "{} source paths outside the workspace (see --map-prefix)",
                self.unmapped.len()
            )?;
        }
        Ok(())
    }
}

struct Merge;

impl Command for Merge {
    type Input = Inputs;
    type Output = Output;

    const META: Meta = Meta {
        path: &["coverage", "merge"],
        summary: "Merge line coverage from LCOV, Cobertura and Istanbul",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["coverage merge coverage/lcov.info reports/cobertura.xml"],
    };

    fn run(&self, ctx: &Ctx, input: Inputs) -> Result<Output, Error> {
        let settings = Settings::default();
        Ok(input
            .load(ctx, ctx.config::<Settings>().unwrap_or(&settings))?
            .into())
    }
}

struct Diff;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct DiffInput {
    /// Git ref whose merge base with HEAD is the baseline for changed lines.
    #[arg(long, value_name = "REF")]
    changed_from: String,
    #[command(flatten)]
    #[serde(flatten)]
    inputs: Inputs,
}

impl Command for Diff {
    type Input = DiffInput;
    type Output = Output;

    const META: Meta = Meta {
        path: &["coverage", "diff"],
        summary: "Measure coverage of added and modified lines",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &["git"],
        version: 1,
        examples: &["coverage diff --changed-from main coverage/lcov.info"],
    };

    fn run(&self, ctx: &Ctx, input: DiffInput) -> Result<Output, Error> {
        let settings = Settings::default();
        let mut data = input
            .inputs
            .load(ctx, ctx.config::<Settings>().unwrap_or(&settings))?;
        let changed =
            ctx.git_changed_lines(&input.changed_from, data.files.keys().map(Path::new))?;
        // Mutant (`mutant_coverage_ignores_changed_lines`): include all covered and uncovered lines.
        if !cfg!(mutant = "mutant_coverage_ignores_changed_lines") {
            data.files.retain(|name, lines| {
                lines.retain(|line, _| changed.contains(Path::new(name), *line));
                !lines.is_empty()
            });
        }
        Ok(data.into())
    }
}

struct CheckCoverage;

#[derive(Args, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize)]
struct CheckInput {
    /// Require at least this percentage of covered lines overall.
    #[arg(long, value_name = "PERCENT")]
    minimum: Option<f64>,
    #[command(flatten)]
    #[serde(flatten)]
    inputs: Inputs,
    #[arg(skip)]
    #[serde(skip)]
    scope: Option<Vec<PathBuf>>,
}

impl Command for CheckCoverage {
    type Input = CheckInput;
    type Output = Report;

    const META: Meta = Meta {
        path: &["coverage", "check"],
        summary: "Check minimum line coverage overall and for path globs",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["coverage check --minimum 85 coverage/lcov.info"],
    };

    fn run(&self, ctx: &Ctx, input: CheckInput) -> Result<Report, Error> {
        let settings = Settings::default();
        let settings = ctx.config::<Settings>().unwrap_or(&settings);
        let minimum = input.minimum.or(settings.minimum);
        if input.scope.is_some() && minimum.is_none() && settings.thresholds.is_empty() {
            return Ok(Report::default());
        }
        let mut data = input.inputs.load(ctx, settings)?;
        let scoped = input.scope.as_ref().is_some_and(|scope| !scope.is_empty());
        if let Some(scope) = input.scope.filter(|scope| !scope.is_empty()) {
            data.files.retain(|path, _| {
                scope
                    .iter()
                    .any(|selected| Path::new(path).starts_with(selected))
            });
        }
        threshold_report(&data.files, minimum, &settings.thresholds, scoped)
    }
}

impl Check for CheckCoverage {
    fn input_for(scope: &Scope) -> CheckInput {
        CheckInput {
            scope: Some(scope.paths.clone()),
            ..Default::default()
        }
    }
}

fn threshold_report(
    files: &Files,
    minimum: Option<f64>,
    thresholds: &[Threshold],
    scoped: bool,
) -> Result<Report, Error> {
    let mut diagnostics = Vec::new();
    if let Some(minimum) = minimum {
        let summary = Summary::from_lines(files.values().flat_map(|lines| lines.values()));
        diagnostics.extend(check_threshold("all sources", &summary, minimum, scoped)?);
    }
    for threshold in thresholds {
        let glob = sources::glob(&threshold.glob)?;
        let summary = Summary::from_lines(
            files
                .iter()
                .filter(|(path, _)| glob.is_match(path))
                .flat_map(|(_, lines)| lines.values()),
        );
        diagnostics.extend(check_threshold(
            &threshold.glob,
            &summary,
            threshold.minimum,
            scoped,
        )?);
    }
    Ok(Report { diagnostics })
}

fn check_threshold(
    label: &str,
    summary: &Summary,
    minimum: f64,
    scoped: bool,
) -> Result<Option<Diagnostic>, Error> {
    if !(0.0..=100.0).contains(&minimum) {
        return Err(Error::Usage(format!(
            "coverage threshold for {label:?} must be within 0–100"
        )));
    }
    // Mutant (`mutant_coverage_ignores_minimum`): pass even below the requested percentage.
    if cfg!(mutant = "mutant_coverage_ignores_minimum")
        || match summary.percent {
            Some(percent) => percent >= minimum,
            None => scoped,
        }
    {
        return Ok(None);
    }
    let message = summary.percent.map_or_else(
        || format!("{label} has no reported coverable lines (requires {minimum:.2}%)"),
        |percent| format!("{label} has {percent:.2}% line coverage, requires {minimum:.2}%"),
    );
    Ok(Some(Diagnostic {
        location: Location::File {
            path: ".".into(),
            span: None,
        },
        severity: Severity::Error,
        code: "coverage.minimum".into(),
        message,
        fix: None,
        provenance: None,
    }))
}

#[cfg(test)]
mod tests;
