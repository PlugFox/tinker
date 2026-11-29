//! Run the optional Khronos validator with workspace-approved resource bytes.

use std::collections::HashSet;
use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use serde::Deserialize;
use tinker_core::{Ctx, Error, Program, Severity};

use super::{Findings, values};
use crate::model::Model;

pub(super) const GLTF_VALIDATOR: Program = Program {
    id: "gltf_validator",
    names: &["gltf_validator"],
    version_args: &["-h"],
    version_pattern: r"glTF 2\.0 Validator, version (\d+\.\d+\.\d+(?:-[\w.]+)?)",
    known_good: ">=2.0.0-dev.3.10, <3",
    install: "download the Khronos glTF-Validator release for your platform from https://github.com/KhronosGroup/glTF-Validator/releases and add gltf_validator to PATH",
};

const TIMEOUT: Duration = Duration::from_secs(60);
const MAX_REPORT_BYTES: u64 = 8 * 1024 * 1024;

pub(super) fn check(
    ctx: &Ctx,
    validator: &Path,
    path: &Path,
    model: Option<&Model>,
    findings: &mut Findings<'_>,
) -> Result<(), Error> {
    let staging = tempfile::tempdir().map_err(failed)?;
    let glb = path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("glb"));
    let filename = if glb { "asset.glb" } else { "asset.gltf" };
    let original = staging.path().join(filename);
    let rewritten = if let Some(model) = model {
        fs::write(&original, &model.original).map_err(failed)?;
        stage_resources(ctx, model, staging.path(), filename, findings)?
    } else {
        fs::write(&original, ctx.read(path)?).map_err(failed)?;
        None
    };
    // The original byte stream retains URI syntax, GLB chunk layout and JSON diagnostics.
    let mut issues = run(
        ctx,
        validator,
        &original,
        model.is_some() && rewritten.is_none(),
    )?;
    if let Some(asset) = rewritten {
        let checked = run(ctx, validator, &asset, true)?;
        issues.messages.extend(checked.messages);
        issues.truncated |= checked.truncated;
    }
    issues.emit(findings);
    Ok(())
}

fn stage_resources(
    ctx: &Ctx,
    model: &Model,
    staging: &Path,
    filename: &str,
    findings: &mut Findings<'_>,
) -> Result<Option<PathBuf>, Error> {
    let mut external = Vec::new();
    for collection in ["buffers", "images"] {
        for (index, item) in values(&model.json[collection]).enumerate() {
            if let Some(uri) = item["uri"].as_str()
                && !uri
                    .split_once(':')
                    .is_some_and(|(scheme, _)| scheme.eq_ignore_ascii_case("data"))
            {
                external.push((collection, index, uri));
            }
        }
    }
    if external.is_empty() {
        return Ok(None);
    }
    let staged = staging.join("resources");
    fs::create_dir(&staged).map_err(failed)?;
    let mut json = model.json.clone();
    for (collection, index, uri) in external {
        ctx.execution().check()?;
        let extension = uri
            .rsplit_once('.')
            .map(|(_, extension)| extension)
            .filter(|extension| {
                extension.len() <= 8 && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
            })
            .unwrap_or("bin");
        let name = format!("{collection}-{index}.{extension}");
        match model.resource(ctx, uri) {
            Ok(bytes) => fs::write(staged.join(&name), bytes).map_err(failed)?,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => findings.pointer(
                format!("/{collection}/{index}/uri"),
                Severity::Error,
                "validator-resource",
                format!("could not stage an external validator resource: {error}"),
            ),
        }
        json[collection][index]["uri"] = name.into();
    }
    let json = serde_json::to_vec(&json).map_err(failed)?;
    let asset = staged.join(filename);
    let bytes = if model.is_glb {
        replace_glb_json(&model.original, json)?
    } else {
        json
    };
    fs::write(&asset, bytes).map_err(failed)?;
    Ok(Some(asset))
}

fn replace_glb_json(original: &[u8], mut json: Vec<u8>) -> Result<Vec<u8>, Error> {
    // Model already verified the GLB header and chunk bounds. Preserve BIN and extension chunks.
    let old_length = u32::from_le_bytes(original[12..16].try_into().unwrap()) as usize;
    let tail = &original[20 + old_length..];
    let padded = json.len().next_multiple_of(4);
    json.resize(padded, b' ');
    let total_length = u32::try_from(20 + padded + tail.len()).map_err(failed)?;
    let json_length = u32::try_from(padded).map_err(failed)?;
    let mut glb = Vec::with_capacity(total_length as usize);
    glb.extend_from_slice(&original[..8]);
    glb.extend_from_slice(&total_length.to_le_bytes());
    glb.extend_from_slice(&json_length.to_le_bytes());
    glb.extend_from_slice(b"JSON");
    glb.extend_from_slice(&json);
    glb.extend_from_slice(tail);
    Ok(glb)
}

