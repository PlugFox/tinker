//! Encode pages and publish the manifest after the files it references.

use std::fs::{self, File};
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use image::codecs::{png::PngEncoder, webp::WebPEncoder};
use image::{ExtendedColorType, ImageEncoder, RgbaImage};
use tinker_core::{Access, Change, Changes, Ctx, Error};

use super::layout::LayoutPage;
use super::sprites::Sprite;
use super::{Input, MANIFEST_VERSION, Manifest, Output, Page, PageFormat};

const MANIFEST_FILE: &str = "atlas.json";
const MAX_MANIFEST_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENCODED_BYTES: usize = 80 * 1024 * 1024;

pub(super) struct Directory {
    absolute: PathBuf,
    relative: PathBuf,
}

impl Directory {
    pub(super) fn resolve(ctx: &Ctx, path: &Path) -> Result<Self, Error> {
        let root = ctx.resolve(Path::new("."), Access::Read)?;
        let absolute = ctx.resolve(path, Access::Write)?;
        let relative = absolute
            .strip_prefix(&root)
            .map_err(|_| Error::Usage("atlas output is outside the workspace root".into()))?
            .to_owned();
        if relative.as_os_str().is_empty() {
            return Err(Error::Usage(
                "choose an atlas output directory below the workspace root".into(),
            ));
        }
        match fs::metadata(&absolute) {
            Ok(metadata) if metadata.is_dir() => {}
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Ok(_) => {
                return Err(Error::Usage(format!(
                    "{} is not a directory",
                    path.display()
                )));
            }
            Err(error) => return Err(file_error(path, &error)),
        }
        Ok(Self { absolute, relative })
    }

    pub(super) fn contains_absolute(&self, path: &Path) -> bool {
        path.starts_with(&self.absolute)
    }

    pub(super) fn contains_relative(&self, path: &Path) -> bool {
        path.starts_with(&self.relative)
    }

    pub(super) fn plan(
        &self,
        ctx: &Ctx,
        input: &Input,
        sprites: &[Sprite],
        layout: Vec<LayoutPage>,
    ) -> Result<Output, Error> {
        let mut changes = Vec::new();
        let mut manifest = Manifest {
            version: MANIFEST_VERSION,
            format: input.page_format,
            pages: Vec::with_capacity(layout.len()),
            sprites: Vec::with_capacity(sprites.len()),
        };
        let mut bytes_remaining = MAX_ENCODED_BYTES;
        for (index, page) in layout.into_iter().enumerate() {
            let pixels = page.render(ctx, input, sprites, index, &mut manifest.sprites)?;
            let bytes = encode(&pixels, input.page_format)?;
            bytes_remaining = bytes_remaining.checked_sub(bytes.len()).ok_or_else(|| {
                Error::Usage("encoded atlas pages exceed the combined 80 MiB limit".into())
            })?;
            // A different page gets a different name, so an existing manifest stays readable.
            let digest = blake3::hash(&bytes).to_hex();
            let extension = input.page_format.extension();
            let file = format!("page-{index}-{digest}.{extension}");
            if let Some(change) = self.page_change(&file, bytes)? {
                changes.push(change);
            }
            manifest.pages.push(Page {
                file,
                width: pixels.width(),
                height: pixels.height(),
            });
        }

        manifest
            .sprites
            .sort_unstable_by(|left, right| left.id.cmp(&right.id));
        let manifest_path = ctx.relative(&self.relative.join(MANIFEST_FILE));
        if let Some(change) = self.manifest_change(&manifest)? {
            // Mutant (`mutant_atlas_publishes_manifest_first`): publish before its new pages.
            if cfg!(mutant = "mutant_atlas_publishes_manifest_first") {
                changes.insert(0, change);
            } else {
                changes.push(change);
            }
        }
        Ok(Output {
            manifest_path,
            manifest,
            changes: Changes(changes),
        })
    }

    fn manifest_change(&self, manifest: &Manifest) -> Result<Option<Change>, Error> {
        let mut bytes = serde_json::to_vec_pretty(manifest)
            .map_err(|error| Error::Failed(format!("could not encode atlas manifest: {error}")))?;
        bytes.push(b'\n');
        if bytes.len() > MAX_MANIFEST_BYTES {
            return Err(Error::Usage("atlas manifest exceeds 32 MiB".into()));
        }
        let path = self.relative.join(MANIFEST_FILE);
        let Some(previous) = self.existing(&path, MAX_MANIFEST_BYTES)? else {
            return Ok(Some(Change::Create { path, bytes }));
        };
        if previous == bytes {
            return Ok(None);
        }
        if !serde_json::from_slice::<Manifest>(&previous)
            .is_ok_and(|manifest| manifest.version == MANIFEST_VERSION)
        {
            return Err(Error::Usage(format!(
                "{} is not a version {MANIFEST_VERSION} atlas manifest",
                path.display()
            )));
        }
        Ok(Some(Change::ReplaceIfUnchanged {
            path,
            bytes,
            expected: Arc::from(previous),
        }))
    }

    fn page_change(&self, file: &str, bytes: Vec<u8>) -> Result<Option<Change>, Error> {
        let path = self.relative.join(file);
        match self.existing(&path, bytes.len())? {
            Some(previous) if previous == bytes => Ok(None),
            Some(_) => Err(Error::Usage(format!(
                "{} does not match its generated atlas page",
                path.display()
            ))),
            None => Ok(Some(Change::Create { path, bytes })),
        }
    }

    fn existing(&self, path: &Path, max_bytes: usize) -> Result<Option<Vec<u8>>, Error> {
        let absolute = self
            .absolute
            .join(path.file_name().expect("an atlas output has a name"));
        match fs::symlink_metadata(&absolute) {
            Ok(metadata) if metadata.is_file() && metadata.len() <= max_bytes as u64 => {}
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Ok(_) => return Err(invalid_output(path, max_bytes)),
            Err(error) => return Err(file_error(path, &error)),
        }
        let mut bytes = Vec::new();
        File::open(absolute)
            .and_then(|file| file.take(max_bytes as u64 + 1).read_to_end(&mut bytes))
            .map_err(|error| file_error(path, &error))?;
        if bytes.len() > max_bytes {
            return Err(invalid_output(path, max_bytes));
        }
        Ok(Some(bytes))
    }
}

fn invalid_output(path: &Path, max_bytes: usize) -> Error {
    Error::Usage(format!(
        "{} must be a regular file of at most {max_bytes} bytes",
        path.display()
    ))
}

fn file_error(path: &Path, error: &std::io::Error) -> Error {
    Error::Failed(format!("could not inspect {}: {error}", path.display()))
}

fn encode(pixels: &RgbaImage, format: PageFormat) -> Result<Vec<u8>, Error> {
    let mut bytes = Vec::new();
    let raw = pixels.as_raw();
    let (width, height) = pixels.dimensions();
    let color = ExtendedColorType::Rgba8;
    // Mutant (`mutant_atlas_encodes_png_as_webp`): label PNG bytes as WebP.
    let result = match format {
        PageFormat::Webp if !cfg!(mutant = "mutant_atlas_encodes_png_as_webp") => {
            WebPEncoder::new_lossless(&mut bytes).write_image(raw, width, height, color)
        }
        _ => PngEncoder::new(&mut bytes).write_image(raw, width, height, color),
    };
    result.map_err(|error| Error::Failed(format!("could not encode atlas page: {error}")))?;
    Ok(bytes)
}
