//! Triangle density in mesh coordinates and in a scene's node instances.

#[cfg(test)]
mod tests;

use std::io::{self, Write};
use std::path::PathBuf;

use clap::Args;
use gltf::{Document, mesh::Mode};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{Command, Ctx, Effect, Error, Meta, Registry, Render};

use crate::model::Model;

const DEFAULT_RESOLUTION: u8 = 16;
const MAX_RESOLUTION: u8 = 64;
const EDGE_BINS: u8 = 8;

pub(crate) fn register(registry: &mut Registry) {
    registry.add(Density);
}

struct Density;

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
struct Input {
    /// glTF or GLB model to analyze.
    #[arg(value_name = "MODEL")]
    model: PathBuf,
    /// Scene index. Defaults to the model's default scene or first scene.
    #[arg(long)]
    scene: Option<usize>,
    /// Number of voxels along the longest axis of each node or mesh.
    #[arg(long, default_value_t = DEFAULT_RESOLUTION, value_parser = clap::value_parser!(u8).range(1..=i64::from(MAX_RESOLUTION)))]
    #[schemars(range(min = 1, max = 64))]
    #[serde(default = "default_resolution")]
    voxel_resolution: u8,
}

const fn default_resolution() -> u8 {
    DEFAULT_RESOLUTION
}

#[derive(Debug, JsonSchema, Serialize)]
struct Output {
    path: String,
    scene: Option<usize>,
    voxel_resolution: u8,
    total_triangles: usize,
    meshes: Vec<MeshDensity>,
    nodes: Vec<NodeDensity>,
}

#[derive(Debug, JsonSchema, Serialize)]
struct MeshDensity {
    mesh: usize,
    name: Option<String>,
    #[serde(flatten)]
    stats: Stats,
}

#[derive(Debug, JsonSchema, Serialize)]
struct NodeDensity {
    node: usize,
    name: Option<String>,
    mesh: usize,
    triangle_share: f64,
    #[serde(flatten)]
    stats: Stats,
}

#[derive(Debug, Default, JsonSchema, Serialize)]
struct Stats {
    triangles: usize,
    degenerate_triangles: usize,
    bounds: Option<Bounds>,
    bounding_box_area: f64,
    surface_area: f64,
    triangles_per_bounding_box_area: Option<f64>,
    triangles_per_surface_area: Option<f64>,
    edge_lengths: Option<EdgeLengths>,
    voxel_size: Option<f64>,
    voxel_clusters: Vec<VoxelCluster>,
}

#[derive(Clone, Copy, Debug, JsonSchema, Serialize)]
struct Bounds {
    min: Point,
    max: Point,
}

#[derive(Debug, JsonSchema, Serialize)]
struct EdgeLengths {
    minimum: f64,
    maximum: f64,
    mean: f64,
    /// Equal-width bins between minimum and maximum, including the maximum in the last bin.
    histogram: [u64; EDGE_BINS as usize],
}

#[derive(Debug, JsonSchema, Serialize)]
struct VoxelCluster {
    min_cell: [u8; 3],
    max_cell: [u8; 3],
    voxels: usize,
    triangles: usize,
    peak_cell_triangles: usize,
}

impl Command for Density {
    type Input = Input;
    type Output = Output;

    const META: Meta = Meta {
        path: &["gltf", "density"],
        summary: "Rank glTF nodes and measure triangle density in nodes and meshes",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[
            "gltf density model.glb",
            "gltf density model.gltf --scene 0 --format json",
        ],
    };

    fn run(&self, ctx: &Ctx, input: Input) -> Result<Output, Error> {
        if !(1..=MAX_RESOLUTION).contains(&input.voxel_resolution) {
            return Err(Error::Usage(format!(
                "voxel resolution must be between 1 and {MAX_RESOLUTION}"
            )));
        }
        let model = Model::load(ctx, &input.model)?;
        let path = ctx.relative(&input.model);
        let estimated_bytes = working_bytes(&model.document, input.voxel_resolution);
        ctx.cpu(estimated_bytes, || {
            analyze(ctx, &model, path, input.scene, input.voxel_resolution)
        })?
    }
}

