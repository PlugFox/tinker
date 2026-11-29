//! Arguments and output for the Flutter painter generator.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Access, Change, Changes, Command, CommandConfig, Ctx, Diagnostic, Effect, Error, Location,
    Meta, Render, Report, Severity,
};

use crate::emit;

pub(crate) struct Svg2Canvas;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {
    /// SVG to read.
    #[arg(value_name = "SVG")]
    svg: PathBuf,
    /// Dart file to write.
    #[arg(short = 'o', value_name = "DART")]
    output: PathBuf,
    /// Override the generated Dart class name.
    #[arg(long, value_name = "NAME")]
    class: Option<String>,
    /// Decimal places for coordinates.
    #[arg(long, value_name = "N", default_value_t = default_precision())]
    #[serde(default = "default_precision")]
    precision: u8,
}

const fn default_precision() -> u8 {
    2
}

#[derive(Deserialize, JsonSchema)]
#[serde(default)]
struct Settings {
    /// Override the generated Dart class name.
    class: Option<String>,
    /// Decimal places for coordinates.
    precision: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            class: None,
            precision: default_precision(),
        }
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub(crate) struct Svg2CanvasOutput {
    file: String,
    class: String,
    paths: usize,
    bytes: usize,
    warnings: Report,
    changes: Changes,
}

impl Command for Svg2Canvas {
    type Input = Input;
    type Output = Svg2CanvasOutput;

    const META: Meta = Meta {
        path: &["flutter", "generate", "svg2canvas"],
        summary: "Turn an SVG into a Flutter CustomPainter",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["flutter generate svg2canvas icon.svg -o lib/icon_painter.dart"],
    };

    fn config() -> Option<CommandConfig> {
        Some(CommandConfig::new::<Settings>(&["class", "precision"]))
    }

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Svg2CanvasOutput, Error> {
        let source = ctx.resolve(&input.svg, Access::Read)?;
        let target = ctx.resolve(&input.output, Access::Write)?;
        if target == source {
            return Err(Error::Usage(format!(
                "{} would replace the input SVG",
                target.display()
            )));
        }
        let root = ctx.resolve(Path::new("."), Access::Read)?;
        let path = target
            .strip_prefix(root)
            .map_err(|_| {
                Error::Usage(format!(
                    "{} has no workspace-relative path",
                    target.display()
                ))
            })?
            .to_owned();
        let file = ctx.relative(&target);
        let class = class_name(&input.svg, input.class.as_deref())?;
        let svg = fs::read_to_string(&source).map_err(|error| {
            Error::Failed(format!("could not read {}: {error}", input.svg.display()))
        })?;
        let invocation = invocation(&input, &file);
        let generated =
            emit::render(&svg, &class, &invocation, input.precision).map_err(|error| {
                Error::Failed(format!(
                    "could not convert {}: {error}",
                    input.svg.display()
                ))
            })?;
        let diagnostics = generated
            .omissions
            .into_iter()
            .map(|omission| Diagnostic {
                location: Location::File {
                    path: ctx.relative(&source),
                    span: None,
                },
                severity: Severity::Warning,
                code: omission.feature.code(),
                message: format!(
                    "Skipped {} using an unsupported {}",
                    omission.element,
                    omission.feature.name()
                ),
                fix: None,
                provenance: None,
            })
            .collect();
        let bytes = generated.dart.into_bytes();
        let length = bytes.len();
        let change = match fs::metadata(&target) {
            Ok(metadata) if metadata.is_file() => Change::Replace { path, bytes },
            Ok(_) => return Err(Error::Usage(format!("{file} is not a regular file"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Change::Create { path, bytes },
            Err(error) => return Err(Error::Failed(format!("could not inspect {file}: {error}"))),
        };
        Ok(Svg2CanvasOutput {
            file,
            class,
            paths: generated.paths,
            bytes: length,
            warnings: Report { diagnostics },
            changes: Changes(vec![change]),
        })
    }
}

impl Render for Svg2CanvasOutput {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        let unit = if self.bytes < 1024 {
            format!("{} bytes", self.bytes)
        } else {
            #[expect(
                clippy::cast_precision_loss,
                reason = "the displayed size is approximate"
            )]
            let kibibytes = self.bytes as f64 / 1024.0;
            format!("{kibibytes:.1} KiB")
        };
        let paths = if self.paths == 1 { "path" } else { "paths" };
        writeln!(
            out,
            "{}: {}, {} {paths}, {unit}",
            self.file, self.class, self.paths
        )?;
        if !self.warnings.diagnostics.is_empty() {
            self.warnings.render(out)?;
        }
        Ok(())
    }

