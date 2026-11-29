//! Remove descriptive metadata while keeping display information and unknown profiles.

use std::borrow::Cow;
use std::collections::HashSet;
use std::io::Cursor;

use exif::{Context, In, Tag, experimental::Writer};

pub(super) const EXIF: &[u8] = b"Exif\0\0";

pub(super) fn exif(data: &[u8]) -> Option<Cow<'_, [u8]>> {
    // Mutant (`mutant_image_optimizer_leaves_exif`): retain all source EXIF metadata.
    if cfg!(mutant = "mutant_image_optimizer_leaves_exif") {
        return Some(Cow::Borrowed(data));
    }
    let (prefix, raw) = data
        .strip_prefix(EXIF)
        .map_or((&[][..], data), |raw| (EXIF, raw));
    let Ok(parsed) = exif::Reader::new().read_raw(raw.to_vec()) else {
        return Some(Cow::Borrowed(data));
    };
    let mut writer = Writer::new();
    let mut seen = HashSet::new();
    for field in parsed
        .fields()
        .filter(|field| field.ifd_num == In::PRIMARY && visual_tag(field.tag))
    {
        if !seen.insert(field.tag) {
            return Some(Cow::Borrowed(data));
        }
        writer.push_field(field);
    }
    if seen.is_empty() {
        return None;
    }
    if seen.len() == parsed.fields().count() {
        return Some(Cow::Borrowed(data));
    }
    let mut rewritten = Cursor::new(Vec::new());
    if writer
        .write(&mut rewritten, parsed.little_endian())
        .is_err()
    {
        return Some(Cow::Borrowed(data));
    }
    let mut payload = prefix.to_vec();
    payload.extend_from_slice(&rewritten.into_inner());
    Some(Cow::Owned(payload))
}

fn visual_tag(tag: Tag) -> bool {
    // Mutant (`mutant_image_optimizer_drops_orientation`): lose the display rotation.
    (tag == Tag::Orientation && !cfg!(mutant = "mutant_image_optimizer_drops_orientation"))
        || matches!(
            tag,
            Tag::ColorSpace
                | Tag::Gamma
                | Tag::PhotometricInterpretation
                | Tag::TransferFunction
                | Tag::WhitePoint
                | Tag::PrimaryChromaticities
                | Tag::YCbCrCoefficients
                | Tag::YCbCrSubSampling
                | Tag::YCbCrPositioning
                | Tag::ReferenceBlackWhite
                | Tag::InteroperabilityIndex
                | Tag::ComponentsConfiguration
                | Tag::XResolution
                | Tag::YResolution
                | Tag::ResolutionUnit
                | Tag(Context::Tiff, 0x8773)
        )
}

/// Whether a packet is exclusively descriptive RDF, with no unknown display properties.
pub(super) fn strip_xmp(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let Ok(xml) = roxmltree::Document::parse(text.trim_end_matches('\0')) else {
        return false;
    };
    xml.descendants()
        .filter(roxmltree::Node::is_element)
        .all(|node| {
            let tag = node.tag_name();
            descriptive(tag.namespace(), tag.name())
                && node
                    .attributes()
                    .all(|attribute| descriptive(attribute.namespace(), attribute.name()))
        })
}

fn descriptive(namespace: Option<&str>, name: &str) -> bool {
    match namespace {
        Some("adobe:ns:meta/") => matches!(name, "xmpmeta" | "xmptk"),
        Some("http://www.w3.org/1999/02/22-rdf-syntax-ns#") => {
            matches!(
                name,
                "RDF" | "Description" | "Alt" | "Bag" | "Seq" | "li" | "about"
            )
        }
        Some("http://www.w3.org/XML/1998/namespace") => name == "lang",
        Some("http://purl.org/dc/elements/1.1/") => matches!(
            name,
            "creator" | "contributor" | "description" | "rights" | "subject" | "title"
        ),
        Some("http://ns.adobe.com/xap/1.0/") => matches!(
            name,
            "CreateDate" | "CreatorTool" | "MetadataDate" | "ModifyDate" | "Rating"
        ),
        Some("http://ns.adobe.com/xap/1.0/mm/") => {
            matches!(name, "DocumentID" | "InstanceID" | "OriginalDocumentID")
        }
        Some("http://ns.adobe.com/photoshop/1.0/") => matches!(
            name,
            "AuthorsPosition"
                | "CaptionWriter"
                | "City"
                | "Country"
                | "Credit"
                | "DateCreated"
                | "Headline"
                | "Instructions"
                | "Source"
                | "State"
        ),
        Some("http://ns.adobe.com/exif/1.0/") => name.starts_with("GPS"),
        _ => false,
    }
}