impl Render for Output {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        if let Some(scene) = self.scene {
            writeln!(
                out,
                "{} (scene {scene}): {} triangles",
                self.path, self.total_triangles
            )?;
        } else {
            writeln!(out, "{}: {} triangles", self.path, self.total_triangles)?;
        }
        for node in &self.nodes {
            write!(out, "  node {}", node.node)?;
            if let Some(name) = &node.name {
                write!(out, " ({name})")?;
            }
            write!(out, " [{:.2}%]", node.triangle_share * 100.0)?;
            node.stats.render(out)?;
        }
        for mesh in &self.meshes {
            write!(out, "  mesh {}", mesh.mesh)?;
            if let Some(name) = &mesh.name {
                write!(out, " ({name})")?;
            }
            mesh.stats.render(out)?;
        }
        Ok(())
    }
}

impl Stats {
    fn render(&self, out: &mut dyn Write) -> io::Result<()> {
        write!(out, ": {} triangles", self.triangles)?;
        if let Some(density) = self.triangles_per_bounding_box_area {
            write!(out, ", {density:.3} per bounding-box area")?;
        }
        if let Some(density) = self.triangles_per_surface_area {
            write!(out, ", {density:.3} per surface area")?;
        }
        writeln!(out, ", {} voxel clusters", self.voxel_clusters.len())
    }
}

