//! Run a registry command in a GitHub workflow and stage its reports and proposals.

mod review;

use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};

use serde_json::Value;
use tinker_core::changes::Preview;
use tinker_core::{Error, Exit, Registry, cli};

use crate::review::Pull;

const SUMMARY_LIMIT: usize = 48 * 1024;

#[derive(Debug)]
struct Options {
    command: String,
    args: Vec<String>,
    sarif: bool,
    suggestions: bool,
    binary_fixes: bool,
}

impl Options {
    fn read() -> Result<Self, Error> {
        let args = env::var("TINKER_ACTION_ARGS").unwrap_or_else(|_| "[]".into());
        if args.len() > 64 * 1024 {
            return Err(Error::Usage("command arguments exceed 64 KiB".into()));
        }
        let args = serde_json::from_str::<Vec<String>>(&args)
            .map_err(|_| Error::Usage("args must be a JSON array of strings".into()))?;
        let overflow = env::var("TINKER_ACTION_OVERFLOW").unwrap_or_else(|_| "summary".into());
        let sarif = match overflow.as_str() {
            "summary" => false,
            "sarif" => true,
            _ => return Err(Error::Usage("overflow must be summary or sarif".into())),
        };
        Ok(Self {
            command: env::var("TINKER_ACTION_COMMAND").unwrap_or_else(|_| "check".into()),
            args,
            sarif,
            suggestions: switch("TINKER_ACTION_SUGGESTIONS")?,
            binary_fixes: switch("TINKER_ACTION_BINARY_FIXES")?,
        })
    }

    fn arguments(&self, registry: &Registry) -> Result<Vec<String>, Error> {
        let path: Vec<_> = self.command.split_ascii_whitespace().collect();
        if registry.get(&path).is_none() {
            return Err(Error::Usage(
                "command must name a registered tinker command".into(),
            ));
        }
        // Mutant (`mutant_action_allows_fix_flags`): let the workflow enable in-place fixing.
        if !cfg!(mutant = "mutant_action_allows_fix_flags")
            && self
                .args
                .iter()
                .take_while(|arg| arg.as_str() != "--")
                .any(|arg| {
                    let option = arg.split('=').next().unwrap_or(arg);
                    matches!(
                        option,
                        "--fix" | "--unsafe-fixes" | "--diff" | "--cache-dir" | "--artifact-dir"
                    )
                })
        {
            return Err(Error::Usage(
                "the action owns fix, cache, and artifact options".into(),
            ));
        }
        let mut args: Vec<_> = path.iter().map(|segment| (*segment).to_owned()).collect();
        if path == ["check"] && (self.suggestions || self.binary_fixes) {
            args.push("--diff".into());
        }
        args.extend(self.args.iter().cloned());
        Ok(args)
    }
}

fn switch(variable: &str) -> Result<bool, Error> {
    match env::var(variable).as_deref() {
        Err(env::VarError::NotPresent) | Ok("false") => Ok(false),
        Ok("true") => Ok(true),
        _ => Err(Error::Usage(format!("{variable} must be true or false"))),
    }
}

#[derive(Debug)]
struct Analysis {
    exit: Exit,
    text: String,
    dropped: usize,
    annotations: Option<PathBuf>,
    sarif: Option<PathBuf>,
    binary_fixes: Option<PathBuf>,
    review: Option<PathBuf>,
}

impl Analysis {
    fn new(exit: Exit, text: String) -> Self {
        Self {
            exit,
            text,
            dropped: 0,
            annotations: None,
            sarif: None,
            binary_fixes: None,
            review: None,
        }
    }
}

/// Run the Action's preview using its runner-provided environment and output files.
///
/// # Errors
///
/// Returns an error if the runner cannot record the summary or outputs.
pub fn run(registry: &Registry, workspace: &Path) -> Result<(), Error> {
    let summary = path_var("GITHUB_STEP_SUMMARY")?;
    let outputs = path_var("GITHUB_OUTPUT")?;
    let result = (|| {
        let directory = path_var("TINKER_ACTION_DIRECTORY")?;
        let options = Options::read()?;
        let event = env::var("GITHUB_EVENT_NAME").unwrap_or_default();
        if event == "pull_request_target" {
            return Err(Error::Usage(
                "use a pull_request workflow for tinker".into(),
            ));
        }
        let pull = if event == "pull_request" && (options.suggestions || options.sarif) {
            Pull::read()?
        } else {
            None
        };
        let allow_sarif = matches!(event.as_str(), "push" | "workflow_dispatch") || pull.is_some();
        analyze(
            registry,
            workspace,
            &directory,
            &options,
            pull.as_ref(),
            allow_sarif,
        )
    })();
    let analysis = result.unwrap_or_else(|error| Analysis::new(error.exit(), error.to_string()));
    write_summary(&summary, &analysis)?;
    write_outputs(&outputs, &analysis)
}

/// Publish the review payload staged by the analysis step.
///
/// # Errors
///
/// Returns an error if the request is outside a same-repository pull request or GitHub
/// rejects the review.
pub fn publish_review(workspace: &Path) -> Result<(), Error> {
    review::publish(workspace, &path_var("TINKER_ACTION_DIRECTORY")?)
}

