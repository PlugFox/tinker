//! The original glTF document and workspace-contained access to its binary data.

use std::iter::FusedIterator;
use std::ops::Range;
use std::path::{Path, PathBuf};

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gltf::accessor::{DataType, Dimensions};
use gltf::json::validation::{Checked, Error as ValidationError};
use gltf::{Accessor, Document, Node, Primitive, Semantic, buffer};
use serde_json::Value;
use tinker_core::{Access, Ctx, Error};

#[derive(Debug)]
pub(crate) struct Model {
    pub(crate) json: Value,
    pub(crate) document: Document,
    pub(crate) buffers: Vec<Vec<u8>>,
    pub(crate) original: Vec<u8>,
    pub(crate) is_glb: bool,
    pub(crate) extra_glb_chunks: Vec<([u8; 4], Range<usize>)>,
    hierarchy_roots: Vec<usize>,
    directory: PathBuf,
}

#[derive(Debug)]
pub(crate) struct SceneRoots<'a> {
    pub(crate) index: Option<usize>,
    pub(crate) nodes: Vec<Node<'a>>,
}

impl Model {
    pub(crate) fn load(ctx: &Ctx, path: &Path) -> Result<Self, Error> {
        let original = ctx.read(path)?;
        Self::parse(ctx, path, original)
    }

    fn parse(ctx: &Ctx, path: &Path, original: Vec<u8>) -> Result<Self, Error> {
        let name = ctx.relative(path);
        let invalid = |message: &dyn std::fmt::Display| Error::Failed(format!("{name}: {message}"));
        let is_glb = original.starts_with(b"glTF");
        let chunks = if is_glb {
            glb_chunks(&original).map_err(|error| invalid(&error))?
        } else {
            Chunks {
                json: 0..original.len(),
                bin: None,
                extra: Vec::new(),
            }
        };
        let json_bytes = &original[chunks.json];
        let json = serde_json::from_slice(json_bytes).map_err(|error| invalid(&error))?;
        let root = core_root(json_bytes, &json).map_err(|error| invalid(&error))?;
        let document = checked_document(root).map_err(|error| invalid(&error))?;
        let hierarchy_roots = hierarchy_roots(&document).map_err(|error| invalid(&error))?;
        let directory = resource_directory(ctx, path)?;
        let buffers = load_buffers(
            ctx,
            &directory,
            &document,
            chunks.bin.map(|bin| &original[bin]),
        )
        .map_err(|error| match error {
            Error::Cancelled => error,
            _ => invalid(&error),
        })?;
        Ok(Self {
            json,
            document,
            buffers,
            original,
            is_glb,
            extra_glb_chunks: chunks.extra,
            hierarchy_roots,
            directory,
        })
    }

