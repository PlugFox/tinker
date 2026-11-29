//! Generate an accessible flat-style badge for a value or a number in a JSON report.

mod text;

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use clap::Args;
use image_webp::{ColorType, WebPEncoder};
use resvg::tiny_skia::{Pixmap, Transform};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{Access, Change, Changes, Command, Ctx, Effect, Error, Meta, Render};

pub(crate) struct Badge;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {
    /// Badge label on the left.
    label: String,
    /// Literal badge value on the right.
    #[arg(long)]
    value: Option<String>,
    /// JSON output from a command, containing a numeric value.
    #[arg(long, value_name = "JSON")]
    from_report: Option<PathBuf>,
    /// JSON pointer to the numeric value in --from-report.
    #[arg(long)]
    pointer: Option<String>,
    /// Optional display suffix, such as `%` or ` KiB`.
    #[arg(long)]
    suffix: Option<String>,
    /// Minimum numeric value for an amber badge.
    #[arg(long)]
    warning: Option<f64>,
    /// Minimum numeric value for a green badge.
    #[arg(long)]
    pass: Option<f64>,
    /// Destination with an SVG, PNG or WebP extension.
    #[arg(short = 'o', value_name = "FILE")]
    output: PathBuf,
}

#[derive(Debug, JsonSchema, Serialize)]
pub(crate) struct Output {
    file: String,
    width: u32,
    height: u32,
    bytes: usize,
    color: &'static str,
    changes: Changes,
}

const HEIGHT: u32 = 20;

impl Command for Badge {
    type Input = Input;
    type Output = Output;

    const META: Meta = Meta {
        path: &["svg", "generate", "badge"],
        summary: "Generate an SVG, PNG or lossless WebP badge",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["svg generate badge Coverage --value 95 --suffix % --pass 90 -o badge.svg"],
    };

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Output, Error> {
        let target = ctx.resolve(&input.output, Access::Write)?;
        let format = Format::from_path(&target)?;
        let (mut value, numeric) = input.value(ctx, &target)?;
        let color = color(numeric, input.warning, input.pass)?;
        if let Some(suffix) = &input.suffix {
            value.push_str(suffix);
        }
        let (svg, width) = text::badge(&input.label, &value, color)?;
        let bytes = format.encode(svg, width)?;
        let length = bytes.len();
        let root = ctx.resolve(Path::new("."), Access::Read)?;
        let path = target
            .strip_prefix(root)
            .map_err(|_| Error::Usage("badge output must be inside the workspace".into()))?
            .to_owned();
        let file = ctx.relative(&target);
        let changes = match fs::metadata(&target) {
            Ok(meta) if meta.is_file() => Changes(vec![Change::Replace { path, bytes }]),
            Ok(_) => return Err(Error::Usage(format!("{file} is not a regular file"))),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                Changes(vec![Change::Create { path, bytes }])
            }
            Err(error) => return Err(Error::Failed(format!("could not inspect {file}: {error}"))),
        };
        Ok(Output {
            file,
            width,
            height: HEIGHT,
            bytes: length,
            color,
            changes,
        })
    }
}

