//! Rewrite container metadata without transcoding image samples or animation frames.

use std::borrow::Cow;
use std::io::{self, Read, Write};

use flate2::Compression;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use image::ImageFormat;

use super::metadata;

const PNG_SIGNATURE: &[u8] = b"\x89PNG\r\n\x1a\n";
const MAX_SCANLINES: u64 = 129 * 1024 * 1024;
const XMP: &[u8] = b"http://ns.adobe.com/xap/1.0/\0";

pub(super) enum Encoding<'a> {
    Png(Png<'a>),
    Metadata(Vec<u8>),
}

impl<'a> Encoding<'a> {
    pub(super) fn parse(input: &'a [u8], format: ImageFormat) -> Option<Self> {
        match format {
            ImageFormat::Png => Png::parse(input).map(Self::Png),
            ImageFormat::Jpeg => jpeg(input).map(Self::Metadata),
            ImageFormat::WebP => webp(input).map(Self::Metadata),
            _ => None,
        }
    }

    pub(super) fn encode(self) -> Option<Vec<u8>> {
        match self {
            Self::Png(png) => png.encode(),
            Self::Metadata(bytes) => Some(bytes),
        }
    }

    pub(super) fn accepts_cached(&self, candidate: &[u8]) -> bool {
        match self {
            Self::Png(input) => Png::parse(candidate).is_some_and(|result| {
                result.chunks == input.chunks
                    && result.idat_at == input.idat_at
                    && result.render(&result.idat).as_deref() == Some(candidate)
                    && input.same_scanlines(&result)
            }),
            Self::Metadata(bytes) => bytes == candidate,
        }
    }
}

#[derive(PartialEq, Eq)]
struct PngChunk<'a> {
    kind: [u8; 4],
    data: Cow<'a, [u8]>,
}

pub(super) struct Png<'a> {
    chunks: Vec<PngChunk<'a>>,
    idat: Vec<u8>,
    idat_at: usize,
}

impl<'a> Png<'a> {
    fn parse(mut input: &'a [u8]) -> Option<Self> {
        input = input.strip_prefix(PNG_SIGNATURE)?;
        let mut chunks = Vec::new();
        let mut idat = Vec::new();
        let mut idat_at = None;
        let mut idat_done = false;
        for _ in 0..16_384 {
            let size =
                usize::try_from(u32::from_be_bytes(input.get(..4)?.try_into().ok()?)).ok()?;
            let kind: [u8; 4] = input.get(4..8)?.try_into().ok()?;
            let end = size.checked_add(8)?;
            let (chunk, tail) = input.split_at_checked(end.checked_add(4)?)?;
            let data = chunk.get(8..end)?;
            let encoded_crc = u32::from_be_bytes(chunk.get(end..)?.try_into().ok()?);
            if encoded_crc != crc32fast::hash(chunk.get(4..end)?) {
                return None;
            }
            input = tail;
            if &kind == b"IDAT" {
                if idat_done {
                    return None;
                }
                idat_at.get_or_insert(chunks.len());
                idat.extend_from_slice(data);
                continue;
            }
            idat_done |= idat_at.is_some();
            let kept = match &kind {
                b"dSIG" | b"caBX" => return None,
                b"eXIf" => metadata::exif(data),
                b"tIME" => None,
                b"iTXt" | b"tEXt" | b"zTXt" if strip_png_text(kind, data) => None,
                _ => Some(Cow::Borrowed(data)),
            };
            if let Some(data) = kept {
                chunks.push(PngChunk { kind, data });
            }
            if kind == *b"IEND" {
                if input.is_empty() && size == 0 {
                    return Some(Self {
                        chunks,
                        idat,
                        idat_at: idat_at?,
                    });
                }
                return None;
            }
        }
        None
    }

    fn encode(&self) -> Option<Vec<u8>> {
        // Mutant (`mutant_image_png_recompression_disabled`): preserve the original IDAT.
        let choice = if cfg!(mutant = "mutant_image_png_recompression_disabled") {
            None
        } else {
            recompress(&self.idat)
        };
        let compressed = choice
            .as_deref()
            .filter(|bytes| bytes.len() < self.idat.len())
            .unwrap_or(&self.idat);
        self.render(compressed)
    }

