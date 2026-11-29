//! The typed shader check shared by the CLI, MCP, and aggregate lint.

use std::path::PathBuf;

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Check, Command, Ctx, Diagnostic, Effect, Error, Location, Meta, Report, Scope, Severity,
};

use crate::compiler::{Compiler, IMPELLERC};
use crate::rules;
use crate::source::Source;

pub(crate) struct ShaderCheck;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {
    /// GLSL files or directories to inspect, or the whole workspace when omitted.
    #[arg(value_name = "PATH")]
    #[serde(default)]
    paths: Vec<PathBuf>,
    /// Run the native GLSL checks without using Flutter's shader compiler.
    #[arg(long)]
    #[serde(default)]
    static_only: bool,
}

impl Command for ShaderCheck {
    type Input = Input;
    type Output = Report;

    const META: Meta = Meta {
        path: &["shader", "check"],
        summary: "Check Flutter fragment shaders for portability and compilation errors",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[IMPELLERC.id],
        version: 1,
        examples: &["shader check assets", "shader check --static-only assets"],
    };

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Report, Error> {
        let files = ctx.walk(&input.paths, &["frag", "glsl"])?;
        let is_fragment = |path: &PathBuf| path.extension().is_some_and(|ext| ext == "frag");
        let compiler = (!input.static_only && files.iter().any(is_fragment))
            .then(|| Compiler::find(ctx))
            .transpose()?;
        let mut report = Report::default();
        for path in files {
            ctx.execution().check()?;
            let fragment = is_fragment(&path);
            match Source::read(ctx, path) {
                Ok(source) => {
                    rules::check(ctx, &source, &mut report.diagnostics);
                    if fragment && let Some(compiler) = &compiler {
                        compiler.check(ctx, &source.path, &mut report.diagnostics)?;
                    }
                }
                Err(error) => report.diagnostics.push(Diagnostic {
                    location: Location::File {
                        path: ctx.relative(&error.path),
                        span: error.span,
                    },
                    severity: Severity::Error,
                    code: "shader/read-source".into(),
                    message: error.message,
                    fix: None,
                    provenance: None,
                }),
            }
        }
        Ok(report)
    }
}

impl Check for ShaderCheck {
    fn input_for(scope: &Scope) -> Input {
        // The aggregate runs even in repositories without the Flutter SDK.
        Input {
            paths: scope.paths.clone(),
            static_only: true,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::Path;

    use tinker_core::{Exit, cli};

    use super::*;

    const RULES: &str = include_str!("../tests/fixtures/shader-check/portability/paint.frag");
    const CLEAN: &str = include_str!("../tests/fixtures/shader-check/clean/glow.frag");

    #[test]
    fn every_static_shader_rule_reports_the_offending_source() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("paint.frag"), RULES).unwrap();
        let ctx = Ctx::new(root.path(), Vec::new()).unwrap();
        let report = ShaderCheck
            .run(
                &ctx,
                Input {
                    paths: Vec::new(),
                    static_only: true,
                },
            )
            .unwrap();
        for (code, needle) in [
            ("uniform-type", "ivec2"),
            ("frag-coord", "gl_FragCoord"),
            ("dynamic-loop", "for ("),
            ("negative-pow", "signedValue, 2.0"),
            ("zero-normalize", "offset);"),
            ("zero-divisor", "divisor;"),
            ("playground-port", "iTime"),
            ("playground-port", "iResolution"),
            ("playground-port", "mainImage"),
            ("unwrapped-time", "uTime);"),
        ] {
            let offset = RULES.find(needle).unwrap();
            let prefix = &RULES[..offset];
            let line = prefix.matches('\n').count() + 1;
            let column = prefix.rsplit('\n').next().unwrap().chars().count() + 1;
            assert!(
                report.diagnostics.iter().any(|item| {
                    item.code == format!("shader/{code}")
                        && item.location.path() == "paint.frag"
                        && item.location.span().is_some_and(|span| {
                            span.start.line == line && span.start.column == column
                        })
                }),
                "missing {code} at {line}:{column}: {:?}",
                report.diagnostics
            );
        }
    }

