//! Invoke the Flutter SDK's shader compiler once for each supported runtime target.

use std::ffi::OsString;
use std::fs::File;
use std::io::{self, Read as _};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::thread;
use std::time::{Duration, Instant};

use tinker_core::{Ctx, Diagnostic, Error, Location, Position, Program, Severity, Span};

const COMPILATION_TIMEOUT: Duration = Duration::from_secs(60);
const OUTPUT_LIMIT: u64 = 256 * 1024;

pub(crate) const IMPELLERC: Program = Program {
    id: "impellerc",
    names: &[
        "impellerc",
        #[cfg(target_os = "macos")]
        "cache/artifacts/engine/darwin-x64/impellerc",
        #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
        "cache/artifacts/engine/darwin-arm64/impellerc",
        #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
        "cache/artifacts/engine/linux-x64/impellerc",
        #[cfg(all(target_os = "linux", target_arch = "aarch64"))]
        "cache/artifacts/engine/linux-arm64/impellerc",
        #[cfg(all(target_os = "linux", target_arch = "riscv64"))]
        "cache/artifacts/engine/linux-riscv64/impellerc",
        #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
        "cache/artifacts/engine/windows-x64/impellerc.exe",
        #[cfg(all(target_os = "windows", target_arch = "aarch64"))]
        "cache/artifacts/engine/windows-arm64/impellerc.exe",
    ],
    version_args: &["--version"],
    version_pattern: r"(?i)impellerc\s+(\d+\.\d+\.\d+(?:-[\w.]+)?)",
    known_good: ">=3.47.9, <4",
    install: "Install the Flutter SDK, add its bin directory to PATH, and run flutter precache \
              to fetch impellerc: https://docs.flutter.dev/get-started/install",
};

#[derive(Clone, Copy)]
struct Target {
    name: &'static str,
    flag: &'static str,
}

const TARGETS: &[Target] = &[
    Target {
        name: "SkSL",
        flag: "--sksl",
    },
    Target {
        name: "Metal",
        flag: "--runtime-stage-metal",
    },
    Target {
        name: "OpenGLES",
        flag: "--runtime-stage-gles",
    },
    Target {
        name: "OpenGLES3",
        flag: "--runtime-stage-gles3",
    },
    Target {
        name: "Vulkan",
        flag: "--runtime-stage-vulkan",
    },
];

fn targets() -> &'static [Target] {
    // Mutant (`mutant_shader_compiles_only_sksl`): never invoke an Impeller target.
    if cfg!(mutant = "mutant_shader_compiles_only_sksl") {
        &TARGETS[..1]
    } else {
        TARGETS
    }
}

pub(crate) struct Compiler {
    executable: PathBuf,
    library: PathBuf,
    scratch: tempfile::TempDir,
}

impl Compiler {
    pub(crate) fn find(ctx: &Ctx) -> Result<Self, Error> {
        let found = ctx.program(IMPELLERC.id)?;
        // The shader library follows the real executable when PATH contains a symlink.
        let mut library = found.path.with_file_name("shader_lib");
        if !library.is_dir()
            && let Ok(path) = found.path.canonicalize()
        {
            library = path.with_file_name("shader_lib");
        }
        let scratch = tempfile::tempdir().map_err(|error| {
            Error::Failed(format!(
                "could not create a temporary shader compiler directory: {error}"
            ))
        })?;
        Ok(Self {
            executable: found.path,
            library,
            scratch,
        })
    }

    pub(crate) fn check(
        &self,
        ctx: &Ctx,
        path: &Path,
        diagnostics: &mut Vec<Diagnostic>,
    ) -> Result<(), Error> {
        let absolute = ctx.resolve(path, tinker_core::Access::Read)?;
        for &target in targets() {
            ctx.execution().check()?;
            let command = self.command(&absolute, target);
            let (status, output) = self.run(ctx, command)?;
            let found = messages(ctx, path, &output, target, status.success());
            diagnostics.extend(found);
        }
        Ok(())
    }

    fn command(&self, source: &Path, target: Target) -> Command {
        let mut command = Command::new(&self.executable);
        command
            .current_dir(self.scratch.path())
            .args([
                target.flag,
                "--iplr",
                "--verbose",
                "--input-type=frag",
                "--sl=stage.iplr",
                "--spirv=stage.spirv",
            ])
            .arg(path_arg("--input=", source));
        if let Some(parent) = source.parent() {
            command.arg(path_arg("--include=", parent));
        }
        command.arg(path_arg("--include=", &self.library));
        command
    }

