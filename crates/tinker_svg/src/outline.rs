//! Select workspace SVGs, then plan verified outline conversions.

mod geometry;
#[cfg(test)]
mod tests;
mod verify;

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use clap::Args;
use globset::GlobBuilder;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Access, Applicability, Change, Changes, Command, Ctx, Diagnostic, Effect, Error, Fix, Location,
    Meta, Render, Report, Severity, Status,
};

use self::geometry::{Color, Failure, Source};

const MAX_SOURCE_BYTES: usize = 128 * 1024;
const WORKING_BYTES: u64 = 32 * 1024 * 1024;

pub(crate) struct SvgOutline;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {
    /// SVG files, directories or quoted workspace-relative globs.
    #[arg(required = true, value_name = "PATH_OR_GLOB")]
    paths: Vec<PathBuf>,
    /// Write outlined files under this directory, preserving workspace-relative paths.
    #[arg(short, long, value_name = "DIR", conflicts_with = "check")]
    output_dir: Option<PathBuf>,
    /// Report strokes, implicit closure and even-odd fills without writing.
    #[arg(long)]
    #[serde(default)]
    check: bool,
    /// Opaque CSS color or currentColor for the glyph. Defaults to black.
    #[arg(long, value_name = "CSS_COLOR", conflicts_with = "check")]
    color: Option<String>,
    /// Decimal places for output coordinates, from 0 to 9.
    #[arg(long, default_value_t = default_precision(), value_name = "N")]
    #[serde(default = "default_precision")]
    precision: u8,
}

const fn default_precision() -> u8 {
    4
}

#[derive(Debug, Serialize, JsonSchema)]
pub(crate) struct Output {
    checked: Vec<String>,
    #[serde(flatten)]
    report: Report,
    changes: Changes,
}

impl Command for SvgOutline {
    type Input = Input;
    type Output = Output;

    const META: Meta = Meta {
        path: &["svg", "outline"],
        summary: "Convert SVG strokes and fills to closed glyph outlines",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[
            "svg outline icons --dry-run",
            "svg outline 'icons/**/*.svg' --output-dir glyphs",
            "svg outline icons --check",
        ],
    };

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Output, Error> {
        if input.paths.is_empty() {
            return Err(Error::Usage(
                "select SVG files, directories or globs".into(),
            ));
        }
        if input.check && (input.output_dir.is_some() || input.color.is_some()) {
            return Err(Error::Usage(
                "--check cannot set a destination or color".into(),
            ));
        }
        if input.precision > 9 {
            return Err(Error::Usage("--precision must be between 0 and 9".into()));
        }
        let color = input
            .color
            .as_deref()
            .map(Color::parse)
            .transpose()?
            .unwrap_or_default();
        if let Some(directory) = &input.output_dir {
            let resolved = ctx.resolve(directory, Access::Write)?;
            if resolved.exists() && !resolved.is_dir() {
                return Err(Error::Usage(format!(
                    "{} is not a directory",
                    directory.display()
                )));
            }
        }
        let paths = selected_paths(ctx, &input.paths)?;
        let mut output = Output {
            checked: Vec::new(),
            report: Report::default(),
            changes: Changes::default(),
        };
        let root = ctx.resolve(Path::new("."), Access::Read)?;
        for path in &paths {
            ctx.execution().check()?;
            let name = ctx.relative(path);
            output.checked.push(name.clone());
            let resolved = ctx.resolve(path, Access::Read)?;
            let bytes = read_svg(&resolved)?;
            if bytes.len() > MAX_SOURCE_BYTES {
                output
                    .report
                    .diagnostics
                    .push(finding(&name, Failure::limit("SVG input exceeds 128 KiB")));
                continue;
            }
            let result = ctx.cpu(WORKING_BYTES, || {
                let source = Source::parse(&bytes)?;
                // Mutant (`mutant_svg_outline_check_writes`): outline files during --check.
                if input.check && !cfg!(mutant = "mutant_svg_outline_check_writes") {
                    let mut issues = source.issues();
                    issues.extend(source.check_effects().err());
                    Ok(Outcome::Check(issues))
                } else {
                    source
                        .convert(color, input.precision, false)
                        .map(Outcome::Converted)
                }
            })?;
            match result {
                Err(failure) => output.report.diagnostics.push(finding(&name, failure)),
                Ok(Outcome::Check(issues)) => {
                    output
                        .report
                        .diagnostics
                        .extend(issues.into_iter().map(|issue| finding(&name, issue)));
                }
                Ok(Outcome::Converted(svg)) => {
                    let target = destination(ctx, path, input.output_dir.as_deref())?;
                    let target_path = target.strip_prefix(&root).map_err(|_| {
                        Error::Usage(format!("{} is outside the workspace", target.display()))
                    })?;
                    if target != resolved && paths.contains(target_path) {
                        return Err(Error::Usage(format!(
                            "{} would replace another input SVG",
                            target.display()
                        )));
                    }
                    if let Some(change) = plan_change(target_path, &resolved, &target, &bytes, svg)?
                    {
                        output.changes.0.push(change);
                    }
                }
            }
        }
        Ok(output)
    }
}