    fn render(&self, idat: &[u8]) -> Option<Vec<u8>> {
        let mut output = PNG_SIGNATURE.to_vec();
        for (index, chunk) in self.chunks.iter().enumerate() {
            if index == self.idat_at {
                append_png(&mut output, *b"IDAT", idat)?;
            }
            append_png(&mut output, chunk.kind, &chunk.data)?;
        }
        Some(output)
    }

    fn same_scanlines(&self, another: &Self) -> bool {
        self.idat == another.idat
            || scanline_hash(&self.idat)
                .is_some_and(|input| scanline_hash(&another.idat) == Some(input))
    }
}

fn append_png(output: &mut Vec<u8>, kind: [u8; 4], data: &[u8]) -> Option<()> {
    let length = u32::try_from(data.len()).ok()?;
    output.extend_from_slice(&length.to_be_bytes());
    let start = output.len();
    output.extend_from_slice(&kind);
    output.extend_from_slice(data);
    let crc = crc32fast::hash(&output[start..]);
    output.extend_from_slice(&crc.to_be_bytes());
    Some(())
}

fn scanline_hash(compressed: &[u8]) -> Option<blake3::Hash> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut hash = blake3::Hasher::new();
    hash.update_reader(decoder.by_ref().take(MAX_SCANLINES + 1))
        .ok()?;
    complete(&decoder, compressed).then(|| hash.finalize())
}

fn recompress(compressed: &[u8]) -> Option<Vec<u8>> {
    let mut decoder = ZlibDecoder::new(compressed);
    let mut encoder = ZlibEncoder::new(
        CompressedOutput {
            bytes: Vec::new(),
            limit: compressed.len(),
        },
        Compression::best(),
    );
    io::copy(&mut decoder.by_ref().take(MAX_SCANLINES + 1), &mut encoder).ok()?;
    if complete(&decoder, compressed) {
        encoder.finish().ok().map(|output| output.bytes)
    } else {
        None
    }
}

fn complete(decoder: &ZlibDecoder<&[u8]>, compressed: &[u8]) -> bool {
    decoder.total_out() <= MAX_SCANLINES && decoder.total_in() == compressed.len() as u64
}

struct CompressedOutput {
    bytes: Vec<u8>,
    limit: usize,
}

impl Write for CompressedOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if bytes.len() > self.limit - self.bytes.len() {
            return Err(io::Error::other("PNG recompression would expand its input"));
        }
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn strip_png_text(kind: [u8; 4], data: &[u8]) -> bool {
    let Some(end) = data.iter().position(|byte| *byte == 0) else {
        return false;
    };
    let Ok(keyword) = std::str::from_utf8(&data[..end]) else {
        return false;
    };
    let keyword = keyword.to_ascii_lowercase();
    if keyword == "xml:com.adobe.xmp" && &kind == b"iTXt" {
        let Some(data) = data
            .get(end + 1..)
            .and_then(|data| data.strip_prefix(&[0, 0]))
        else {
            return false;
        };
        // Uncompressed iTXt has language and translated-keyword terminators.
        return data
            .splitn(3, |byte| *byte == 0)
            .nth(2)
            .is_some_and(metadata::strip_xmp);
    }
    ![
        "xmp",
        "profile",
        "orientation",
        "color",
        "colour",
        "gainmap",
    ]
    .iter()
    .any(|tag| keyword.contains(tag))
}

