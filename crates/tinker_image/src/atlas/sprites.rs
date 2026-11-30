//! Discover workspace sprites and decode one bounded, static image at a time.

use std::fs::File;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

use image::codecs::{jpeg::JpegDecoder, png::PngDecoder, webp::WebPDecoder};
use image::{ColorType, DynamicImage, ImageDecoder, ImageError, ImageFormat, RgbaImage};
use tinker_core::{Access, Ctx, Error};

use super::files::Directory;
use super::{Input, MAX_PIXELS};
use crate::raster::{self, MAX_FILE_BYTES};

const MAX_SPRITES: usize = 4096;
const MAX_PATH_BYTES: usize = 1024;

pub(super) struct Sprite {
    pub(super) id: String,
    pub(super) pixels: RgbaImage,
}

pub(super) fn discover(
    ctx: &Ctx,
    paths: &[PathBuf],
    output: &Directory,
) -> Result<Vec<PathBuf>, Error> {
    for path in paths {
        let source = ctx.resolve(path, Access::Read)?;
        if output.contains_absolute(&source) {
            return Err(Error::Usage(format!(
                "{} is inside the atlas output directory",
                path.display()
            )));
        }
        // Mutant (`mutant_atlas_ignores_explicit_unsupported_files`): silently skip these inputs.
        if !cfg!(mutant = "mutant_atlas_ignores_explicit_unsupported_files")
            && source.is_file()
            && !raster::supported(&source)
        {
            return Err(Error::Usage(format!(
                "{}: expected a PNG, JPEG or WebP sprite",
                path.display()
            )));
        }
    }
    let paths = ctx
        .walk(paths, &[])?
        .into_iter()
        .filter(|path| !output.contains_relative(path) && raster::supported(path))
        .collect::<Vec<_>>();
    if paths.is_empty() {
        return Err(Error::Usage("no PNG, JPEG or WebP sprites found".into()));
    }
    if paths.len() > MAX_SPRITES {
        return Err(Error::Usage(format!("atlas exceeds {MAX_SPRITES} sprites")));
    }
    Ok(paths)
}

pub(super) fn load(ctx: &Ctx, paths: Vec<PathBuf>, input: &Input) -> Result<Vec<Sprite>, Error> {
    let mut pixels_remaining = MAX_PIXELS;
    paths
        .into_iter()
        .map(|path| {
            ctx.execution().check()?;
            let id = ctx.relative(&path);
            if path.to_str().is_none() || id.contains('\\') || id.len() > MAX_PATH_BYTES {
                return Err(Error::Usage(format!("{id}: unsupported sprite path")));
            }
            let bytes = read_bytes(ctx, &path)
                .map_err(|error| Error::Failed(format!("could not read {id}: {error}")))?;
            let pixels =
                decode(&bytes, input, &mut pixels_remaining).map_err(|error| match error {
                    Error::Usage(message) => Error::Usage(format!("{id}: {message}")),
                    _ => Error::Failed(format!("could not decode {id}: {error}")),
                })?;
            Ok(Sprite { id, pixels })
        })
        .collect()
}

fn read_bytes(ctx: &Ctx, path: &Path) -> Result<Vec<u8>, Error> {
    let source = ctx.resolve(path, Access::Read)?;
    let file = File::open(source).map_err(|error| Error::Failed(error.to_string()))?;
    let metadata = file
        .metadata()
        .map_err(|error| Error::Failed(error.to_string()))?;
    let limit = || Error::Usage("expected an image file within the 32 MiB input limit".into());
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(limit());
    }
    let mut bytes = Vec::new();
    file.take(MAX_FILE_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| Error::Failed(error.to_string()))?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(limit());
    }
    Ok(bytes)
}

fn decode(bytes: &[u8], input: &Input, remaining: &mut u64) -> Result<RgbaImage, Error> {
    let reader = Cursor::new(bytes);
    let reject_animation = |animated| {
        // Mutant (`mutant_atlas_accepts_animation`): silently use a single frame.
        if animated && !cfg!(mutant = "mutant_atlas_accepts_animation") {
            return Err(Error::Usage("atlas sprites must be static images".into()));
        }
        Ok(())
    };
    match image::guess_format(bytes).map_err(decode_error)? {
        ImageFormat::Png => {
            let decoder =
                PngDecoder::with_limits(reader, raster::limits()).map_err(decode_error)?;
            reject_animation(decoder.is_apng().map_err(decode_error)?)?;
            sprite_pixels(decoder, input, remaining)
        }
        ImageFormat::Jpeg => {
            let decoder = JpegDecoder::new(reader).map_err(decode_error)?;
            sprite_pixels(decoder, input, remaining)
        }
        ImageFormat::WebP => {
            let decoder = WebPDecoder::new(reader).map_err(decode_error)?;
            reject_animation(decoder.has_animation())?;
            sprite_pixels(decoder, input, remaining)
        }
        _ => Err(Error::Usage("expected PNG, JPEG or WebP image data".into())),
    }
}

fn sprite_pixels(
    mut decoder: impl ImageDecoder,
    input: &Input,
    remaining: &mut u64,
) -> Result<RgbaImage, Error> {
    // Mutant (`mutant_atlas_discards_sample_precision`): silently convert 16-bit samples.
    if !cfg!(mutant = "mutant_atlas_discards_sample_precision")
        && matches!(
            decoder.color_type(),
            ColorType::L16 | ColorType::La16 | ColorType::Rgb16 | ColorType::Rgba16
        )
    {
        return Err(Error::Usage(
            "atlas sprites require at most 8 bits per channel".into(),
        ));
    }
    let (width, height) = decoder.dimensions();
    let limit = input.side_limit();
    let extra = input.border() * 2;
    if width == 0
        || height == 0
        || width > limit.saturating_sub(extra)
        || height > limit.saturating_sub(extra)
    {
        return Err(Error::Usage(format!(
            "sprite {width}×{height} with its padding and extrusion does not fit a {limit}×{limit} page"
        )));
    }
    let used = u64::from(width) * u64::from(height);
    *remaining = remaining.checked_sub(used).ok_or_else(|| {
        Error::Usage("atlas sprites exceed the combined 16 Mi-pixel limit".into())
    })?;
    let orientation = decoder.orientation().map_err(decode_error)?;
    let mut pixels = DynamicImage::ImageRgba8(
        DynamicImage::from_decoder(decoder)
            .map_err(decode_error)?
            .into_rgba8(),
    );
    pixels.apply_orientation(orientation);
    Ok(pixels.into_rgba8())
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "converts ImageError with Result::map_err"
)]
fn decode_error(error: ImageError) -> Error {
    Error::Failed(error.to_string())
}