    pub(crate) fn scene_roots(&self, requested: Option<usize>) -> Result<SceneRoots<'_>, Error> {
        let scene = if let Some(index) = requested {
            Some(
                self.document
                    .scenes()
                    .nth(index)
                    .ok_or_else(|| Error::Usage(format!("scene index {index} does not exist")))?,
            )
        } else {
            self.document
                .default_scene()
                .or_else(|| self.document.scenes().next())
        };
        if let Some(scene) = scene {
            return Ok(SceneRoots {
                index: Some(scene.index()),
                nodes: scene.nodes().collect(),
            });
        }
        // Mutant (`mutant_gltf_implicit_roots_ignored`): leave scene-less models with no active nodes.
        let nodes = if cfg!(mutant = "mutant_gltf_implicit_roots_ignored") {
            Vec::new()
        } else {
            self.hierarchy_roots
                .iter()
                .map(|&index| {
                    self.document
                        .nodes()
                        .nth(index)
                        .expect("roots are document nodes")
                })
                .collect()
        };
        Ok(SceneRoots { index: None, nodes })
    }

    pub(crate) fn resource(&self, ctx: &Ctx, uri: &str) -> Result<Vec<u8>, Error> {
        resource(ctx, &self.directory, uri)
    }

    #[expect(
        clippy::needless_pass_by_value,
        reason = "glTF APIs return view handles by value"
    )]
    pub(crate) fn view_bytes(&self, view: buffer::View<'_>) -> Result<&[u8], Error> {
        let index = view.index();
        let bytes = self.buffers.get(view.buffer().index()).ok_or_else(|| {
            Error::Failed(format!("buffer view {index} references a missing buffer"))
        })?;
        let start = view.offset();
        // Mutant (`mutant_gltf_view_length_ignored`): allow reading through the end of the buffer.
        let end = if cfg!(mutant = "mutant_gltf_view_length_ignored") {
            Some(bytes.len())
        } else {
            start.checked_add(view.length())
        };
        end.and_then(|end| bytes.get(start..end)).ok_or_else(|| {
            Error::Failed(format!(
                "buffer view {index} extends beyond its available buffer"
            ))
        })
    }

    pub(crate) fn primitive_positions(
        &self,
        primitive: &Primitive<'_>,
    ) -> Result<Vec<[f32; 3]>, Error> {
        let accessor = primitive.get(&Semantic::Positions).ok_or_else(|| {
            Error::Failed(format!(
                "primitive {} has no POSITION attribute",
                primitive.index()
            ))
        })?;
        reject_draco_without_fallback(primitive, &accessor)?;
        let data_type = accessor.data_type();
        let quantized = self
            .document
            .extensions_used()
            .any(|name| name == "KHR_mesh_quantization")
            && matches!(
                data_type,
                DataType::I8 | DataType::U8 | DataType::I16 | DataType::U16
            );
        if accessor.dimensions() != Dimensions::Vec3 || !(data_type == DataType::F32 || quantized) {
            return Err(accessor_error(
                accessor.index(),
                "unsupported POSITION type",
            ));
        }
        self.vectors(accessor)
    }

    pub(crate) fn primitive_indices(
        &self,
        primitive: &Primitive<'_>,
    ) -> Result<Option<Vec<u32>>, Error> {
        let Some(accessor) = primitive.indices() else {
            return Ok(None);
        };
        reject_draco_without_fallback(primitive, &accessor)?;
        if accessor.dimensions() != Dimensions::Scalar
            || !matches!(
                accessor.data_type(),
                DataType::U8 | DataType::U16 | DataType::U32
            )
            || accessor.normalized()
        {
            return Err(accessor_error(accessor.index(), "unsupported index type"));
        }
        let sentinel = match accessor.data_type() {
            DataType::U8 => u32::from(u8::MAX),
            DataType::U16 => u32::from(u16::MAX),
            DataType::U32 => u32::MAX,
            _ => unreachable!("index type was checked before decoding"),
        };
        let index = accessor.index();
        let indices = self.collect_elements(accessor, |bytes| bytes.map_or(0, unsigned))?;
        if indices.contains(&sentinel) {
            return Err(accessor_error(index, "contains a primitive restart index"));
        }
        Ok(Some(indices))
    }

    pub(crate) fn vertex_weights(&self, accessor: Accessor<'_>) -> Result<Vec<[f32; 4]>, Error> {
        if accessor.dimensions() != Dimensions::Vec4
            || !matches!(
                accessor.data_type(),
                DataType::U8 | DataType::U16 | DataType::F32
            )
        {
            return Err(accessor_error(
                accessor.index(),
                "unsupported vertex weight type",
            ));
        }
        self.vectors(accessor)
    }

    fn vectors<const N: usize>(&self, accessor: Accessor<'_>) -> Result<Vec<[f32; N]>, Error> {
        let index = accessor.index();
        let data_type = accessor.data_type();
        let normalized = accessor.normalized();
        let vectors = self.collect_elements(accessor, |bytes| {
            let mut values = [0.0; N];
            if let Some(bytes) = bytes {
                for (value, component) in
                    values.iter_mut().zip(bytes.chunks_exact(data_type.size()))
                {
                    *value = component_float(data_type, normalized, component);
                }
            }
            values
        })?;
        if vectors.iter().flatten().any(|value| !value.is_finite()) {
            return Err(accessor_error(index, "contains a non-finite value"));
        }
        Ok(vectors)
    }

    fn collect_elements<T>(
        &self,
        accessor: Accessor<'_>,
        decode: impl FnMut(Option<&[u8]>) -> T,
    ) -> Result<Vec<T>, Error> {
        // An implicit zero accessor can declare billions of elements in a small JSON file.
        const MAX_IMPLICIT_BYTES: usize = 256 * 1024 * 1024;
        let index = accessor.index();
        let implicit = accessor.view().is_none();
        let elements = self.accessor_elements(accessor)?;
        let bytes = elements.len().saturating_mul(std::mem::size_of::<T>());
        if implicit && bytes > MAX_IMPLICIT_BYTES {
            return Err(accessor_error(
                index,
                "implicit accessor is too large to expand",
            ));
        }
        let mut decoded = Vec::new();
        decoded
            .try_reserve_exact(elements.len())
            .map_err(|error| accessor_error(index, error))?;
        decoded.extend(elements.map(decode));
        Ok(decoded)
    }

    /// Decode interleaving and sparse overrides. Absent base elements represent zeroes.
    #[expect(
        clippy::needless_pass_by_value,
        reason = "glTF APIs return accessor handles by value"
    )]
    pub(crate) fn accessor_elements(
        &self,
        accessor: Accessor<'_>,
    ) -> Result<AccessorElements<'_>, Error> {
        let index = accessor.index();
        let count = accessor.count();
        let (width, pitch) = element_layout(&accessor);
        let base = accessor
            .view()
            .map(|view| {
                let stride = view.stride().unwrap_or(pitch);
                self.rows(view, accessor.offset(), count, width, stride)
            })
            .transpose();
        let sparse = accessor
            .sparse()
            .map(|sparse| {
                let sparse_count = sparse.count();
                let indices = sparse.indices();
                let index_width = indices.index_type().size();
                let indices = self.rows(
                    indices.view(),
                    indices.offset(),
                    sparse_count,
                    index_width,
                    index_width,
                )?;
                let values = sparse.values();
                let values =
                    self.rows(values.view(), values.offset(), sparse_count, width, pitch)?;
                let mut previous = None;
                for slot in (0..sparse_count).map(|row| unsigned(indices.row(row)) as usize) {
                    if slot >= count || previous.is_some_and(|previous| previous >= slot) {
                        return Err(Error::Failed(
                            "sparse indices must be increasing and in range".into(),
                        ));
                    }
                    previous = Some(slot);
                }
                Ok(SparseRows {
                    indices,
                    values,
                    count: sparse_count,
                    cursor: 0,
                })
            })
            .transpose();
        let wrap = |error| accessor_error(index, error);
        Ok(AccessorElements {
            base: base.map_err(wrap)?,
            sparse: sparse.map_err(wrap)?,
            cursor: 0,
            count,
        })
    }

    fn rows(
        &self,
        view: buffer::View<'_>,
        offset: usize,
        count: usize,
        width: usize,
        stride: usize,
    ) -> Result<Rows<'_>, Error> {
        let available = self.view_bytes(view)?;
        let length = count
            .checked_sub(1)
            .map_or(Some(0), |last| last.checked_mul(stride)?.checked_add(width));
        let data = length.and_then(|length| available.get(offset..offset.checked_add(length)?));
        if let Some(data) = data.filter(|_| stride >= width) {
            return Ok(Rows {
                data,
                width,
                stride,
            });
        }
        Err(Error::Failed(
            "accessor extends beyond its buffer view or has an invalid stride".into(),
        ))
    }
}