    fn run(&self, ctx: &Ctx, mut command: Command) -> Result<(ExitStatus, String), Error> {
        let failure = |error: io::Error| Error::Failed(format!("could not run impellerc: {error}"));
        let stdout = self.scratch.path().join("stdout.log");
        let stderr = self.scratch.path().join("stderr.log");
        let mut child = command
            .stdin(Stdio::null())
            .stdout(File::create(&stdout).map_err(failure)?)
            .stderr(File::create(&stderr).map_err(failure)?)
            .spawn()
            .map_err(failure)?;
        let deadline = Instant::now() + COMPILATION_TIMEOUT;
        let status = loop {
            let result = ctx.execution().check().and_then(|()| {
                child.try_wait().map_err(failure).and_then(|status| {
                    if status.is_none() && Instant::now() >= deadline {
                        Err(Error::Failed(
                            "impellerc exceeded its 60-second deadline".into(),
                        ))
                    } else {
                        Ok(status)
                    }
                })
            });
            match result {
                Ok(Some(status)) => break status,
                Ok(None) => thread::sleep(Duration::from_millis(10)),
                Err(error) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(error);
                }
            }
        };
        let mut bytes = Vec::new();
        for path in [stderr, stdout] {
            File::open(path)
                .map_err(failure)?
                .take(OUTPUT_LIMIT)
                .read_to_end(&mut bytes)
                .map_err(failure)?;
            bytes.push(b'\n');
        }
        Ok((status, String::from_utf8_lossy(&bytes).into_owned()))
    }
}

fn path_arg(key: &str, path: &Path) -> OsString {
    let mut argument = OsString::from(key);
    argument.push(path);
    argument
}

fn messages(
    ctx: &Ctx,
    shader: &Path,
    output: &str,
    target: Target,
    success: bool,
) -> Vec<Diagnostic> {
    let diagnostic = |path: &Path, span: Option<Span>, severity, message: &str| Diagnostic {
        location: Location::File {
            path: ctx.relative(path),
            span,
        },
        severity,
        code: "shader/compile".into(),
        message: format!("{}: {message}", target.name),
        fix: None,
        provenance: Some("impellerc".into()),
    };
    let mut diagnostics = Vec::new();
    for line in output.lines() {
        if let Some((location, severity, message)) = compiler_line(line) {
            let path = compiler_path(ctx, shader, location.0);
            diagnostics.push(diagnostic(&path, Some(location.1), severity, message));
        }
    }
    if !success
        && !diagnostics
            .iter()
            .any(|item| item.severity == Severity::Error)
    {
        let message = output
            .lines()
            .rev()
            .map(str::trim)
            .find(|line| {
                line.starts_with("error:")
                    || line.contains(" failed")
                        && !line.starts_with("Compilation failed for target")
            })
            .or_else(|| output.lines().map(str::trim).find(|line| !line.is_empty()))
            .unwrap_or("compiler exited without a diagnostic");
        diagnostics.push(diagnostic(shader, None, Severity::Error, message));
    }
    diagnostics
}

fn compiler_path(ctx: &Ctx, shader: &Path, location: &str) -> PathBuf {
    let path = Path::new(location.trim_matches('"'));
    if path.is_absolute() || path == shader {
        return path.to_owned();
    }
    let candidate = shader.with_file_name(path);
    if ctx.root().join(&candidate).is_file() {
        candidate
    } else {
        path.to_owned()
    }
}

fn compiler_line(line: &str) -> Option<((&str, Span), Severity, &str)> {
    let (location, severity, message) = if let Some((loc, msg)) = line.split_once(": error: ") {
        (loc, Severity::Error, msg)
    } else {
        let (loc, msg) = line.split_once(": warning: ")?;
        (loc, Severity::Warning, msg)
    };
    let (path, last) = location.rsplit_once(':')?;
    let last: usize = last.parse().ok()?;
    let (path, line, column) = path
        .rsplit_once(':')
        .and_then(|(path, line)| Some((path, line.parse::<usize>().ok()?, last)))
        .unwrap_or((path, last, 1));
    if line == 0 || column == 0 {
        return None;
    }
    // Mutant (`mutant_shader_compiler_line_lost`): discard the source line from compiler errors.
    let line = if cfg!(mutant = "mutant_shader_compiler_line_lost") {
        1
    } else {
        line
    };
    let start = Position { line, column };
    Some(((path, Span { start, end: start }), severity, message))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_flutter_runtime_target_is_selected() {
        assert_eq!(
            targets()
                .iter()
                .map(|target| target.flag)
                .collect::<Vec<_>>(),
            [
                "--sksl",
                "--runtime-stage-metal",
                "--runtime-stage-gles",
                "--runtime-stage-gles3",
                "--runtime-stage-vulkan"
            ]
        );
    }

    #[test]
    fn compiler_diagnostics_keep_include_paths_lines_and_columns() {
        let ((path, span), severity, message) =
            compiler_line("C:\\shader assets\\helpers.glsl:12:8: error: invalid input").unwrap();
        assert_eq!(path, "C:\\shader assets\\helpers.glsl");
        assert_eq!(
            span.start,
            Position {
                line: 12,
                column: 8
            }
        );
        assert_eq!(severity, Severity::Error);
        assert_eq!(message, "invalid input");
        let ((path, span), severity, _) =
            compiler_line("main.frag:34: warning: precision").unwrap();
        assert_eq!(path, "main.frag");
        assert_eq!(
            span.start,
            Position {
                line: 34,
                column: 1
            }
        );
        assert_eq!(severity, Severity::Warning);
        assert!(compiler_line("error: 5: generated SkSL error").is_none());
    }
}
