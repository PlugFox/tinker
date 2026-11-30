//! Plan raster atlas pages and a versioned manifest for Flutter drawAtlas.

mod files;
mod layout;
mod sprites;
#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::path::PathBuf;

use clap::{Args, ValueEnum};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{Changes, Command, CommandConfig, Ctx, Effect, Error, Meta, Render};

const MAX_SIDE: u32 = 4096;
const MAX_BORDER: u32 = 64;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MANIFEST_VERSION: u8 = 1;
// One job holds sprite pixels, codec scratch space and the encoded pages it proposes.
const WORKING_BYTES: u64 = 256 * 1024 * 1024;

pub(crate) struct ImageAtlas;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Input {
    /// Sprite files or directories in the workspace.
    #[arg(required = true, value_name = "PATH")]
    #[schemars(length(min = 1))]
    paths: Vec<PathBuf>,
    /// Directory for atlas.json and its page images.
    #[arg(short, long, value_name = "DIR")]
    output: PathBuf,
    /// Lossless encoding for atlas pages.
    #[arg(long, value_enum, default_value = "png")]
    #[serde(default)]
    page_format: PageFormat,
    /// Maximum width or height of a page in pixels.
    #[arg(long, default_value_t = default_max_size())]
    #[schemars(range(min = 1, max = 4096))]
    #[serde(default = "default_max_size")]
    max_size: u32,
    /// Transparent pixels around each sprite and its extruded edges.
    #[arg(long, default_value_t = default_padding())]
    #[schemars(range(max = 64))]
    #[serde(default = "default_padding")]
    padding: u32,
    /// Pixels of copied color and alpha along each sprite edge.
    #[arg(long, default_value_t = default_extrude())]
    #[schemars(range(max = 64))]
    #[serde(default = "default_extrude")]
    extrude: u32,
    /// Round each page dimension up to a power of two within the size limit.
    #[arg(long, action = clap::ArgAction::Set, num_args = 0..=1,
          require_equals = true, default_missing_value = "true", default_value_t = false)]
    #[serde(default)]
    power_of_two: bool,
}

#[derive(Deserialize, JsonSchema)]
#[serde(default)]
struct Settings {
    page_format: PageFormat,
    #[schemars(range(min = 1, max = 4096))]
    max_size: u32,
    #[schemars(range(max = 64))]
    padding: u32,
    #[schemars(range(max = 64))]
    extrude: u32,
    power_of_two: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            page_format: PageFormat::default(),
            max_size: default_max_size(),
            padding: default_padding(),
            extrude: default_extrude(),
            power_of_two: false,
        }
    }
}

const fn default_max_size() -> u32 {
    2048
}

const fn default_padding() -> u32 {
    2
}

const fn default_extrude() -> u32 {
    1
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "lowercase")]
enum PageFormat {
    #[default]
    Png,
    Webp,
}

impl PageFormat {
    const fn extension(self) -> &'static str {
        match self {
            Self::Png => "png",
            Self::Webp => "webp",
        }
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub(crate) struct Output {
    manifest_path: String,
    manifest: Manifest,
    #[serde(skip)]
    changes: Changes,
}

#[derive(Debug, Deserialize, JsonSchema, Serialize)]
struct Manifest {
    version: u8,
    format: PageFormat,
    pages: Vec<Page>,
    sprites: Vec<Region>,
}

#[derive(Debug, Deserialize, JsonSchema, Serialize)]
struct Page {
    /// Image path relative to the manifest.
    file: String,
    width: u32,
    height: u32,
}

#[derive(Debug, Deserialize, JsonSchema, Serialize)]
struct Region {
    /// Workspace-relative source path.
    id: String,
    /// Zero-based index into `pages`.
    page: usize,
    /// Left edge of the sprite in page pixels.
    x: u32,
    /// Top edge of the sprite in page pixels.
    y: u32,
    width: u32,
    height: u32,
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        writeln!(
            out,
            "{} sprites on {} pages ({})",
            self.manifest.sprites.len(),
            self.manifest.pages.len(),
            self.manifest_path
        )
    }

    fn changes(&self) -> Option<&Changes> {
        // Mutant (`mutant_atlas_no_changes`): discard the proposed files at dispatch.
        (!cfg!(mutant = "mutant_atlas_no_changes")).then_some(&self.changes)
    }
}

impl Command for ImageAtlas {
    type Input = Input;
    type Output = Output;

    const META: Meta = Meta {
        path: &["image", "atlas"],
        summary: "Pack sprites into raster pages and a Flutter drawAtlas manifest",
        toolset: None,
        effect: Effect::Writes { destructive: false },
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[
            "image atlas sprites --output atlases/scene --dry-run",
            "image atlas sprites --output atlases/scene --page-format webp --power-of-two",
        ],
    };

    fn config() -> Option<CommandConfig> {
        Some(CommandConfig::new::<Settings>(&[
            "page_format",
            "max_size",
            "padding",
            "extrude",
            "power_of_two",
        ]))
    }

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Output, Error> {
        if input.paths.is_empty() {
            return Err(Error::Usage("supply one or more sprite paths".into()));
        }
        if input.max_size == 0 || input.max_size > MAX_SIDE {
            return Err(Error::Usage(format!("max size must be 1 to {MAX_SIDE}")));
        }
        if input.padding > MAX_BORDER || input.extrude > MAX_BORDER {
            return Err(Error::Usage(format!(
                "padding and extrusion must be 0 to {MAX_BORDER}"
            )));
        }

        let directory = files::Directory::resolve(ctx, &input.output)?;
        let source_paths = sprites::discover(ctx, &input.paths, &directory)?;
        ctx.cpu(WORKING_BYTES, || {
            let mut sprites = sprites::load(ctx, source_paths, &input)?;
            let layout = layout::pack(ctx, &input, &mut sprites)?;
            directory.plan(ctx, &input, &sprites, layout)
        })?
    }
}