fn core_root(bytes: &[u8], json: &Value) -> Result<gltf::json::Root, String> {
    const EXTENSION: &str = "KHR_animation_pointer";
    // Mutant (`mutant_gltf_pointer_rejected`): require core targets for pointer animation.
    if cfg!(mutant = "mutant_gltf_pointer_rejected")
        || !json["extensionsUsed"]
            .as_array()
            .is_some_and(|extensions| extensions.iter().any(|name| name == EXTENSION))
    {
        return gltf::json::Root::from_slice(bytes).map_err(|error| error.to_string());
    }

    // gltf-json 1.4 requires a node and a core path on each typed channel. The
    // extension allows clients to skip those channels. Keep them in Model::json
    // for reference analysis and the optional Khronos validation pass.
    let mut projection = json.clone();
    if let Some(animations) = projection
        .get_mut("animations")
        .and_then(Value::as_array_mut)
    {
        for (animation_index, animation) in animations.iter_mut().enumerate() {
            let samplers = animation["samplers"].as_array().map_or(0, Vec::len);
            if let Some(channels) = animation.get_mut("channels").and_then(Value::as_array_mut) {
                for (channel_index, channel) in channels.iter().enumerate() {
                    let target = &channel["target"];
                    if target["path"] == "pointer"
                        && (target.get("node").is_some()
                            || !target["extensions"][EXTENSION]["pointer"]
                                .as_str()
                                .is_some_and(|pointer| pointer.starts_with('/'))
                            || channel["sampler"]
                                .as_u64()
                                .is_none_or(|index| index >= samplers as u64))
                    {
                        return Err(format!(
                            "animations[{animation_index}].channels[{channel_index}]: invalid {EXTENSION} target or sampler"
                        ));
                    }
                }
                channels.retain(|channel| channel["target"]["path"] != "pointer");
            }
        }
    }
    serde_json::from_value(projection).map_err(|error| error.to_string())
}