fn analyze(
    registry: &Registry,
    workspace: &Path,
    directory: &Path,
    options: &Options,
    pull: Option<&Pull>,
    allow_sarif: bool,
) -> Result<Analysis, Error> {
    let args = options.arguments(registry)?;
    let (ctx, output) = cli::preview_args(registry, workspace, &args)?;
    let mut text = Bounded::default();
    output.render(&mut text).map_err(io_error)?;
    let mut rendered = String::from_utf8_lossy(&text.0).into_owned();
    if text.1 {
        rendered.push_str("\nOutput was truncated.\n");
    }
    let mut analysis = Analysis::new(output.status().into(), rendered);

    if let Some(report) = output.report() {
        let mut data = Vec::new();
        analysis.dropped = report.render_github(&ctx, &mut data).map_err(io_error)?;
        let annotations = String::from_utf8_lossy(&data);
        let file = directory.join("annotations.txt");
        let mut out = fs::File::create(&file).map_err(io_error)?;
        for line in annotations.lines().filter(|line| {
            ["::error ", "::warning ", "::notice "]
                .iter()
                .any(|prefix| line.starts_with(prefix))
        }) {
            let safe_line: String = line.chars().filter(|ch| !ch.is_control()).collect();
            writeln!(out, "{safe_line}").map_err(io_error)?;
        }
        if !data.is_empty() {
            analysis.annotations = Some(file);
        }
        // Mutant (`mutant_action_no_sarif_overflow`): omit the complete result on overflow.
        if options.sarif
            && allow_sarif
            && analysis.dropped > 0
            && !cfg!(mutant = "mutant_action_no_sarif_overflow")
        {
            analysis.sarif = Some(write_json(
                directory,
                "overflow.sarif",
                &report.sarif(&ctx),
            )?);
        }
    }

    if (options.suggestions || options.binary_fixes)
        && let Some(changes) = output.changes()
    {
        let previews = changes.preview(&ctx)?;
        if options.binary_fixes {
            analysis.binary_fixes = stage_binary(directory, &previews)?;
        }
        if options.suggestions
            && let Some(pull) = pull
        {
            analysis.review = review::stage(workspace, directory, pull, &previews)?;
        }
    }
    Ok(analysis)
}

fn stage_binary(directory: &Path, previews: &[Preview]) -> Result<Option<PathBuf>, Error> {
    // Mutant (`mutant_action_missing_binary_artifact`): discard binary proposals.
    if cfg!(mutant = "mutant_action_missing_binary_artifact") {
        return Ok(None);
    }
    let root = directory.join("binary-fixes");
    let mut staged = false;
    for preview in previews.iter().filter(|preview| {
        text(&preview.after).is_none()
            || preview
                .before
                .as_deref()
                .is_some_and(|before| text(before).is_none())
    }) {
        let path = Path::new(&preview.path);
        if !path
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
            || path.as_os_str().is_empty()
        {
            return Err(Error::Failed(
                "a proposed artifact path is outside the workspace".into(),
            ));
        }
        let output = root.join(path);
        if let Some(parent) = output.parent() {
            fs::create_dir_all(parent).map_err(io_error)?;
        }
        fs::write(output, &preview.after).map_err(io_error)?;
        staged = true;
    }
    Ok(staged.then_some(root))
}

fn text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

fn path_var(name: &str) -> Result<PathBuf, Error> {
    env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .ok_or_else(|| Error::Failed(format!("GitHub Actions did not set {name}")))
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "converts io::Error with Result::map_err"
)]
fn io_error(error: io::Error) -> Error {
    Error::Failed(format!(
        "GitHub Actions output could not be recorded: {error}"
    ))
}

fn write_json(directory: &Path, name: &str, data: &Value) -> Result<PathBuf, Error> {
    let path = directory.join(name);
    let file = fs::File::create(&path).map_err(io_error)?;
    serde_json::to_writer(file, data).map_err(|error| Error::Failed(error.to_string()))?;
    Ok(path)
}

fn write_summary(path: &Path, analysis: &Analysis) -> Result<(), Error> {
    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(io_error)?;
    writeln!(
        out,
        "## tinker\n\nCommand exit code: {}.\n",
        analysis.exit as u8
    )
    .map_err(io_error)?;
    if analysis.dropped != 0 {
        writeln!(
            out,
            "{} diagnostics exceeded the annotation limit.\n",
            analysis.dropped
        )
        .map_err(io_error)?;
    }
    if !analysis.text.is_empty() {
        writeln!(out, "<pre>{}</pre>", escape_html(&analysis.text)).map_err(io_error)?;
    }
    Ok(())
}

fn write_outputs(path: &Path, analysis: &Analysis) -> Result<(), Error> {
    let mut out = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(io_error)?;
    for (name, value) in [
        ("annotations", &analysis.annotations),
        ("sarif", &analysis.sarif),
        ("binary-fixes", &analysis.binary_fixes),
        ("review", &analysis.review),
    ] {
        if let Some(path) = value {
            let path = path.to_string_lossy();
            if path.contains(['\r', '\n']) {
                return Err(Error::Failed("an output path contains a line break".into()));
            }
            writeln!(out, "{name}={path}").map_err(io_error)?;
        }
    }
    writeln!(out, "exit-code={}", analysis.exit as u8).map_err(io_error)
}

fn escape_html(text: &str) -> String {
    // Mutant (`mutant_action_summary_unescaped`): interpret report text as summary markup.
    if cfg!(mutant = "mutant_action_summary_unescaped") {
        text.into()
    } else {
        text.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .chars()
            .filter(|ch| !ch.is_control() || matches!(ch, '\n' | '\t'))
            .collect()
    }
}

#[derive(Default)]
struct Bounded(Vec<u8>, bool);

impl Write for Bounded {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        let remaining = SUMMARY_LIMIT - self.0.len();
        self.1 |= bytes.len() > remaining;
        self.0
            .extend_from_slice(&bytes[..remaining.min(bytes.len())]);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests;
