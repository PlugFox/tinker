//! Bounded decoding and pixel measurements for supported raster formats.

use std::collections::BTreeSet;
use std::fs;
use std::io::Cursor;
use std::path::Path;

use exif::Tag;
use image::metadata::Orientation;
use image::{DynamicImage, GenericImageView, ImageDecoder, ImageFormat, ImageReader, Limits};
use moxcms::{ColorProfile, DataColorSpace, ToneReprCurve, Xyzd};
use tinker_core::{Access, Ctx, Error};

pub(crate) const EXTENSIONS: &[&str] = &["png", "jpg", "jpeg", "jfif", "webp"];
pub(crate) const MAX_FILE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_PIXELS: u64 = 16 * 1024 * 1024;
const MAX_SIDE: u32 = 16_384;
const MAX_ALLOC: u64 = 160 * 1024 * 1024;

#[derive(Debug)]
pub(crate) struct Raster {
    pub(crate) format: ImageFormat,
    pub(crate) pixels: DynamicImage,
    pub(crate) icc: Option<Vec<u8>>,
    pub(crate) exif: Option<Vec<u8>>,
    pub(crate) orientation: Orientation,
}

pub(crate) fn supported(path: &Path) -> bool {
    path.extension()
        .and_then(|extension| extension.to_str())
        .is_some_and(|extension| {
            EXTENSIONS
                .iter()
                .any(|known| extension.eq_ignore_ascii_case(known))
        })
}

pub(crate) fn read_bytes(ctx: &Ctx, path: &Path) -> Result<Vec<u8>, Error> {
    let resolved = ctx.resolve(path, Access::Read)?;
    let metadata = fs::metadata(resolved)
        .map_err(|error| Error::Failed(format!("could not read image: {error}")))?;
    if !metadata.is_file() || metadata.len() > MAX_FILE_BYTES {
        return Err(Error::Failed(
            "expected an image file within the 32 MiB input limit".into(),
        ));
    }
    let bytes = ctx.read(path)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(Error::Failed("image exceeds the 32 MiB input limit".into()));
    }
    Ok(bytes)
}

pub(crate) fn working_bytes(bytes: &[u8], bytes_per_pixel: u64) -> Result<u64, Error> {
    let format = image::guess_format(bytes).map_err(decode_error)?;
    let reader = reader(bytes, format);
    let (width, height) = reader.into_dimensions().map_err(decode_error)?;
    Ok(u64::from(width)
        .saturating_mul(u64::from(height))
        .saturating_mul(bytes_per_pixel)
        .saturating_add(bytes.len() as u64)
        .saturating_add(1024 * 1024))
}

pub(crate) fn inspect<T: Send>(
    ctx: &Ctx,
    path: &Path,
    measure: impl FnOnce(u64, Raster) -> T + Send,
) -> Result<T, Error> {
    let bytes = read_bytes(ctx, path)?;
    // An RGBA16 buffer plus working space for resizing and metadata.
    let memory = working_bytes(&bytes, 16)?;
    ctx.cpu(memory, || {
        decode(&bytes).map(|raster| measure(bytes.len() as u64, raster))
    })?
}

fn reader(bytes: &[u8], format: ImageFormat) -> ImageReader<Cursor<&[u8]>> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_ALLOC);
    reader.limits(limits);
    reader
}

pub(crate) fn decode(bytes: &[u8]) -> Result<Raster, Error> {
    let format = image::guess_format(bytes).map_err(decode_error)?;
    let reader = reader(bytes, format);
    let mut decoder = reader.into_decoder().map_err(decode_error)?;
    let (width, height) = decoder.dimensions();
    if width == 0 || height == 0 || u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(Error::Failed(
            "image dimensions exceed the decoded-pixel limit".into(),
        ));
    }
    let icc = decoder.icc_profile().map_err(decode_error)?;
    let exif = decoder.exif_metadata().map_err(decode_error)?;
    let orientation = exif
        .as_deref()
        .and_then(Orientation::from_exif_chunk)
        .unwrap_or(Orientation::NoTransforms);
    let pixels = DynamicImage::from_decoder(decoder).map_err(decode_error)?;
    Ok(Raster {
        format,
        pixels,
        icc,
        exif,
        orientation,
    })
}

#[expect(
    clippy::needless_pass_by_value,
    reason = "converts ImageError with Result::map_err"
)]
fn decode_error(error: image::ImageError) -> Error {
    Error::Failed(format!("could not decode image: {error}"))
}

impl Raster {
    pub(crate) fn dimensions(&self) -> (u32, u32) {
        let (width, height) = self.pixels.dimensions();
        match self.orientation {
            Orientation::Rotate90
            | Orientation::Rotate270
            | Orientation::Rotate90FlipH
            | Orientation::Rotate270FlipH => (height, width),
            _ => (width, height),
        }
    }

    pub(crate) fn opaque_alpha(&self) -> bool {
        match &self.pixels {
            DynamicImage::ImageRgba8(image) => image.pixels().all(|pixel| pixel[3] == u8::MAX),
            DynamicImage::ImageLumaA8(image) => image.pixels().all(|pixel| pixel[1] == u8::MAX),
            DynamicImage::ImageRgba16(image) => image.pixels().all(|pixel| pixel[3] == u16::MAX),
            DynamicImage::ImageLumaA16(image) => image.pixels().all(|pixel| pixel[1] == u16::MAX),
            DynamicImage::ImageRgba32F(image) => image.pixels().all(|pixel| pixel[3] >= 1.0),
            _ => false,
        }
    }