fn checked_document(root: gltf::json::Root) -> Result<Document, String> {
    use gltf::json::validation::Validate as _;

    let version = root
        .asset
        .min_version
        .as_deref()
        .unwrap_or(&root.asset.version);
    if version != "2.0" {
        return Err(format!("unsupported glTF version {version}"));
    }
    // The upstream POSITION validator indexes this accessor before it reports invalid indices.
    for (mesh_index, mesh) in root.meshes.iter().enumerate() {
        for (primitive_index, primitive) in mesh.primitives.iter().enumerate() {
            if let Some(position) = primitive
                .attributes
                .get(&Checked::Valid(Semantic::Positions))
                && root.get(*position).is_none()
            {
                return Err(format!(
                    "meshes[{mesh_index}].primitives[{primitive_index}].attributes[POSITION]: index out of bounds"
                ));
            }
        }
    }

    let mut invalid = None;
    root.validate(&root, gltf::json::Path::new, &mut |path, error| {
        if invalid.is_some() || error == ValidationError::Unsupported {
            return;
        }
        let path = path();
        // An absent base view represents implicit zeros, or data supplied by an extension.
        if error == ValidationError::Missing
            && path.as_str().starts_with("accessors[")
            && path.as_str().ends_with("].bufferView")
        {
            return;
        }
        invalid = Some(format!("{path}: {error}"));
    });
    invalid.map_or_else(|| Ok(Document::from_json_without_validation(root)), Err)
}

fn hierarchy_roots(document: &Document) -> Result<Vec<usize>, String> {
    let mut has_parent = vec![false; document.nodes().len()];
    for node in document.nodes() {
        for child in node.children() {
            has_parent[child.index()] = true;
        }
    }
    let roots: Vec<_> = document
        .nodes()
        .filter(|node| !has_parent[node.index()])
        .collect();
    // Mutant (`mutant_gltf_hierarchy_unchecked`): accept invalid node hierarchies and transforms.
    if !cfg!(mutant = "mutant_gltf_hierarchy_unchecked") {
        validate_hierarchy(document, &has_parent, &roots)?;
    }
    Ok(roots.iter().map(Node::index).collect())
}

