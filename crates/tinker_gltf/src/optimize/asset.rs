//! Retain JSON metadata while rebuilding changed geometry and packing live buffer views.

use std::borrow::Cow;
use std::collections::HashMap;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::ops::Range;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gltf::binary::{Glb, Header};
use serde_json::{Value, json};
use tinker_core::{Ctx, Error};

use super::references::{self, Kind, index, items};
use crate::model::Model;

#[derive(Debug)]
struct GeneratedAccessor {
    range: Range<usize>,
    size: usize,
    stride: usize,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
struct ViewRange {
    start: usize,
    end: usize,
    id: usize,
}

#[derive(Debug)]
pub(super) struct Asset<'a> {
    pub(super) root: Value,
    pub(super) model: &'a Model,
    generated: Vec<u8>,
    accessors: Vec<GeneratedAccessor>,
}

impl<'a> Asset<'a> {
    pub(super) fn new(model: &'a Model) -> Self {
        Self {
            root: model.json.clone(),
            model,
            generated: Vec::new(),
            accessors: Vec::new(),
        }
    }

    pub(super) fn accessor(&self, index: usize) -> Result<gltf::Accessor<'a>, Error> {
        self.model
            .document
            .accessors()
            .nth(index)
            .ok_or_else(|| Error::Failed(format!("invalid glTF accessor index {index}")))
    }

    pub(super) fn append_accessor(
        &mut self,
        mut object: Value,
        bytes: &[u8],
        size: usize,
        stride: usize,
        target: u32,
    ) -> usize {
        let mut view = Value::Object(
            index(&object["bufferView"])
                .and_then(|id| self.root["bufferViews"][id].as_object().cloned())
                .unwrap_or_default(),
        );
        view.as_object_mut()
            .expect("glTF buffer view")
            .remove("byteStride");
        view["target"] = json!(target);
        if stride != size && target == 34962 {
            view["byteStride"] = json!(stride);
        }
        let id = self.append_view(view, bytes);
        let fields = object.as_object_mut().expect("glTF accessor object");
        fields.remove("byteOffset");
        fields.remove("sparse");
        fields.insert("bufferView".into(), json!(id));
        self.accessors.push(GeneratedAccessor {
            range: self.generated.len() - bytes.len()..self.generated.len(),
            size,
            stride,
        });
        push(&mut self.root, "accessors", object)
    }

    fn append_view(&mut self, mut view: Value, bytes: &[u8]) -> usize {
        pad(&mut self.generated);
        view["buffer"] = json!(self.model.buffers.len());
        view["byteOffset"] = json!(self.generated.len());
        view["byteLength"] = json!(bytes.len());
        self.generated.extend_from_slice(bytes);
        push(&mut self.root, "bufferViews", view)
    }

    fn for_each_element(
        &self,
        index: usize,
        mut visit: impl FnMut(Option<&[u8]>),
    ) -> Result<(), Error> {
        let original = items(&self.model.json, Kind::Accessor).len();
        if let Some(index) = index.checked_sub(original) {
            let accessor = &self.accessors[index];
            for row in self.generated[accessor.range.clone()].chunks_exact(accessor.stride) {
                visit(Some(&row[..accessor.size]));
            }
        } else {
            self.model
                .accessor_elements(self.accessor(index)?)?
                .for_each(visit);
        }
        Ok(())
    }

    fn logical_bytes(&self, index: usize, size: usize) -> Result<Vec<u8>, Error> {
        let mut bytes = Vec::new();
        self.for_each_element(index, |row| {
            let start = bytes.len();
            bytes.extend_from_slice(row.unwrap_or_default());
            bytes.resize(start + size, 0);
        })?;
        Ok(bytes)
    }

    /// Compare decoded elements, excluding gaps introduced by interleaving.
    pub(super) fn dedup(&mut self, ctx: &Ctx) -> Result<usize, Error> {
        let mut removed = 0;
        let materials = items(&self.root, Kind::Material);
        let mut seen = HashMap::new();
        let material_map: Vec<_> = materials
            .iter()
            .enumerate()
            .map(|(index, material)| *seen.entry(material).or_insert(index))
            .collect();
        removed += material_map
            .iter()
            .enumerate()
            .filter(|&(index, other)| index != *other)
            .count();
        references::replace(&mut self.root, Kind::Material, &material_map);

        let accessors = items(&self.root, Kind::Accessor);
        let roles = references::accessor_roles(&self.root);
        let mut groups = HashMap::<Value, Vec<usize>>::new();
        for (id, accessor) in accessors.iter().enumerate() {
            let Some(layout) = Layout::new(accessor) else {
                return Err(Error::Failed(format!(
                    "invalid glTF accessor layout at {id}"
                )));
            };
            // Vertex, index and generic data may require different storage classes.
            let view = index(&accessor["bufferView"]).map(|index| &self.root["bufferViews"][index]);
            let stride = view
                .and_then(|view| index(&view["byteStride"]))
                .unwrap_or(layout.size);
            let target = view.map_or(Value::Null, |view| view["target"].clone());
            let mut view_metadata = view.and_then(Value::as_object).cloned().unwrap_or_default();
            for key in ["buffer", "byteOffset", "byteLength", "byteStride", "target"] {
                view_metadata.remove(key);
            }
            let mut properties = accessor.clone();
            let fields = properties.as_object_mut().expect("glTF accessor object");
            fields.remove("bufferView");
            fields.remove("byteOffset");
            if !has_sparse_metadata(accessor) {
                fields.remove("sparse");
            }
            groups
                .entry(json!([
                    properties,
                    target,
                    stride,
                    view_metadata,
                    roles[id]
                ]))
                .or_default()
                .push(id);
        }
        let mut mapping: Vec<_> = (0..accessors.len()).collect();
        for group in groups.values().filter(|group| group.len() > 1) {
            let first = &accessors[group[0]];
            let layout = Layout::new(first).expect("layout checked above");
            // Chunked backing may be sparse enough that reading every declared zero is costly.
            if index(&first["count"])
                .unwrap_or_default()
                .saturating_mul(layout.size)
                > 256 * 1024 * 1024
            {
                continue;
            }
            let mut seen = HashMap::<u64, Vec<usize>>::new();
            for &id in group {
                ctx.execution().check()?;
                let bytes = self.logical_bytes(id, layout.size)?;
                let mut hash = DefaultHasher::new();
                bytes.hash(&mut hash);
                let keys = seen.entry(hash.finish()).or_default();
                for &original in keys.iter() {
                    if self.logical_bytes(original, layout.size)? == bytes {
                        mapping[id] = original;
                        removed += 1;
                        break;
                    }
                }
                if mapping[id] == id {
                    keys.push(id);
                }
            }
        }
        references::replace(&mut self.root, Kind::Accessor, &mapping);
        Ok(removed)
    }

    fn embed_images(&mut self, ctx: &Ctx) -> Result<(), Error> {
        let count = items(&self.root, Kind::Image).len();
        for index in 0..count {
            let image = &self.root["images"][index];
            if let Some(uri) = image["uri"].as_str() {
                let bytes = self.model.resource(ctx, uri)?;
                let mime = image["mimeType"]
                    .as_str()
                    .or_else(|| image_mime(&bytes))
                    .ok_or_else(|| {
                        Error::Usage(format!("cannot infer MIME type for glTF image {index}"))
                    })?
                    .to_owned();
                let view = self.append_view(json!({}), &bytes);
                let image = &mut self.root["images"][index];
                image
                    .as_object_mut()
                    .expect("glTF image object")
                    .remove("uri");
                image["bufferView"] = json!(view);
                image["mimeType"] = json!(mime);
            }
        }
        Ok(())
    }

    pub(super) fn finish(
        mut self,
        ctx: &Ctx,
        glb: bool,
        embed_images: bool,
    ) -> Result<Vec<u8>, Error> {
        if embed_images {
            self.embed_images(ctx)?;
        }
        let bin = self.pack_buffers(glb)?;
        if glb {
            let json = serde_json::to_vec(&self.root).map_err(encode_error)?;
            let length = 20_usize
                .saturating_add(json.len().next_multiple_of(4))
                .saturating_add(
                    bin.as_ref()
                        .map_or(0, |bin| 8 + bin.len().next_multiple_of(4)),
                );
            let length = u32::try_from(length)
                .map_err(|_| Error::Failed("glTF output exceeds the GLB size limit".into()))?;
            let glb = Glb {
                header: Header {
                    magic: *b"glTF",
                    version: 2,
                    length,
                },
                json: Cow::Owned(json),
                bin: bin.map(Cow::Owned),
            };
            return glb.to_vec().map_err(encode_error);
        }
        let mut json = serde_json::to_vec_pretty(&self.root).map_err(encode_error)?;
        json.push(b'\n');
        Ok(json)
    }

    pub(super) fn unused_buffer_data(&self) -> Result<(usize, bool), Error> {
        let mut unused_buffers = 0;
        let mut gaps = false;
        for (ranges, bytes) in self.ranges()?.iter().zip(&self.model.buffers) {
            if ranges.is_empty() {
                unused_buffers += 1;
            }
            let mut end: usize = 0;
            for range in ranges {
                gaps |= range.start > offset_with_alignment(end, range.start);
                end = end.max(range.end);
            }
            gaps |= bytes.len() > end;
        }
        Ok((unused_buffers, gaps || unused_buffers > 0))
    }

    fn ranges(&self) -> Result<Vec<Vec<ViewRange>>, Error> {
        let mut ranges = vec![Vec::new(); self.model.buffers.len() + 1];
        for (id, view) in items(&self.root, Kind::View).iter().enumerate() {
            let invalid = || Error::Failed(format!("invalid glTF buffer view {id} range"));
            let source = index(&view["buffer"]).ok_or_else(invalid)?;
            let start = index(&view["byteOffset"]).unwrap_or_default();
            let length = index(&view["byteLength"])
                .filter(|&length| length > 0)
                .ok_or_else(invalid)?;
            let end = start.checked_add(length).ok_or_else(invalid)?;
            ranges
                .get_mut(source)
                .ok_or_else(invalid)?
                .push(ViewRange { start, end, id });
        }
        for views in &mut ranges {
            views.sort_unstable();
        }
        Ok(ranges)
    }

    fn pack_buffers(&mut self, glb: bool) -> Result<Option<Vec<u8>>, Error> {
        let ranges = self.ranges()?;
        let mut data = vec![Vec::new(); ranges.len()];
        let sources = self
            .model
            .buffers
            .iter()
            .chain(std::iter::once(&self.generated));
        for (source, (ranges, bytes)) in ranges.into_iter().zip(sources).enumerate() {
            // Generated views can share the first buffer, including the BIN chunk of a GLB.
            let destination = if source == self.model.buffers.len() {
                0
            } else {
                source
            };
            let packed = &mut data[destination];
            let mut cluster = None::<(usize, usize, usize)>;
            for ViewRange { start, end, id } in ranges {
                let invalid = || Error::Failed(format!("invalid glTF buffer view {id} range"));
                let offset = match cluster {
                    Some((cluster_start, cluster_end, offset)) if start <= cluster_end => {
                        if end > cluster_end {
                            packed.extend_from_slice(
                                bytes.get(cluster_end..end).ok_or_else(invalid)?,
                            );
                            cluster = Some((cluster_start, end, offset));
                        }
                        offset + (start - cluster_start)
                    }
                    _ => {
                        let offset = offset_with_alignment(packed.len(), start);
                        packed.resize(offset, 0);
                        packed.extend_from_slice(bytes.get(start..end).ok_or_else(invalid)?);
                        cluster = Some((start, end, offset));
                        offset
                    }
                };
                let view = &mut self.root["bufferViews"][id];
                view["buffer"] = json!(destination);
                view["byteOffset"] = json!(offset);
            }
        }

        let mut buffers = Vec::new();
        let mut buffer_mapping = vec![0; data.len()];
        let mut bin = None;
        for (index, bytes) in data
            .into_iter()
            .enumerate()
            .filter(|(_, bytes)| !bytes.is_empty())
        {
            let mut object = self.root["buffers"][index]
                .as_object()
                .cloned()
                .unwrap_or_default();
            object.insert("byteLength".into(), json!(bytes.len()));
            if glb && buffers.is_empty() {
                object.remove("uri");
                bin = Some(bytes);
            } else {
                object.insert(
                    "uri".into(),
                    json!(format!(
                        "data:application/octet-stream;base64,{}",
                        STANDARD.encode(bytes)
                    )),
                );
            }
            buffer_mapping[index] = buffers.len();
            buffers.push(Value::Object(object));
        }
        if let Some(views) = self
            .root
            .get_mut("bufferViews")
            .and_then(Value::as_array_mut)
        {
            for view in views {
                let buffer = index(&view["buffer"]).expect("validated buffer index");
                view["buffer"] = json!(buffer_mapping[buffer]);
            }
        }
        let root = self.root.as_object_mut().expect("glTF root");
        if buffers.is_empty() {
            root.remove("buffers");
        } else {
            root.insert("buffers".into(), Value::Array(buffers));
        }
        Ok(bin)
    }
}

