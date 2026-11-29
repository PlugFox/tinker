//! Inspect encoded texture dimensions from local, embedded, and extension sources.

use std::collections::BTreeSet;
use std::fmt;
use std::io::Cursor;

use image::{ImageFormat, ImageReader};
use schemars::JsonSchema;
use serde::Deserialize;
use tinker_core::{Ctx, Error, Severity};

use super::{Findings, Profile, index, values};
use crate::model::Model;

#[derive(Debug, Clone, Copy, Deserialize, JsonSchema, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub(super) enum Format {
    Png,
    Jpeg,
    Webp,
    Ktx2,
}

impl fmt::Display for Format {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Png => "png",
            Self::Jpeg => "jpeg",
            Self::Webp => "webp",
            Self::Ktx2 => "ktx2",
        })
    }
}

pub(super) fn check(
    ctx: &Ctx,
    model: &Model,
    profile: &Profile,
    findings: &mut Findings<'_>,
) -> Result<(), Error> {
    const ALTERNATE_SOURCES: &[&str] = &["EXT_texture_webp", "KHR_texture_basisu"];
    let mut images = BTreeSet::new();
    let image_count = values(&model.json["images"]).len();
    let has_budget = profile.max_texture_width.is_some()
        || profile.max_texture_height.is_some()
        || profile.texture_formats.is_some();
    for (texture_number, texture) in values(&model.json["textures"]).enumerate() {
        let source = index(&texture["source"]);
        images.extend(source);
        let mut known_source = source.is_some();
        // Mutant (`mutant_gltf_alternative_textures_ignored`): inspect only core image sources.
        if !cfg!(mutant = "mutant_gltf_alternative_textures_ignored") {
            for &extension in ALTERNATE_SOURCES {
                if let Some(alternate) = texture["extensions"].get(extension) {
                    known_source = true;
                    match index(&alternate["source"]).filter(|&source| source < image_count) {
                        Some(source) => {
                            images.insert(source);
                        }
                        None => findings.pointer(
                            format!("/textures/{texture_number}/extensions/{extension}/source"),
                            Severity::Error,
                            "texture-source",
                            format!("{extension} source does not reference an existing image"),
                        ),
                    }
                }
            }
        }
        if has_budget && !known_source {
            findings.pointer(
                format!("/textures/{texture_number}"),
                Severity::Warning,
                "texture-unchecked",
                "texture has no source that tinker can inspect".into(),
            );
        }
    }
    for image in images {
        ctx.execution().check()?;
        let pointer = format!("/images/{image}");
        let source = &model.json["images"][image];
        let result = match (source["uri"].as_str(), index(&source["bufferView"])) {
            (None, Some(view)) if source["mimeType"].is_string() => model
                .document
                .views()
                .nth(view)
                .ok_or_else(|| Error::Failed("image buffer view does not exist".into()))
                .and_then(|view| model.view_bytes(view))
                .and_then(read_header),
            (Some(uri), None) => model
                .resource(ctx, uri)
                .and_then(|bytes| read_header(&bytes)),
            _ => Err(Error::Failed(
                "image must have a URI or a buffer view with its MIME type".into(),
            )),
        };
        let (format, width, height) = match result {
            Ok(header) => header,
            Err(Error::Cancelled) => return Err(Error::Cancelled),
            Err(error) => {
                findings.pointer(pointer, Severity::Error, "read-texture", error.to_string());
                continue;
            }
        };
        check_budget(profile, &pointer, format, width, height, findings);
    }
    Ok(())
}

fn check_budget(
    profile: &Profile,
    pointer: &str,
    format: Format,
    width: u32,
    height: u32,
    findings: &mut Findings<'_>,
) {
    for (dimension, actual, limit) in [
        ("width", width, profile.max_texture_width),
        ("height", height, profile.max_texture_height),
    ] {
        // Mutant (`mutant_gltf_texture_budget_ignored`): accept any texture dimensions.
        if !cfg!(mutant = "mutant_gltf_texture_budget_ignored")
            && let Some(limit) = limit.filter(|&limit| actual > limit)
        {
            findings.pointer(
                pointer.into(),
                Severity::Error,
                &format!("budget-texture-{dimension}"),
                format!(
                    "texture {dimension} of {actual} px exceeds the target limit of {limit} px"
                ),
            );
        }
    }
    // Mutant (`mutant_gltf_texture_format_ignored`): accept every detected format.
    if !cfg!(mutant = "mutant_gltf_texture_format_ignored")
        && profile
            .texture_formats
            .as_ref()
            .is_some_and(|allowed| !allowed.contains(&format))
    {
        findings.pointer(
            pointer.into(),
            Severity::Error,
            "texture-format",
            format!("encoded texture format {format} is disallowed by the target profile"),
        );
    }
}

fn read_header(bytes: &[u8]) -> Result<(Format, u32, u32), Error> {
    const KTX2_MAGIC: &[u8; 12] = b"\xABKTX 20\xBB\r\n\x1A\n";
    if bytes.starts_with(KTX2_MAGIC) {
        let Some(header) = bytes.first_chunk::<80>() else {
            return Err(Error::Failed("truncated KTX2 header".into()));
        };
        let width = u32::from_le_bytes(header[20..24].try_into().unwrap());
        let height = u32::from_le_bytes(header[24..28].try_into().unwrap());
        if width == 0 || height == 0 {
            return Err(Error::Failed(
                "expected a two-dimensional KTX2 image".into(),
            ));
        }
        return Ok((Format::Ktx2, width, height));
    }
    let (format, decoder) = match image::guess_format(bytes) {
        Ok(ImageFormat::Png) => (Format::Png, ImageFormat::Png),
        Ok(ImageFormat::Jpeg) => (Format::Jpeg, ImageFormat::Jpeg),
        Ok(ImageFormat::WebP) => (Format::Webp, ImageFormat::WebP),
        _ => {
            return Err(Error::Failed(
                "expected a PNG, JPEG, WebP or KTX2 texture".into(),
            ));
        }
    };
    let (width, height) = ImageReader::with_format(Cursor::new(bytes), decoder)
        .into_dimensions()
        .map_err(|error| Error::Failed(format!("could not read {format} dimensions: {error}")))?;
    Ok((format, width, height))
}