enum Outcome {
    Check(Vec<Failure>),
    Converted(String),
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        self.report.render(out)?;
        let files = self.checked.len();
        let changes = self.changes.0.len();
        let file_label = if files == 1 { "SVG file" } else { "SVG files" };
        let change_label = if changes == 1 { "change" } else { "changes" };
        writeln!(
            out,
            "{files} {file_label} checked, {changes} {change_label} planned"
        )
    }

    fn status(&self) -> Status {
        self.report.status()
    }

    fn report(&self) -> Option<&Report> {
        Some(&self.report)
    }

    fn changes(&self) -> Option<&Changes> {
        (!self.changes.0.is_empty()).then_some(&self.changes)
    }
}

fn destination(ctx: &Ctx, path: &Path, output_dir: Option<&Path>) -> Result<PathBuf, Error> {
    let Some(directory) = output_dir else {
        return ctx.resolve(path, Access::Write);
    };
    // Mutant (`mutant_svg_outline_batch_flattens_paths`): discard source directories.
    let relative = if cfg!(mutant = "mutant_svg_outline_batch_flattens_paths") {
        Path::new(path.file_name().expect("selected files have a name"))
    } else {
        path
    };
    ctx.resolve(&directory.join(relative), Access::Write)
}

fn selected_paths(ctx: &Ctx, paths: &[PathBuf]) -> Result<BTreeSet<PathBuf>, Error> {
    let (mut literals, mut globs) = (Vec::new(), Vec::new());
    for path in paths {
        let pattern = path.to_str().unwrap_or_default();
        if pattern.contains(['*', '?', '[', '{']) && ctx.resolve(path, Access::Read).is_err() {
            if path.components().any(|component| {
                matches!(
                    component,
                    Component::Prefix(_) | Component::RootDir | Component::ParentDir
                )
            }) {
                return Err(Error::Usage(format!(
                    "SVG glob {pattern:?} must be workspace-relative"
                )));
            }
            let pattern = pattern.strip_prefix("./").unwrap_or(pattern);
            let glob = GlobBuilder::new(pattern)
                .literal_separator(true)
                .build()
                .map_err(|error| Error::Usage(format!("invalid SVG glob: {error}")))?;
            globs.push(glob.compile_matcher());
        } else {
            literals.push(path.clone());
        }
    }
    let mut selected = BTreeSet::new();
    if !literals.is_empty() {
        selected.extend(ctx.walk(&literals, &["svg"])?);
    }
    if !globs.is_empty() {
        let all = ctx.walk(&[], &["svg"])?;
        for glob in globs {
            let mut matched = all.iter().filter(|path| glob.is_match(path)).peekable();
            if matched.peek().is_none() {
                return Err(Error::Usage(format!(
                    "no SVG files match {:?}",
                    glob.glob().glob()
                )));
            }
            selected.extend(matched.cloned());
        }
    }
    if selected.is_empty() {
        return Err(Error::Usage("no SVG files selected".into()));
    }
    Ok(selected)
}