fn run(ctx: &Ctx, validator: &Path, asset: &Path, resources: bool) -> Result<Issues, Error> {
    ctx.execution().check()?;
    let stdout = tempfile::NamedTempFile::new().map_err(failed)?;
    let stderr = tempfile::NamedTempFile::new().map_err(failed)?;
    let flag = if resources {
        "--validate-resources"
    } else {
        "--no-validate-resources"
    };
    let mut child = Command::new(validator)
        .args(["--stdout", "--no-write-timestamp", "--absolute-path", flag])
        .arg(asset)
        .current_dir(asset.parent().unwrap())
        .stdin(Stdio::null())
        .stdout(Stdio::from(stdout.reopen().map_err(failed)?))
        .stderr(Stdio::from(stderr.reopen().map_err(failed)?))
        .spawn()
        .map_err(failed)?;
    let result = wait(ctx, &mut child);
    let status = result.inspect_err(|_| {
        let _ = child.kill();
        let _ = child.wait();
    })?;
    let output = read_output(stdout.as_file(), MAX_REPORT_BYTES + 1)?;
    if output.len() as u64 > MAX_REPORT_BYTES {
        return Err(failed("validation report exceeds 8 MiB"));
    }
    match serde_json::from_slice::<ValidatorReport>(&output) {
        Ok(report) if status.success() || report.issues.num_errors > 0 => Ok(report.issues),
        response => {
            let stderr = read_output(stderr.as_file(), 4096)?;
            let stderr = String::from_utf8_lossy(&stderr);
            let reason = response
                .err()
                .map_or_else(|| status.to_string(), |error| error.to_string());
            Err(failed(format!(
                "invalid report ({reason}). {}",
                stderr.trim()
            )))
        }
    }
}

fn wait(ctx: &Ctx, child: &mut Child) -> Result<ExitStatus, Error> {
    let deadline = Instant::now() + TIMEOUT;
    loop {
        ctx.execution().check()?;
        if let Some(status) = child.try_wait().map_err(failed)? {
            return Ok(status);
        }
        if Instant::now() >= deadline {
            return Err(failed("validation exceeded 60 seconds"));
        }
        thread::sleep(Duration::from_millis(10));
    }
}

fn read_output(file: &fs::File, limit: u64) -> Result<Vec<u8>, Error> {
    let mut output = Vec::new();
    file.take(limit).read_to_end(&mut output).map_err(failed)?;
    Ok(output)
}

fn failed(error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("gltf_validator: {error}"))
}

#[derive(Deserialize)]
struct ValidatorReport {
    issues: Issues,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Issues {
    num_errors: usize,
    messages: Vec<Message>,
    #[serde(default)]
    truncated: bool,
}

impl Issues {
    fn emit(&self, findings: &mut Findings<'_>) {
        // Mutant (`mutant_gltf_validator_findings_ignored`): discard official validation findings.
        if cfg!(mutant = "mutant_gltf_validator_findings_ignored") {
            return;
        }
        let mut seen = HashSet::new();
        for message in &self.messages {
            if seen.insert(message) {
                message.emit(findings);
            }
        }
        if self.truncated {
            findings.file(
                Severity::Warning,
                "validator-truncated",
                "the validator stopped after reaching its issue limit".into(),
            );
        }
    }
}

#[derive(Deserialize, PartialEq, Eq, Hash)]
struct Message {
    code: String,
    severity: u8,
    message: String,
    pointer: Option<String>,
    offset: Option<u64>,
}

impl Message {
    fn emit(&self, findings: &mut Findings<'_>) {
        let severity = match self.severity {
            0 => Severity::Error,
            1 => Severity::Warning,
            _ => Severity::Info,
        };
        let code = format!("validator/{}", self.code);
        let message = match self.offset {
            Some(offset) => format!("{} (byte {offset})", self.message),
            None => self.message.clone(),
        };
        if let Some(pointer) = &self.pointer {
            findings.pointer(pointer.clone(), severity, &code, message);
        } else {
            findings.file(severity, &code, message);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tinker_core::Location;

    #[test]
    fn official_messages_keep_codes_severity_and_pointers() {
        let report: ValidatorReport = serde_json::from_str(r#"{"issues":{"numErrors":1,"messages":[{"code":"ACCESSOR_INVALID_FLOAT","message":"invalid float value","severity":0,"pointer":"/accessors/0"}]}}"#).unwrap();
        let mut diagnostics = Vec::new();
        report.issues.emit(&mut Findings {
            path: "asset.glb",
            diagnostics: &mut diagnostics,
        });
        assert_eq!(diagnostics.len(), 1);
        let actual = &diagnostics[0];
        assert_eq!(actual.code, "gltf/validator/ACCESSOR_INVALID_FLOAT");
        assert_eq!(actual.severity, Severity::Error);
        assert!(
            matches!(&actual.location, Location::Pointer { path, pointer } if path == "asset.glb" && pointer == "/accessors/0")
        );
    }
}