    #[test]
    fn checked_operands_bounded_loops_and_wrapped_time_pass() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("glow.frag"), CLEAN).unwrap();
        let ctx = Ctx::new(root.path(), Vec::new()).unwrap();
        let report = ShaderCheck
            .run(
                &ctx,
                Input {
                    paths: Vec::new(),
                    static_only: true,
                },
            )
            .unwrap();
        assert!(report.diagnostics.is_empty(), "{:?}", report.diagnostics);
    }

    #[test]
    fn aggregate_check_includes_shader_static_findings() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("paint.frag"), RULES).unwrap();
        let (exit, output) = run(root.path(), &["check", "paint.frag"]);
        assert_eq!(exit, Exit::Findings, "{output}");
        assert!(output.contains("shader/uniform-type"), "{output}");
    }

    #[test]
    #[ignore = "requires Flutter's impellerc from the release gate"]
    fn real_impellerc_checks_all_targets_and_reports_source_locations() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("shader assets");
        fs::create_dir_all(dir.join("parts")).unwrap();
        fs::write(dir.join("clean.frag"), CLEAN).unwrap();
        let (exit, report) = run(
            root.path(),
            &["shader", "check", "shader assets/clean.frag"],
        );
        assert_eq!(exit, Exit::Success, "{report}");
        assert_eq!(report, "0 errors, 0 warnings\n");
        let header = "float colour() {\n    return missingColour;\n}\n";
        fs::write(dir.join("parts/colour.glsl"), header).unwrap();
        fs::write(
            dir.join("bad.frag"),
            "#version 460 core\n#include <flutter/runtime_effect.glsl>\n#include \"parts/colour.glsl\"\nout vec4 color;\nvoid main() { color = vec4(colour()); }\n",
        ).unwrap();
        let (exit, report) = run(root.path(), &["shader", "check", "shader assets/bad.frag"]);
        assert_eq!(exit, Exit::Findings, "{report}");
        for target in ["SkSL", "Metal", "OpenGLES", "OpenGLES3", "Vulkan"] {
            assert!(
                report
                    .lines()
                    .any(|line| line.contains("shader assets/parts/colour.glsl:2:1:")
                        && line.contains(&format!("[shader/compile]: {target}:"))
                        && line.contains("missingColour")),
                "missing {target} error for included source: {report}"
            );
        }
        fs::write(
            dir.join("target.frag"),
            "#version 460 core\nout vec4 color;\nvoid main() {\n#ifdef IMPELLER_TARGET_OPENGLES\n  color = vec4(glesOnly);\n#else\n  color = vec4(1.0);\n#endif\n}\n",
        ).unwrap();
        let (exit, report) = run(
            root.path(),
            &["shader", "check", "shader assets/target.frag"],
        );
        assert_eq!(exit, Exit::Findings, "{report}");
        let compilation: Vec<_> = report
            .lines()
            .filter(|line| line.contains("[shader/compile]"))
            .collect();
        assert_eq!(compilation.len(), 2, "{report}");
        for target in ["OpenGLES", "OpenGLES3"] {
            assert!(
                compilation.iter().any(|line| {
                    line.contains("shader assets/target.frag:5:1:")
                        && line.contains(&format!("[shader/compile]: {target}:"))
                }),
                "missing the target-specific {target} error: {report}"
            );
        }
    }

    fn run(root: &Path, args: &[&str]) -> (Exit, String) {
        let registry = tinker_testkit::registry(crate::register);
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut command = vec!["tinker", "--root", root.to_str().unwrap()];
        command.extend_from_slice(args);
        let exit = cli::run(&registry, command, &mut stdout, &mut stderr);
        stdout.extend(stderr);
        (exit, String::from_utf8(stdout).unwrap())
    }
}