fn validate_hierarchy(
    document: &Document,
    has_parent: &[bool],
    roots: &[Node<'_>],
) -> Result<(), String> {
    for (index, node) in document.as_json().nodes.iter().enumerate() {
        if let Some(matrix) = node.matrix
            && (matrix[3] != 0.0
                || matrix[7] != 0.0
                || matrix[11] != 0.0
                || matrix[15].to_bits() != 1.0_f32.to_bits()
                || matrix.iter().any(|value| !value.is_finite()))
        {
            return Err(format!(
                "node {index} has a non-affine or non-finite matrix"
            ));
        }
    }
    let mut pending = roots.to_vec();
    let mut seen = vec![false; has_parent.len()];
    while let Some(node) = pending.pop() {
        if std::mem::replace(&mut seen[node.index()], true) {
            return Err(format!(
                "node {} occurs more than once in the node hierarchy",
                node.index()
            ));
        }
        pending.extend(node.children());
    }
    if seen.contains(&false) {
        return Err("node hierarchy contains a cycle".into());
    }
    let mut last_scene = vec![None; has_parent.len()];
    for scene in document.scenes() {
        for node in scene.nodes() {
            let index = node.index();
            if has_parent[index] {
                return Err(format!(
                    "scene {} root node {index} is also a child node",
                    scene.index()
                ));
            }
            if last_scene[index].replace(scene.index()) == Some(scene.index()) {
                return Err(format!(
                    "scene {} lists root node {index} more than once",
                    scene.index()
                ));
            }
        }
    }
    Ok(())
}

fn load_buffers(
    ctx: &Ctx,
    directory: &Path,
    document: &Document,
    mut bin: Option<&[u8]>,
) -> Result<Vec<Vec<u8>>, Error> {
    let mut buffers = Vec::new();
    for buffer in document.buffers() {
        ctx.execution().check()?;
        let index = buffer.index();
        let mut bytes = match buffer.source() {
            buffer::Source::Uri(uri) => resource(ctx, directory, uri)?,
            buffer::Source::Bin => {
                if let Some(bin) = bin.take_if(|_| index == 0) {
                    if bin.len().saturating_sub(buffer.length()) > 3 {
                        return Err(Error::Failed("GLB BIN chunk exceeds the first buffer by more than three padding bytes".into()));
                    }
                    bin.to_vec()
                } else if ["EXT_meshopt_compression", "KHR_meshopt_compression"]
                    .into_iter()
                    .any(|name| {
                        buffer
                            .extension_value(name)
                            .and_then(|value| value.get("fallback"))
                            == Some(&Value::Bool(true))
                    })
                {
                    buffers.push(Vec::new());
                    continue;
                } else {
                    return Err(Error::Failed(format!(
                        "buffer {index} has neither a URI nor a GLB BIN chunk"
                    )));
                }
            }
        };
        let length = buffer.length();
        if bytes.len() < length {
            return Err(Error::Failed(format!(
                "buffer {index} declares {length} bytes but only {} are available",
                bytes.len()
            )));
        }
        bytes.truncate(length);
        buffers.push(bytes);
    }
    if bin.is_some() {
        return Err(Error::Failed(
            "GLB BIN chunk has no corresponding first buffer".into(),
        ));
    }
    Ok(buffers)
}

fn resource_directory(ctx: &Ctx, model: &Path) -> Result<PathBuf, Error> {
    let directory = model.parent().unwrap_or(Path::new(""));
    if directory.is_relative() {
        return Ok(directory.to_owned());
    }
    if let Ok(relative) = directory.strip_prefix(ctx.root()) {
        return Ok(relative.to_owned());
    }
    let root = ctx.resolve(Path::new("."), Access::Read)?;
    let directory = ctx.resolve(directory, Access::Read)?;
    Ok(directory
        .strip_prefix(root)
        .unwrap_or(&directory)
        .to_owned())
}

fn resource(ctx: &Ctx, directory: &Path, uri: &str) -> Result<Vec<u8>, Error> {
    if let Some((scheme, data)) = uri.split_once(':')
        && scheme.eq_ignore_ascii_case("data")
    {
        let (metadata, payload) = data
            .split_once(',')
            .ok_or_else(|| Error::Failed("invalid data URI".into()))?;
        let bytes = percent_decode(payload)?;
        let is_base64 = metadata
            .rsplit_once(';')
            .is_some_and(|(_, format)| format.eq_ignore_ascii_case("base64"));
        return if is_base64 {
            STANDARD
                .decode(bytes)
                .map_err(|error| Error::Failed(format!("invalid Base64 data URI: {error}")))
        } else {
            Ok(bytes)
        };
    }
    let invalid = || Error::Failed(format!("expected a relative resource URI, found {uri:?}"));
    if uri.contains([':', '?', '#']) {
        return Err(invalid());
    }
    let decoded = String::from_utf8(percent_decode(uri)?).map_err(|_| invalid())?;
    let path = Path::new(&decoded);
    if decoded.is_empty() || decoded.contains(['\\', ':', '\0']) || path.has_root() {
        return Err(invalid());
    }
    // Ctx checks both traversal and symlink targets for relative reads.
    let resolved = directory.join(path);
    if resolved.is_absolute() {
        return Err(invalid());
    }
    // Mutant (`mutant_gltf_resource_escapes_workspace`): bypass relative path containment.
    if cfg!(mutant = "mutant_gltf_resource_escapes_workspace") {
        ctx.read(&ctx.root().join(resolved))
    } else {
        ctx.read(&resolved)
    }
}

fn percent_decode(input: &str) -> Result<Vec<u8>, Error> {
    let mut input = input.bytes();
    let mut decoded = Vec::with_capacity(input.len());
    while let Some(byte) = input.next() {
        if byte == b'%' {
            let high = input
                .next()
                .map(char::from)
                .and_then(|digit| digit.to_digit(16));
            let low = input
                .next()
                .map(char::from)
                .and_then(|digit| digit.to_digit(16));
            let (Some(high), Some(low)) = (high, low) else {
                return Err(Error::Failed(
                    "invalid percent escape in resource URI".into(),
                ));
            };
            decoded.push((high * 16 + low).to_le_bytes()[0]);
        } else {
            decoded.push(byte);
        }
    }
    Ok(decoded)
}

struct Chunks {
    json: Range<usize>,
    bin: Option<Range<usize>>,
    extra: Vec<([u8; 4], Range<usize>)>,
}

fn glb_chunks(bytes: &[u8]) -> Result<Chunks, &'static str> {
    let Some(&[_, version, length]) = bytes.as_chunks::<4>().0.first_chunk::<3>() else {
        return Err("truncated GLB header");
    };
    if u32::from_le_bytes(version) != 2 || u32::from_le_bytes(length) as usize != bytes.len() {
        return Err("invalid GLB version or length");
    }
    let mut offset = 12;
    let mut json = None;
    let mut bin = None;
    let mut extra = Vec::new();
    while offset < bytes.len() {
        let Some(&[length, kind]) = bytes[offset..].as_chunks::<4>().0.first_chunk::<2>() else {
            return Err("truncated GLB chunk header");
        };
        let length = u32::from_le_bytes(length) as usize;
        let start = offset + 8;
        let Some(end) = start.checked_add(length).filter(|end| *end <= bytes.len()) else {
            return Err("GLB chunk extends beyond the file");
        };
        if !length.is_multiple_of(4) {
            return Err("GLB chunk length is not four-byte aligned");
        }
        match &kind {
            b"JSON" if json.is_none() => json = Some(start..end),
            _ if json.is_none() => return Err("GLB must begin with a JSON chunk"),
            b"BIN\0" if bin.is_none() && extra.is_empty() => bin = Some(start..end),
            b"JSON" | b"BIN\0" => return Err("duplicate or misplaced GLB chunk"),
            _ => extra.push((kind, start..end)),
        }
        offset = end;
    }
    Ok(Chunks {
        json: json.ok_or("GLB has no JSON chunk")?,
        bin,
        extra,
    })
}