fn offset_with_alignment(length: usize, original: usize) -> usize {
    length + original.wrapping_sub(length) % 4
}

fn push(root: &mut Value, key: &str, value: Value) -> usize {
    let array = root
        .as_object_mut()
        .expect("glTF root")
        .entry(key)
        .or_insert_with(|| json!([]))
        .as_array_mut()
        .expect("glTF object array");
    let index = array.len();
    array.push(value);
    index
}

fn pad(buffer: &mut Vec<u8>) {
    buffer.resize(buffer.len().next_multiple_of(4), 0);
}

fn encode_error(error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("could not encode glTF output: {error}"))
}

fn image_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Some("image/jpeg")
    } else if bytes.starts_with(b"\xabKTX 20\xbb\r\n\x1a\n") {
        Some("image/ktx2")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Some("image/webp")
    } else if matches!(bytes.get(4..12), Some(b"ftypavif" | b"ftypavis")) {
        Some("image/avif")
    } else {
        None
    }
}

pub(super) fn has_sparse_metadata(accessor: &Value) -> bool {
    let sparse = &accessor["sparse"];
    [sparse, &sparse["indices"], &sparse["values"]]
        .iter()
        .any(|value| !value["extras"].is_null() || !value["extensions"].is_null())
}

#[derive(Clone, Copy, Debug)]
pub(super) struct Layout {
    pub(super) component: u64,
    pub(super) size: usize,
    pub(super) width: usize,
    pub(super) rows: usize,
    pub(super) columns: usize,
    pub(super) pitch: usize,
}

impl Layout {
    pub(super) fn new(accessor: &Value) -> Option<Self> {
        let component = accessor["componentType"].as_u64()?;
        let width = match component {
            5120 | 5121 => 1,
            5122 | 5123 => 2,
            5125 | 5126 => 4,
            _ => return None,
        };
        let (rows, columns) = match accessor["type"].as_str()? {
            "SCALAR" => (1_usize, 1),
            "VEC2" => (2, 1),
            "VEC3" => (3, 1),
            "VEC4" => (4, 1),
            "MAT2" => (2, 2),
            "MAT3" => (3, 3),
            "MAT4" => (4, 4),
            _ => return None,
        };
        let pitch = if columns > 1 {
            (rows * width).next_multiple_of(4)
        } else {
            rows * width
        };
        Some(Self {
            component,
            size: (columns - 1) * pitch + rows * width,
            width,
            rows,
            columns,
            pitch,
        })
    }
}