fn working_bytes(document: &Document, resolution: u8) -> u64 {
    // Geometry is decoded one mesh at a time. Scene transforms stay live across meshes.
    let mesh_bytes = document
        .meshes()
        .map(|mesh| {
            mesh.primitives()
                .filter(|primitive| is_triangle_mode(primitive.mode()))
                .fold(0u64, |bytes, primitive| {
                    let positions = primitive.get(&gltf::Semantic::Positions);
                    let positions = positions.as_ref().map_or(0, gltf::Accessor::count) as u64;
                    let indices = primitive.indices();
                    let indices = indices.as_ref().map_or(0, gltf::Accessor::count) as u64;
                    bytes
                        .saturating_add(positions.saturating_mul(size_of::<[f32; 3]>() as u64))
                        .saturating_add(indices.saturating_mul(size_of::<u32>() as u64))
                        .saturating_add((2 * size_of::<Geometry>()) as u64)
                })
        })
        .max()
        .unwrap_or_default();
    let scene_bytes = (document.nodes().len() as u64).saturating_mul(
        (2 * (size_of::<Instance>() + size_of::<(gltf::Node<'_>, Matrix)>()) + 2) as u64,
    );
    let voxel_bytes = u64::from(resolution).pow(3)
        * (size_of::<usize>() + 2 * (size_of::<VoxelCluster>() + size_of::<([u8; 3], usize)>()))
            as u64;
    mesh_bytes
        .saturating_add(scene_bytes)
        .saturating_add(voxel_bytes)
}

fn analyze(
    ctx: &Ctx,
    model: &Model,
    path: String,
    scene: Option<usize>,
    resolution: u8,
) -> Result<Output, Error> {
    let (scene, mut instances) = scene_instances(ctx, &model.document, scene)?;
    let mut meshes = Vec::new();
    let mut nodes = Vec::new();
    for mesh in model.document.meshes() {
        ctx.execution().check()?;
        let contextualize = |error| match error {
            Error::Cancelled => error,
            _ => Error::Failed(format!("{path}: mesh {}: {error}", mesh.index())),
        };
        let geometry = mesh
            .primitives()
            .filter_map(|primitive| {
                let mode = primitive.mode();
                is_triangle_mode(mode).then(|| Geometry::new(model, &primitive))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(contextualize)?;
        let stats = measure(ctx, &geometry, IDENTITY, resolution).map_err(contextualize)?;
        for instance in instances[mesh.index()].drain(..) {
            // Mutant (`mutant_gltf_density_local_node`): omit the node's world transform.
            let transform = if cfg!(mutant = "mutant_gltf_density_local_node") {
                IDENTITY
            } else {
                instance.transform
            };
            let stats = measure(ctx, &geometry, transform, resolution).map_err(contextualize)?;
            nodes.push(NodeDensity {
                node: instance.node,
                name: instance.name,
                mesh: mesh.index(),
                triangle_share: 0.0,
                stats,
            });
        }
        meshes.push(MeshDensity {
            mesh: mesh.index(),
            name: mesh.name().map(str::to_owned),
            stats,
        });
    }
    let total_triangles = nodes
        .iter()
        .try_fold(0usize, |total, node| {
            total.checked_add(node.stats.triangles)
        })
        .ok_or_else(|| Error::Failed("triangle count overflow".into()))?;
    for node in &mut nodes {
        if total_triangles != 0 {
            node.triangle_share =
                count_as_float(node.stats.triangles) / count_as_float(total_triangles);
        }
    }
    // Mutant (`mutant_gltf_density_unsorted_nodes`): leave node rows in mesh order.
    if !cfg!(mutant = "mutant_gltf_density_unsorted_nodes") {
        nodes.sort_unstable_by_key(|node| (std::cmp::Reverse(node.stats.triangles), node.node));
    }
    Ok(Output {
        path,
        scene,
        voxel_resolution: resolution,
        total_triangles,
        meshes,
        nodes,
    })
}

struct Instance {
    node: usize,
    name: Option<String>,
    transform: Matrix,
}

fn scene_instances(
    ctx: &Ctx,
    document: &Document,
    scene: Option<usize>,
) -> Result<(Option<usize>, Vec<Vec<Instance>>), Error> {
    let scene = if let Some(index) = scene {
        Some(
            document
                .scenes()
                .nth(index)
                .ok_or_else(|| Error::Usage(format!("scene index {index} does not exist")))?,
        )
    } else {
        document
            .default_scene()
            .or_else(|| document.scenes().next())
    };
    let mut has_parent = vec![false; document.nodes().len()];
    for node in document.nodes() {
        for child in node.children() {
            if std::mem::replace(&mut has_parent[child.index()], true) {
                return Err(Error::Failed(format!(
                    "node {} has more than one parent",
                    child.index()
                )));
            }
        }
    }
    let roots: Vec<_> = if let Some(scene) = &scene {
        scene.nodes().collect()
    } else {
        document
            .nodes()
            .filter(|node| !has_parent[node.index()])
            .collect()
    };
    if roots.iter().any(|node| has_parent[node.index()]) {
        return Err(Error::Failed("a scene root is also a child node".into()));
    }
    let mut by_mesh: Vec<_> = document.meshes().map(|_| Vec::new()).collect();
    let mut pending: Vec<_> = roots.into_iter().map(|node| (node, IDENTITY)).collect();
    let mut visited = vec![false; has_parent.len()];
    while let Some((node, parent)) = pending.pop() {
        ctx.execution().check()?;
        if std::mem::replace(&mut visited[node.index()], true) {
            return Err(Error::Failed(format!(
                "node {} appears twice in the scene",
                node.index()
            )));
        }
        let local = node
            .transform()
            .matrix()
            .map(|column| column.map(f64::from));
        let transform = multiply(parent, local);
        if local[0][3] != 0.0
            || local[1][3] != 0.0
            || local[2][3] != 0.0
            || (local[3][3] - 1.0).abs() > f64::EPSILON
            || !transform
                .iter()
                .flatten()
                .all(|coordinate| coordinate.is_finite())
        {
            return Err(Error::Failed(format!(
                "node {} has an invalid world transform",
                node.index()
            )));
        }
        if let Some(mesh) = node.mesh() {
            if node.extension_value("EXT_mesh_gpu_instancing").is_some() {
                return Err(Error::Failed(format!(
                    "node {} uses unsupported EXT_mesh_gpu_instancing",
                    node.index()
                )));
            }
            by_mesh[mesh.index()].push(Instance {
                node: node.index(),
                name: node.name().map(str::to_owned),
                transform,
            });
        }
        pending.extend(node.children().map(|child| (child, transform)));
    }
    if scene.is_none() && visited.iter().any(|visited| !visited) {
        return Err(Error::Failed("node hierarchy contains a cycle".into()));
    }
    Ok((scene.map(|scene| scene.index()), by_mesh))
}

struct Geometry {
    positions: Vec<[f32; 3]>,
    indices: Option<Vec<u32>>,
    mode: Mode,
    triangles: usize,
}

impl Geometry {
    fn new(model: &Model, primitive: &gltf::Primitive<'_>) -> Result<Self, Error> {
        let positions = model.primitive_positions(primitive)?;
        let indices = model.primitive_indices(primitive)?;
        let mode = primitive.mode();
        let count = indices.as_ref().map_or(positions.len(), Vec::len);
        let triangles = match mode {
            Mode::Triangles if count >= 3 && count.is_multiple_of(3) => count / 3,
            Mode::TriangleStrip | Mode::TriangleFan if count >= 3 => count - 2,
            _ => {
                return Err(Error::Failed(format!(
                    "primitive {} has an invalid triangle element count {count}",
                    primitive.index()
                )));
            }
        };
        if indices
            .iter()
            .flatten()
            .any(|index| *index as usize >= positions.len())
        {
            return Err(Error::Failed(format!(
                "primitive {} contains a vertex index outside POSITION",
                primitive.index()
            )));
        }
        // Mutant (`mutant_gltf_density_strip_fan_ignored`): skip triangles outside list primitives.
        let triangles =
            if cfg!(mutant = "mutant_gltf_density_strip_fan_ignored") && mode != Mode::Triangles {
                0
            } else {
                triangles
            };
        Ok(Self {
            positions,
            indices,
            mode,
            triangles,
        })
    }

    fn triangles(&self) -> impl Iterator<Item = [Point; 3]> + '_ {
        (0..self.triangles).map(move |index| {
            let vertices = match self.mode {
                Mode::Triangles => [index * 3, index * 3 + 1, index * 3 + 2],
                Mode::TriangleStrip if index.is_multiple_of(2) => [index, index + 1, index + 2],
                Mode::TriangleStrip => [index + 1, index, index + 2],
                Mode::TriangleFan => [0, index + 1, index + 2],
                _ => unreachable!("triangle primitive modes were checked before decoding"),
            };
            vertices.map(|index| {
                let vertex = self
                    .indices
                    .as_ref()
                    .map_or(index, |indices| indices[index] as usize);
                self.positions[vertex].map(f64::from)
            })
        })
    }
}

fn is_triangle_mode(mode: Mode) -> bool {
    matches!(
        mode,
        Mode::Triangles | Mode::TriangleStrip | Mode::TriangleFan
    )
}

fn measure(
    ctx: &Ctx,
    geometry: &[Geometry],
    transform: Matrix,
    resolution: u8,
) -> Result<Stats, Error> {
    let local_triangles = || geometry.iter().flat_map(Geometry::triangles);
    let Some([first_vertex, ..]) = local_triangles().next() else {
        return Ok(Stats::default());
    };
    // Mutant (`mutant_gltf_density_loses_local_detail`): rotate absolute vertices before
    // calculating differences, losing small edges far from the mesh's origin.
    let loses_detail = cfg!(mutant = "mutant_gltf_density_loses_local_detail");
    let origin = if loses_detail { [0.0; 3] } else { first_vertex };
    let triangles = || {
        local_triangles().map(|local| {
            let points = local.map(|point| direction(transform, difference(point, origin)));
            let sides = if loses_detail {
                edges(points)
            } else {
                edges(local).map(|edge| direction(transform, edge))
            };
            (points, sides)
        })
    };
    let mut totals = Totals::default();
    for (index, (points, sides)) in triangles().enumerate() {
        if index.is_multiple_of(4096) {
            ctx.execution().check()?;
        }
        totals.add_triangle(points, sides)?;
    }
    let Some(bounds) = totals.bounds else {
        return Ok(Stats::default());
    };
    let size = difference(bounds.max, bounds.min);
    let [x, y, z] = size;
    let box_area = 2.0 * (x * y + y * z + z * x);
    let voxel_size = x.max(y).max(z) / f64::from(resolution);
    let translation = add(
        direction(transform, origin),
        std::array::from_fn(|axis| transform[3][axis]),
    );
    let world_bounds = Bounds {
        min: add(bounds.min, translation),
        max: add(bounds.max, translation),
    };
    let mean = totals.edge_sum / (3.0 * count_as_float(totals.triangles));
    let box_density = density(totals.triangles, box_area);
    let surface_density = density(totals.triangles, totals.area);
    if [box_area, totals.area, voxel_size, mean]
        .into_iter()
        .chain(world_bounds.min)
        .chain(world_bounds.max)
        .chain(box_density)
        .chain(surface_density)
        .any(|value| !value.is_finite())
    {
        return Err(Error::Failed(
            "triangle density is outside the finite numeric range".into(),
        ));
    }
    let mut histogram = [0; EDGE_BINS as usize];
    let mut grid = VoxelGrid::new(resolution);
    for (index, (triangle, sides)) in triangles().enumerate() {
        if index.is_multiple_of(4096) {
            ctx.execution().check()?;
        }
        // Mutant (`mutant_gltf_density_edges_ignored`): leave the edge distribution empty.
        if !cfg!(mutant = "mutant_gltf_density_edges_ignored") {
            for length in sides.map(norm) {
                let bin = bucket(
                    length - totals.minimum_edge,
                    totals.maximum_edge - totals.minimum_edge,
                    EDGE_BINS,
                );
                histogram[usize::from(bin)] += 1;
            }
        }
        let centroid = std::array::from_fn(|axis| {
            triangle[0][axis] / 3.0 + triangle[1][axis] / 3.0 + triangle[2][axis] / 3.0
        });
        let cell = difference(centroid, bounds.min)
            .map(|coordinate| bucket(coordinate, x.max(y).max(z), resolution));
        grid.insert(cell);
    }
    Ok(Stats {
        triangles: totals.triangles,
        degenerate_triangles: totals.degenerate,
        bounds: Some(world_bounds),
        bounding_box_area: box_area,
        surface_area: totals.area,
        triangles_per_bounding_box_area: box_density,
        triangles_per_surface_area: surface_density,
        edge_lengths: Some(EdgeLengths {
            minimum: totals.minimum_edge,
            maximum: totals.maximum_edge,
            mean,
            histogram,
        }),
        voxel_size: Some(voxel_size),
        voxel_clusters: grid.clusters(),
    })
}

struct Totals {
    bounds: Option<Bounds>,
    triangles: usize,
    degenerate: usize,
    area: f64,
    minimum_edge: f64,
    maximum_edge: f64,
    edge_sum: f64,
}

impl Default for Totals {
    fn default() -> Self {
        Self {
            bounds: None,
            triangles: 0,
            degenerate: 0,
            area: 0.0,
            minimum_edge: f64::INFINITY,
            maximum_edge: 0.0,
            edge_sum: 0.0,
        }
    }
}

impl Totals {
    fn add_triangle(&mut self, triangle: [Point; 3], [a, b, c]: [Point; 3]) -> Result<(), Error> {
        if !triangle.iter().flatten().all(|value| value.is_finite()) {
            return Err(Error::Failed(
                "transformed vertices are outside the finite numeric range".into(),
            ));
        }
        let area = norm(cross(a, b)) / 2.0;
        // Mutant (`mutant_gltf_density_surface_ignored`): omit each triangle's area from the total.
        if !cfg!(mutant = "mutant_gltf_density_surface_ignored") {
            self.area += area;
        }
        self.triangles += 1;
        self.degenerate += usize::from(area == 0.0);
        for length in [a, b, c].map(norm) {
            self.minimum_edge = self.minimum_edge.min(length);
            self.maximum_edge = self.maximum_edge.max(length);
            self.edge_sum += length;
        }
        for point in triangle {
            let bounds = self.bounds.get_or_insert(Bounds {
                min: point,
                max: point,
            });
            for (axis, coordinate) in point.into_iter().enumerate() {
                bounds.min[axis] = bounds.min[axis].min(coordinate);
                bounds.max[axis] = bounds.max[axis].max(coordinate);
            }
        }
        Ok(())
    }
}

struct VoxelGrid {
    resolution: u8,
    cells: Vec<usize>,
}

impl VoxelGrid {
    fn new(resolution: u8) -> Self {
        Self {
            resolution,
            cells: vec![0; usize::from(resolution).pow(3)],
        }
    }

    fn index(&self, cell: [u8; 3]) -> usize {
        let [x, y, z] = cell.map(usize::from);
        let side = usize::from(self.resolution);
        x + side * (y + side * z)
    }

    fn cell(&self, mut index: usize) -> [u8; 3] {
        let side = usize::from(self.resolution);
        std::array::from_fn(|_| {
            let coordinate =
                u8::try_from(index % side).expect("coordinate is below the grid resolution");
            index /= side;
            coordinate
        })
    }

    fn insert(&mut self, cell: [u8; 3]) {
        let index = self.index(cell);
        self.cells[index] += 1;
    }

    fn clusters(mut self) -> Vec<VoxelCluster> {
        let mut clusters = Vec::new();
        for index in 0..self.cells.len() {
            let count = std::mem::take(&mut self.cells[index]);
            if count != 0 {
                clusters.push(self.cluster(self.cell(index), count));
            }
        }
        clusters.sort_unstable_by_key(|cluster| {
            (std::cmp::Reverse(cluster.triangles), cluster.min_cell)
        });
        clusters
    }

    fn cluster(&mut self, start: [u8; 3], count: usize) -> VoxelCluster {
        let mut cluster = VoxelCluster {
            min_cell: start,
            max_cell: start,
            voxels: 0,
            triangles: 0,
            peak_cell_triangles: 0,
        };
        let mut pending = vec![(start, count)];
        while let Some((cell, count)) = pending.pop() {
            cluster.voxels += 1;
            cluster.triangles += count;
            cluster.peak_cell_triangles = cluster.peak_cell_triangles.max(count);
            for axis in 0..3 {
                cluster.min_cell[axis] = cluster.min_cell[axis].min(cell[axis]);
                cluster.max_cell[axis] = cluster.max_cell[axis].max(cell[axis]);
                // Mutant (`mutant_gltf_density_voxel_neighbors_ignored`): each cell is its own cluster.
                if !cfg!(mutant = "mutant_gltf_density_voxel_neighbors_ignored") {
                    let neighbors = [cell[axis].checked_sub(1), cell[axis].checked_add(1)];
                    for coordinate in neighbors
                        .into_iter()
                        .flatten()
                        .filter(|value| *value < self.resolution)
                    {
                        let mut neighbor = cell;
                        neighbor[axis] = coordinate;
                        let index = self.index(neighbor);
                        let count = std::mem::take(&mut self.cells[index]);
                        if count != 0 {
                            pending.push((neighbor, count));
                        }
                    }
                }
            }
        }
        cluster
    }
}

type Point = [f64; 3];
type Matrix = [[f64; 4]; 4];

const IDENTITY: Matrix = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
    [0.0, 0.0, 0.0, 1.0],
];

fn multiply(left: Matrix, right: Matrix) -> Matrix {
    std::array::from_fn(|column| {
        std::array::from_fn(|row| {
            (0..4)
                .map(|axis| left[axis][row] * right[column][axis])
                .sum()
        })
    })
}

fn direction(matrix: Matrix, point: Point) -> Point {
    std::array::from_fn(|row| (0..3).map(|axis| matrix[axis][row] * point[axis]).sum())
}

fn add(left: Point, right: Point) -> Point {
    std::array::from_fn(|axis| left[axis] + right[axis])
}

fn difference(left: Point, right: Point) -> Point {
    std::array::from_fn(|axis| left[axis] - right[axis])
}

fn edges([a, b, c]: [Point; 3]) -> [Point; 3] {
    [difference(b, a), difference(c, a), difference(c, b)]
}

fn cross([left_x, left_y, left_z]: Point, [right_x, right_y, right_z]: Point) -> Point {
    [
        left_y * right_z - left_z * right_y,
        left_z * right_x - left_x * right_z,
        left_x * right_y - left_y * right_x,
    ]
}

fn norm([x, y, z]: Point) -> f64 {
    x.hypot(y).hypot(z)
}

fn density(triangles: usize, area: f64) -> Option<f64> {
    (area > 0.0).then(|| count_as_float(triangles) / area)
}

#[expect(
    clippy::cast_precision_loss,
    reason = "real-valued ratios and averages"
)]
fn count_as_float(count: usize) -> f64 {
    count as f64
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "clamped to 0..255"
)]
fn bucket(offset: f64, span: f64, bins: u8) -> u8 {
    if span == 0.0 {
        return 0;
    }
    (offset / span * f64::from(bins)).clamp(0.0, f64::from(bins - 1)) as u8
}