fn jpeg(input: &[u8]) -> Option<Vec<u8>> {
    let mut offset = 2;
    let mut output = input
        .strip_prefix(b"\xff\xd8")
        .map(|_| input[..2].to_vec())?;
    loop {
        let begin = offset;
        let (marker, tag) = jpeg_marker(input, offset)?;
        offset = marker + 1;
        if tag == 0xd9 {
            // Trailers can be part of a composite image whose offsets depend on the header.
            if offset != input.len() {
                return None;
            }
            output.extend_from_slice(input.get(begin..offset)?);
            return Some(output);
        }
        if matches!(tag, 0x00 | 0x01 | 0xd0..=0xd8) {
            return None;
        }
        let (segment, end) = jpeg_segment(input, offset)?;
        offset = end;
        match tag {
            0xfe => {}
            0xe1 if segment.starts_with(metadata::EXIF) => {
                if let Some(data) = metadata::exif(segment) {
                    output.extend_from_slice(input.get(begin..=marker)?);
                    let length = u16::try_from(data.len().checked_add(2)?).ok()?;
                    output.extend_from_slice(&length.to_be_bytes());
                    output.extend_from_slice(&data);
                }
            }
            0xe1 if segment.strip_prefix(XMP).is_some_and(metadata::strip_xmp) => {}
            // MPF and JUMBF can store frame offsets, gain maps, or signatures.
            0xe2 if segment.starts_with(b"MPF\0") => return None,
            0xeb if segment.starts_with(b"JP") => return None,
            0xda => {
                offset = scan_end(input, offset)?;
                output.extend_from_slice(input.get(begin..offset)?);
            }
            _ => output.extend_from_slice(input.get(begin..offset)?),
        }
    }
}

fn jpeg_marker(input: &[u8], start: usize) -> Option<(usize, u8)> {
    if *input.get(start)? != 0xff {
        return None;
    }
    let end = start + input.get(start..)?.iter().position(|byte| *byte != 0xff)?;
    Some((end, *input.get(end)?))
}

fn jpeg_segment(input: &[u8], start: usize) -> Option<(&[u8], usize)> {
    let length = usize::from(u16::from_be_bytes(
        input.get(start..start + 2)?.try_into().ok()?,
    ));
    let end = start.checked_add(length)?;
    Some((input.get(start + 2..end)?, end))
}

fn scan_end(input: &[u8], mut from: usize) -> Option<usize> {
    loop {
        let marker_start = from + input.get(from..)?.iter().position(|byte| *byte == 0xff)?;
        let (marker, tag) = jpeg_marker(input, marker_start)?;
        if !matches!(tag, 0x00 | 0xd0..=0xd7) {
            return Some(marker_start);
        }
        from = marker + 1;
    }
}

fn webp(input: &[u8]) -> Option<Vec<u8>> {
    let mut input = input.strip_prefix(b"RIFF")?;
    let length = usize::try_from(u32::from_le_bytes(input.get(..4)?.try_into().ok()?)).ok()?;
    input = input.get(4..)?;
    if length != input.len() {
        return None;
    }
    input = input.strip_prefix(b"WEBP")?;
    let mut output = b"RIFF\0\0\0\0WEBP".to_vec();
    let mut exif = false;
    let mut xmp = false;
    let mut flags = None;
    while !input.is_empty() {
        let kind = input.get(..4)?;
        let length = usize::try_from(u32::from_le_bytes(input.get(4..8)?.try_into().ok()?)).ok()?;
        let end = 8usize.checked_add(length)?;
        let chunk = input.get(8..end)?;
        let kept = match kind {
            b"JUMB" | b"C2PA" => return None,
            b"EXIF" => metadata::exif(chunk),
            b"XMP " if metadata::strip_xmp(chunk) => None,
            _ => Some(Cow::Borrowed(chunk)),
        };
        if let Some(chunk) = kept {
            if kind == b"VP8X" {
                if flags.is_some() || chunk.len() != 10 {
                    return None;
                }
                flags = Some(output.len() + 8);
            }
            exif |= kind == b"EXIF";
            xmp |= kind == b"XMP ";
            output.extend_from_slice(kind);
            output.extend_from_slice(&u32::try_from(chunk.len()).ok()?.to_le_bytes());
            output.extend_from_slice(&chunk);
            if chunk.len() % 2 != 0 {
                output.push(0);
            }
        }
        input = input.get(end.checked_add(length % 2)?..)?;
    }
    if let Some(offset) = flags {
        output[offset] = (output[offset] & !0x0c) | (u8::from(exif) << 3) | (u8::from(xmp) << 2);
    }
    let length = u32::try_from(output.len().checked_sub(8)?).ok()?;
    output[4..8].copy_from_slice(&length.to_le_bytes());
    Some(output)
}