    fn changes(&self) -> Option<&Changes> {
        Some(&self.changes)
    }
}

fn class_name(svg: &Path, explicit: Option<&str>) -> Result<String, Error> {
    if let Some(name) = explicit {
        let mut chars = name.chars();
        let valid = chars
            .next()
            .is_some_and(|c| c == '_' || c.is_ascii_alphabetic())
            && chars.all(|c| c == '_' || c.is_ascii_alphanumeric())
            && !DART_KEYWORDS
                .split_ascii_whitespace()
                .any(|keyword| keyword == name)
            && !matches!(name, "ui" | "CustomPainter" | "Float64List");
        return if valid {
            Ok(name.to_owned())
        } else {
            Err(Error::Usage(format!(
                "{name:?} is not a valid painter class name"
            )))
        };
    }

    let stem = svg.file_stem().unwrap_or_default().to_string_lossy();
    let mut class = String::new();
    for word in stem
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|word| !word.is_empty())
    {
        let mut chars = word.chars();
        class.push(chars.next().expect("nonempty word").to_ascii_uppercase());
        if word.bytes().any(|byte| byte.is_ascii_lowercase()) {
            class.push_str(chars.as_str());
        } else {
            class.extend(chars.map(|c| c.to_ascii_lowercase()));
        }
    }
    if class.is_empty() || class.starts_with(|c: char| c.is_ascii_digit()) {
        class.insert_str(0, "Svg");
    }
    class.push_str("Painter");
    Ok(class)
}

const DART_KEYWORDS: &str = "\
    abstract as assert async augment await base break case catch class const continue covariant \
    default deferred do dynamic else enum export extends extension external factory false final \
    finally for Function get hide if implements import in interface is late library mixin new \
    null of on operator part required rethrow return sealed set show static super switch sync \
    this throw true try type typedef var void when while with yield";

fn invocation(input: &Input, file: &str) -> String {
    use std::fmt::Write as _;

    let source = input
        .svg
        .to_string_lossy()
        .replace(std::path::MAIN_SEPARATOR, "/");
    let mut line = format!(
        "tinker flutter generate svg2canvas {} -o {}",
        shell_word(&source),
        shell_word(file)
    );
    if let Some(class) = &input.class {
        let _ = write!(line, " --class {}", shell_word(class));
    }
    if input.precision != default_precision() {
        let _ = write!(line, " --precision {}", input.precision);
    }
    line
}

fn shell_word(value: &str) -> String {
    if value
        .bytes()
        .all(|byte| byte.is_ascii_alphanumeric() || b"./_:-".contains(&byte))
    {
        return value.to_owned();
    }
    let escaped = value
        .replace('\'', "'\\''")
        .replace('\n', "\\n")
        .replace('\r', "\\r");
    format!("'{escaped}'")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_class_name_comes_from_the_file() {
        assert_eq!(
            class_name(Path::new("icon_home.svg"), None).unwrap(),
            "IconHomePainter"
        );
        assert_eq!(
            class_name(Path::new("3d-box.svg"), None).unwrap(),
            "Svg3dBoxPainter"
        );
        assert_eq!(
            class_name(Path::new("icon_home.svg"), Some("Logo")).unwrap(),
            "Logo"
        );
        assert!(matches!(
            class_name(Path::new("icon.svg"), Some("class")),
            Err(Error::Usage(_))
        ));
        assert_eq!(
            class_name(Path::new("icon.svg"), Some("Canvas")).unwrap(),
            "Canvas"
        );
        for name in ["CustomPainter", "Float64List", "ui"] {
            assert!(matches!(
                class_name(Path::new("icon.svg"), Some(name)),
                Err(Error::Usage(_))
            ));
        }
    }
}