    pub(crate) fn has_gps(&self) -> bool {
        // Mutant (`mutant_image_ignores_gps`): never report location metadata.
        if cfg!(mutant = "mutant_image_ignores_gps") {
            return false;
        }
        self.exif
            .as_ref()
            .and_then(|raw| exif::Reader::new().read_raw(raw.clone()).ok())
            .is_some_and(|exif| {
                exif.fields()
                    .any(|field| matches!(field.tag, Tag::GPSLatitude | Tag::GPSLongitude))
            })
    }

    pub(crate) fn profile_is_srgb(&self) -> Option<bool> {
        self.icc.as_deref().map(|bytes| {
            ColorProfile::new_from_slice(bytes).is_ok_and(|profile| {
                let reference = ColorProfile::new_srgb();
                profile.color_space == DataColorSpace::Rgb
                    && [
                        (profile.red_colorant, reference.red_colorant),
                        (profile.green_colorant, reference.green_colorant),
                        (profile.blue_colorant, reference.blue_colorant),
                    ]
                    .into_iter()
                    .all(|(found, expected)| similar_colorant(found, expected))
                    && [profile.red_trc, profile.green_trc, profile.blue_trc]
                        .iter()
                        .all(|curve| curve.as_ref().is_some_and(srgb_curve))
            })
        })
    }

    pub(crate) fn photographic_png(&self) -> bool {
        let (width, height) = self.dimensions();
        // Mutant (`mutant_image_never_photographic`): skip the PNG photo test.
        if cfg!(mutant = "mutant_image_never_photographic")
            || self.format != ImageFormat::Png
            || width.min(height) < 64
            || (self.pixels.color().has_alpha() && !self.opaque_alpha())
        {
            return false;
        }
        let sample = self.pixels.thumbnail(72, 72).to_rgb8();
        let mut colors = BTreeSet::new();
        let mut grays = BTreeSet::new();
        let mut gradual = 0;
        let mut edges = 0;
        for (x, y, pixel) in sample.enumerate_pixels() {
            colors.insert(pixel.0.map(|channel| channel / 12));
            let current = luma(pixel.0);
            grays.insert(current);
            if x > 0 {
                edges += 1;
                let change = current.abs_diff(luma(sample.get_pixel(x - 1, y).0));
                gradual += usize::from((2..=48).contains(&change));
            }
        }
        (colors.len() >= 128 || grays.len() >= 96) && gradual * 100 >= edges * 28
    }

    pub(crate) fn signature(&self) -> Signature {
        let mut sample = self
            .pixels
            .resize_exact(9, 9, image::imageops::FilterType::Triangle);
        sample.apply_orientation(self.orientation);
        let mut lumas = [[0; 9]; 9];
        let mut color = [0u16; 3];
        for (value, (_, _, pixel)) in lumas.iter_mut().flatten().zip(sample.pixels()) {
            let [r, g, b, a] = pixel.0;
            let rgb = [r, g, b].map(|c| {
                let alpha = u16::from(a);
                u8::try_from((u16::from(c) * alpha + 128 * (255 - alpha)) / 255).unwrap_or(128)
            });
            *value = luma(rgb);
            for (sum, sample) in color.iter_mut().zip(rgb) {
                *sum += u16::from(sample);
            }
        }
        let mut hash = 0;
        for y in 0..8 {
            for x in 0..8 {
                hash = (hash << 1) | u128::from(lumas[y][x] > lumas[y][x + 1] + 3);
                hash = (hash << 1) | u128::from(lumas[y][x] > lumas[y + 1][x] + 3);
            }
        }
        let (width, height) = self.dimensions();
        Signature {
            hash,
            color: color.map(|sum| sum / 81),
            width,
            height,
        }
    }
}

#[derive(Debug)]
pub(crate) struct Signature {
    hash: u128,
    color: [u16; 3],
    width: u32,
    height: u32,
}

impl Signature {
    pub(crate) fn distance(&self, other: &Self) -> Option<u32> {
        let lhs = u64::from(self.width) * u64::from(other.height);
        let rhs = u64::from(other.width) * u64::from(self.height);
        let distance = (self.hash ^ other.hash).count_ones();
        (distance <= 8
            && lhs.abs_diff(rhs) * 100 <= 3 * lhs.max(rhs)
            && self
                .color
                .iter()
                .zip(other.color)
                .all(|(left, right)| left.abs_diff(right) <= 14))
        .then_some(distance)
    }
}

fn luma([red, green, blue]: [u8; 3]) -> u16 {
    (u16::from(red) * 54 + u16::from(green) * 183 + u16::from(blue) * 19) >> 8
}

fn similar_colorant(found: Xyzd, expected: Xyzd) -> bool {
    [
        (found.x, expected.x),
        (found.y, expected.y),
        (found.z, expected.z),
    ]
    .into_iter()
    .all(|(found, expected)| (found - expected).abs() < 0.012)
}

fn srgb_curve(curve: &ToneReprCurve) -> bool {
    curve.make_linear_evaluator().is_ok_and(|curve| {
        [0.04_f32, 0.08, 0.25, 0.5, 0.75, 0.95]
            .into_iter()
            .all(|value| {
                let expected = if value < 0.04045 {
                    value / 12.92
                } else {
                    ((value + 0.055) / 1.055).powf(2.4)
                };
                (curve.evaluate_value(value) - expected).abs() < 0.018
            })
    })
}