fn plan_change(
    path: &Path,
    source: &Path,
    target: &Path,
    original: &[u8],
    svg: String,
) -> Result<Option<Change>, Error> {
    let bytes = svg.into_bytes();
    let expected: Arc<[u8]> = if target == source {
        original.into()
    } else {
        match fs::metadata(target) {
            Ok(metadata) if metadata.is_file() => {
                let previous = read_svg(target)?;
                if previous.len() > MAX_SOURCE_BYTES {
                    return Err(Error::Usage(format!(
                        "{} exceeds the 128 KiB replacement limit",
                        path.display()
                    )));
                }
                previous.into()
            }
            Ok(_) => {
                return Err(Error::Usage(format!(
                    "{} is not a regular file",
                    path.display()
                )));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                return Ok(Some(Change::Create {
                    path: path.into(),
                    bytes,
                }));
            }
            Err(error) => return Err(Error::Failed(format!("{}: {error}", path.display()))),
        }
    };
    Ok((bytes != *expected).then(|| Change::ReplaceIfUnchanged {
        path: path.into(),
        expected,
        bytes,
    }))
}

fn read_svg(path: &Path) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    fs::File::open(path)
        .and_then(|file| {
            file.take(MAX_SOURCE_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
        })
        .map_err(|error| Error::Failed(format!("could not read {}: {error}", path.display())))?;
    Ok(bytes)
}

fn finding(path: &str, failure: Failure) -> Diagnostic {
    Diagnostic {
        location: Location::File {
            path: path.into(),
            span: None,
        },
        severity: Severity::Error,
        code: failure.code.into(),
        message: failure.message,
        fix: None,
        provenance: None,
    }
}

pub(crate) fn icon_outline(
    ctx: &Ctx,
    path: &Path,
    bytes: &[u8],
    max_bytes: usize,
    report: &mut Report,
    start: usize,
) -> Result<(), Error> {
    let fresh = &mut report.diagnostics[start..];
    let known_issue = fresh
        .iter()
        .any(|diagnostic| diagnostic.code == "svg/icon-stroke");
    // The raw checker knows about inline and inherited stroke declarations. Normalize
    // styled or open paths to also see CSS rules and the actual fill of an open shape.
    let inspected = ctx.cpu(WORKING_BYTES, || {
        let source = Source::parse(bytes)?;
        let issues = source.issues();
        let proposed = (!issues.is_empty() || known_issue).then(|| {
            let color = source.source_color()?;
            source.convert(color, default_precision(), true)
        });
        Ok::<_, Failure>((issues, proposed))
    })?;
    let (issues, fix) = match inspected {
        Ok(result) => result,
        Err(failure) if known_issue => {
            report
                .diagnostics
                .push(finding(&ctx.relative(path), failure));
            return Ok(());
        }
        Err(_) => return Ok(()),
    };
    let name = ctx.relative(path);
    for issue in issues {
        if issue.code != "svg/icon-stroke" || !known_issue {
            report.diagnostics.push(finding(&name, issue));
        }
    }
    let first = report.diagnostics[start..].iter().position(|diagnostic| {
        matches!(
            diagnostic.code.as_str(),
            "svg/icon-stroke" | "svg/icon-open-fill" | "svg/icon-fill-rule"
        )
    });
    if let (Some(first), Some(proposed)) = (first, fix) {
        match proposed {
            Ok(svg) if svg.len() <= max_bytes && svg.as_bytes() != bytes => {
                // Mutant (`mutant_svg_outline_safe_fix_missing`): report the issue without the verified fix.
                if !cfg!(mutant = "mutant_svg_outline_safe_fix_missing") {
                    report.diagnostics[start + first].fix = Some(Fix {
                        applicability: Applicability::Safe,
                        changes: Changes(vec![Change::ReplaceIfUnchanged {
                            path: path.to_owned(),
                            expected: bytes.into(),
                            bytes: svg.into_bytes(),
                        }]),
                    });
                }
            }
            Err(failure) => report.diagnostics.push(finding(&name, failure)),
            _ => {}
        }
    }
    Ok(())
}