#[derive(Debug)]
struct Rows<'a> {
    data: &'a [u8],
    width: usize,
    stride: usize,
}

impl<'a> Rows<'a> {
    fn row(&self, index: usize) -> &'a [u8] {
        let start = index * self.stride;
        &self.data[start..start + self.width]
    }
}

#[derive(Debug)]
struct SparseRows<'a> {
    indices: Rows<'a>,
    values: Rows<'a>,
    count: usize,
    cursor: usize,
}

#[derive(Debug)]
pub(crate) struct AccessorElements<'a> {
    base: Option<Rows<'a>>,
    sparse: Option<SparseRows<'a>>,
    count: usize,
    cursor: usize,
}

impl<'a> Iterator for AccessorElements<'a> {
    type Item = Option<&'a [u8]>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.cursor == self.count {
            return None;
        }
        let index = self.cursor;
        self.cursor += 1;
        if let Some(sparse) = &mut self.sparse
            && sparse.cursor < sparse.count
            && unsigned(sparse.indices.row(sparse.cursor)) as usize == index
        {
            let bytes = sparse.values.row(sparse.cursor);
            sparse.cursor += 1;
            return Some(Some(bytes));
        }
        Some(self.base.as_ref().map(|base| base.row(index)))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let remaining = self.count - self.cursor;
        (remaining, Some(remaining))
    }
}