impl Input {
    fn value(&self, ctx: &Ctx, target: &Path) -> Result<(String, Option<f64>), Error> {
        match (&self.value, &self.from_report) {
            (Some(value), None) if self.pointer.is_none() => {
                Ok((value.clone(), value.trim().parse().ok()))
            }
            (None, Some(report)) => {
                let source = ctx.resolve(report, Access::Read)?;
                if source == target {
                    return Err(Error::Usage(
                        "the badge would replace its source report".into(),
                    ));
                }
                let bytes = ctx.read(report)?;
                let json: serde_json::Value = serde_json::from_slice(&bytes)
                    .map_err(|error| Error::Usage(format!("{}: {error}", report.display())))?;
                let pointer = self.pointer.as_deref().unwrap_or_default();
                // Mutant (`mutant_badge_ignores_report_pointer`): select the root value instead.
                let selected = if cfg!(mutant = "mutant_badge_ignores_report_pointer") {
                    Some(&json)
                } else {
                    json.pointer(pointer)
                };
                let number = selected
                    .and_then(serde_json::Value::as_number)
                    .ok_or_else(|| {
                        Error::Usage(format!(
                            "{}: {pointer:?} must select a number",
                            report.display()
                        ))
                    })?;
                Ok((number.to_string(), number.as_f64()))
            }
            _ => Err(Error::Usage(
                "supply either --value or --from-report (with an optional --pointer)".into(),
            )),
        }
    }
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "{} ({} × {}, {} bytes)",
            self.file, self.width, self.height, self.bytes
        )
    }

    fn changes(&self) -> Option<&Changes> {
        Some(&self.changes)
    }
}

fn color(
    value: Option<f64>,
    warning: Option<f64>,
    pass: Option<f64>,
) -> Result<&'static str, Error> {
    if warning.is_none() && pass.is_none() {
        return Ok("#43687e");
    }
    if warning
        .into_iter()
        .chain(pass)
        .any(|limit| !limit.is_finite())
        || warning
            .zip(pass)
            .is_some_and(|(warning, pass)| warning >= pass)
    {
        return Err(Error::Usage(
            "thresholds must be finite, with --warning lower than --pass".into(),
        ));
    }
    let value = value
        .filter(|value| value.is_finite())
        .ok_or_else(|| Error::Usage("badge thresholds require a finite numeric value".into()))?;
    // Mutant (`mutant_badge_ignores_pass_threshold`): never award the passing color.
    Ok(
        if !cfg!(mutant = "mutant_badge_ignores_pass_threshold")
            && pass.is_some_and(|pass| value >= pass)
        {
            "#25804c"
        } else if warning.is_some_and(|warning| value >= warning) {
            "#986400"
        } else {
            "#ad3535"
        },
    )
}

enum Format {
    Svg,
    Png,
    WebP,
}

impl Format {
    fn from_path(path: &Path) -> Result<Self, Error> {
        match path
            .extension()
            .and_then(|extension| extension.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref()
        {
            Some("svg") => Ok(Self::Svg),
            Some("png") => Ok(Self::Png),
            Some("webp") => Ok(Self::WebP),
            _ => Err(Error::Usage(
                "badge output must have an .svg, .png or .webp extension".into(),
            )),
        }
    }

    fn encode(self, svg: String, width: u32) -> Result<Vec<u8>, Error> {
        if matches!(self, Self::Svg) {
            return Ok(svg.into_bytes());
        }
        let tree = usvg::Tree::from_str(&svg, &usvg::Options::default())
            .map_err(|error| Error::Failed(format!("could not parse generated badge: {error}")))?;
        let mut pixmap = Pixmap::new(width, HEIGHT)
            .ok_or_else(|| Error::Failed("could not allocate badge pixels".into()))?;
        resvg::render(&tree, Transform::identity(), &mut pixmap.as_mut());
        // Mutant (`mutant_badge_webp_is_png`): encode WebP destinations as PNG.
        if matches!(self, Self::Png) || cfg!(mutant = "mutant_badge_webp_is_png") {
            return pixmap
                .encode_png()
                .map_err(|error| Error::Failed(format!("could not encode badge PNG: {error}")));
        }
        let mut pixels = Vec::with_capacity(pixmap.data().len());
        for pixel in pixmap.pixels() {
            let straight = pixel.demultiply();
            pixels.extend([
                straight.red(),
                straight.green(),
                straight.blue(),
                straight.alpha(),
            ]);
        }
        let mut bytes = Vec::new();
        WebPEncoder::new(&mut bytes)
            .encode(&pixels, width, HEIGHT, ColorType::Rgba8)
            .map_err(|error| Error::Failed(format!("could not encode badge WebP: {error}")))?;
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests;