impl ExactSizeIterator for AccessorElements<'_> {}
impl FusedIterator for AccessorElements<'_> {}

fn element_layout(accessor: &Accessor<'_>) -> (usize, usize) {
    let columns = match accessor.dimensions() {
        Dimensions::Mat2 => 2,
        Dimensions::Mat3 => 3,
        Dimensions::Mat4 => 4,
        _ => return (accessor.size(), accessor.size()),
    };
    let column_width = columns * accessor.data_type().size();
    let column_stride = column_width.next_multiple_of(4);
    (
        (columns - 1) * column_stride + column_width,
        columns * column_stride,
    )
}

fn unsigned(bytes: &[u8]) -> u32 {
    let mut value = [0; 4];
    value[..bytes.len()].copy_from_slice(bytes);
    u32::from_le_bytes(value)
}

fn component_float(data_type: DataType, normalized: bool, bytes: &[u8]) -> f32 {
    let [a, ..] = *bytes else { unreachable!() };
    match data_type {
        DataType::I8 => {
            let value = f32::from(i8::from_le_bytes([a]));
            if normalized {
                (value / 127.0).max(-1.0)
            } else {
                value
            }
        }
        DataType::U8 => {
            let value = f32::from(a);
            if normalized { value / 255.0 } else { value }
        }
        DataType::I16 => {
            let value = f32::from(i16::from_le_bytes([a, bytes[1]]));
            if normalized {
                (value / 32_767.0).max(-1.0)
            } else {
                value
            }
        }
        DataType::U16 => {
            let value = f32::from(u16::from_le_bytes([a, bytes[1]]));
            if normalized { value / 65_535.0 } else { value }
        }
        DataType::F32 => f32::from_le_bytes([a, bytes[1], bytes[2], bytes[3]]),
        DataType::U32 => unreachable!("accessor type was checked before decoding"),
    }
}

fn reject_draco_without_fallback(
    primitive: &Primitive<'_>,
    accessor: &Accessor<'_>,
) -> Result<(), Error> {
    if primitive
        .extension_value("KHR_draco_mesh_compression")
        .is_some()
        && accessor.view().is_none()
    {
        return Err(accessor_error(
            accessor.index(),
            "Draco data has no uncompressed fallback",
        ));
    }
    Ok(())
}

fn accessor_error(index: usize, error: impl std::fmt::Display) -> Error {
    Error::Failed(format!("accessor {index}: {error}"))
}

#[cfg(test)]
mod pointer_tests {
    use std::path::Path;

    use serde_json::json;
    use tinker_core::Ctx;

    use super::Model;

    #[test]
    fn pointer_animation_loads_without_a_core_node_target() {
        let temporary = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(temporary.path(), Vec::new()).unwrap();
        let path = Path::new("animated.gltf");
        let mut document = json!({
            "asset": {"version": "2.0"},
            "extensionsUsed": ["KHR_animation_pointer"],
            "accessors": [
                {"componentType": 5126, "count": 1, "type": "SCALAR", "min": [0], "max": [0]},
                {"componentType": 5126, "count": 1, "type": "VEC4"}
            ],
            "materials": [{"pbrMetallicRoughness": {"baseColorFactor": [1, 1, 1, 1]}}],
            "animations": [{
                "channels": [{"sampler": 0, "target": {"path": "pointer", "extensions": {
                    "KHR_animation_pointer": {"pointer": "/materials/0/pbrMetallicRoughness/baseColorFactor"}
                }}}],
                "samplers": [{"input": 0, "output": 1}]
            }]
        });
        let model = Model::parse(&ctx, path, serde_json::to_vec(&document).unwrap()).unwrap();
        assert_eq!(model.json, document);
        assert_eq!(model.document.animations().count(), 1);

        document["animations"][0]["channels"][0]["sampler"] = json!(1);
        let error = Model::parse(&ctx, path, serde_json::to_vec(&document).unwrap()).unwrap_err();
        assert!(
            error
                .to_string()
                .contains("invalid KHR_animation_pointer target or sampler")
        );
    }
}
