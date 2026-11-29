//! Discover image roles from native platform manifests and validate icon geometry.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use image::GenericImageView;
use kurbo::{Affine, BezPath, Rect, Shape, Vec2};
use roxmltree::{Document, Node};
use serde::Deserialize;
use tinker_core::{Access, Ctx, Diagnostic, Error, Severity};

use crate::{finding, raster};

const ANDROID: &str = "http://schemas.android.com/apk/res/android";
const ANDROID_SAFE_ZONE: f64 = 66.0 / 108.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Icon {
    AppStore,
    Adaptive,
}

type Icons = BTreeMap<PathBuf, BTreeSet<Icon>>;

#[derive(Deserialize)]
struct Catalog {
    images: Vec<CatalogImage>,
}

#[derive(Deserialize)]
struct CatalogImage {
    filename: Option<String>,
    idiom: String,
    size: Option<String>,
}

pub(crate) fn discover(ctx: &Ctx) -> Result<Icons, Error> {
    let mut icons = Icons::new();
    let files = ctx.walk(&[], &[])?;
    let mut adaptive = BTreeSet::new();
    let mut resources: BTreeMap<_, Vec<_>> = BTreeMap::new();
    for file in &files {
        ctx.execution().check()?;
        if let Some(parent) = file.parent()
            && file.file_name().is_some_and(|name| name == "Contents.json")
            && parent.extension().is_some_and(|kind| kind == "appiconset")
            && let Some(text) = read_text(ctx, file)
            && let Ok(catalog) = serde_json::from_str::<Catalog>(&text)
        {
            for row in catalog.images {
                if (row.idiom == "ios-marketing"
                    || (row.idiom == "universal" && row.size.as_deref() == Some("1024x1024")))
                    && let Some(name) = row.filename.as_deref().map(Path::new)
                    && let [Component::Normal(_)] = name.components().collect::<Vec<_>>().as_slice()
                {
                    add(&mut icons, parent.join(name), Icon::AppStore);
                }
            }
        }
        let Some((root, kind, name)) = resource(file) else {
            continue;
        };
        if crate::check::is_xml(file)
            && let Some(text) = read_text(ctx, file)
            && text.contains("<adaptive-icon")
            && let Ok(xml) = Document::parse(&text)
            && xml.root_element().has_tag_name("adaptive-icon")
        {
            for layer in layers(xml.root_element()) {
                if let Some(reference) = layer
                    .attribute((ANDROID, "drawable"))
                    .and_then(|value| value.strip_prefix('@'))
                    .and_then(|value| value.split_once('/'))
                {
                    adaptive.insert((root.clone(), reference.0.to_owned(), reference.1.to_owned()));
                }
                if layer.descendants().any(|node| node.has_tag_name("vector")) {
                    add(&mut icons, file.clone(), Icon::Adaptive);
                }
            }
        }
        if raster::supported(file) || crate::check::is_xml(file) {
            resources.entry((root, kind, name)).or_default().push(file);
        }
    }
    for target in adaptive {
        if let Some(files) = resources.get(&target) {
            for file in files {
                add(&mut icons, (*file).clone(), Icon::Adaptive);
            }
        }
    }
    Ok(icons)
}

fn add(icons: &mut Icons, path: PathBuf, icon: Icon) {
    icons.entry(path).or_default().insert(icon);
}

fn resource(file: &Path) -> Option<(PathBuf, String, String)> {
    let directory = file.parent()?;
    let root = directory.parent()?;
    if root.file_name()? != "res" {
        return None;
    }
    let folder = directory.file_name()?.to_str()?;
    let kind = folder.split('-').next()?;
    if !matches!(kind, "drawable" | "mipmap") {
        return None;
    }
    Some((root.into(), kind.into(), file.file_stem()?.to_str()?.into()))
}

fn layers<'tree, 'input>(node: Node<'tree, 'input>) -> impl Iterator<Item = Node<'tree, 'input>> {
    node.children()
        .filter(|child| child.has_tag_name("foreground") || child.has_tag_name("monochrome"))
}

pub(crate) fn app_store(path: &str, raster: &raster::Raster) -> Vec<Diagnostic> {
    let mut diagnostics = Vec::new();
    let (width, height) = raster.dimensions();
    // Mutant (`mutant_image_store_icon_unchecked`): skip the App Store size and alpha contract.
    if !cfg!(mutant = "mutant_image_store_icon_unchecked") {
        if (width, height) != (1024, 1024) {
            diagnostics.push(finding(
                path,
                Severity::Error,
                "image/app-store-size",
                format!("App Store icon is {width} × {height}, expected 1024 × 1024"),
            ));
        }
        if raster.pixels.color().has_alpha() {
            diagnostics.push(finding(
                path,
                Severity::Error,
                "image/app-store-alpha",
                "App Store icon must have no alpha channel",
            ));
        }
    }
    diagnostics
}

pub(crate) fn adaptive_raster(path: &str, raster: &raster::Raster) -> Option<Diagnostic> {
    let (width, height) = raster.pixels.dimensions();
    // Mutant (`mutant_image_safe_zone_ignored`): accept pixels across the whole layer.
    if cfg!(mutant = "mutant_image_safe_zone_ignored") {
        return None;
    }
    let outside = |position, length| {
        let centered = (2 * i64::from(position) + 1 - i64::from(length)).abs();
        centered * 108 > 66 * i64::from(length)
    };
    raster
        .pixels
        .pixels()
        .any(|(x, y, pixel)| pixel[3] != 0 && (outside(x, width) || outside(y, height)))
        .then(|| outside_safe_zone(path))
}

fn outside_safe_zone(path: &str) -> Diagnostic {
    finding(
        path,
        Severity::Error,
        "image/adaptive-safe-zone",
        "adaptive icon content extends beyond the centered 66 dp of its 108 dp layer",
    )
}

pub(crate) fn adaptive_vector(ctx: &Ctx, path: &Path) -> Result<Option<Diagnostic>, Error> {
    ctx.execution().check()?;
    let Some(text) = read_text(ctx, path) else {
        return Ok(None);
    };
    let Ok(xml) = Document::parse(&text) else {
        return Ok(None);
    };
    let root = xml.root_element();
    let vectors: Vec<_> = if root.has_tag_name("vector") {
        vec![root]
    } else if root.has_tag_name("adaptive-icon") {
        layers(root)
            .flat_map(|layer| {
                layer
                    .descendants()
                    .filter(|node| node.has_tag_name("vector"))
            })
            .collect()
    } else {
        Vec::new()
    };
    let outside = vectors.into_iter().any(|vector| {
        let width = number(vector, "viewportWidth", 0.0);
        let height = number(vector, "viewportHeight", 0.0);
        let safe = Rect::new(0.0, 0.0, width, height).inflate(
            (ANDROID_SAFE_ZONE - 1.0) * width / 2.0,
            (ANDROID_SAFE_ZONE - 1.0) * height / 2.0,
        );
        width > 0.0 && height > 0.0 && reaches_outside(vector, safe)
    });
    Ok(outside.then(|| outside_safe_zone(&ctx.relative(path))))
}

fn reaches_outside(root: Node<'_, '_>, safe: Rect) -> bool {
    // The XML input size limits total nodes. Use a heap stack for nested groups.
    let mut nodes = vec![(root, Affine::IDENTITY)];
    while let Some((node, parent)) = nodes.pop() {
        // Mutant (`mutant_image_vector_group_transform_ignored`): inspect paths in local coordinates.
        let transform = if node.has_tag_name("group")
            && !cfg!(mutant = "mutant_image_vector_group_transform_ignored")
        {
            parent * group_transform(node)
        } else {
            parent
        };
        if node.has_tag_name("path")
            && let Some(bounds) = path_bounds(node, transform)
            && (bounds.x0 < safe.x0
                || bounds.y0 < safe.y0
                || bounds.x1 > safe.x1
                || bounds.y1 > safe.y1)
        {
            return true;
        }
        nodes.extend(
            node.children()
                .filter(Node::is_element)
                .map(|child| (child, transform)),
        );
    }
    false
}

fn group_transform(node: Node<'_, '_>) -> Affine {
    let pivot = Vec2::new(number(node, "pivotX", 0.0), number(node, "pivotY", 0.0));
    let translate = Vec2::new(
        number(node, "translateX", 0.0),
        number(node, "translateY", 0.0),
    );
    Affine::translate(translate + pivot)
        * Affine::rotate(number(node, "rotation", 0.0).to_radians())
        * Affine::scale_non_uniform(number(node, "scaleX", 1.0), number(node, "scaleY", 1.0))
        * Affine::translate(-pivot)
}

fn path_bounds(node: Node<'_, '_>, transform: Affine) -> Option<Rect> {
    let fill = number(node, "fillAlpha", 1.0) > 0.0 && color_visible(node, "fillColor");
    let stroke = if number(node, "strokeAlpha", 1.0) > 0.0 && color_visible(node, "strokeColor") {
        number(node, "strokeWidth", 0.0) / 2.0
    } else {
        0.0
    };
    if !fill && stroke <= 0.0 {
        return None;
    }
    let mut shape = BezPath::from_svg(node.attribute((ANDROID, "pathData"))?).ok()?;
    shape.apply_affine(transform);
    let [xx, yx, xy, yy, _, _] = transform.as_coeffs();
    Some(
        shape
            .bounding_box()
            .inflate(stroke * xx.hypot(xy), stroke * yx.hypot(yy)),
    )
}

fn color_visible(node: Node<'_, '_>, property: &str) -> bool {
    if let Some(color) = node.attribute((ANDROID, property)) {
        return !matches!(color, "#0000" | "#00000000" | "@android:color/transparent")
            && !color.strip_prefix('#').is_some_and(|hex| {
                (hex.len() == 4 && hex.starts_with('0'))
                    || (hex.len() == 8 && hex.starts_with("00"))
            });
    }
    node.children().any(|attribute| {
        attribute.tag_name().name() == "attr"
            && attribute
                .attribute("name")
                .and_then(|name| name.strip_prefix("android:"))
                == Some(property)
    })
}

fn number(node: Node<'_, '_>, name: &str, default: f64) -> f64 {
    node.attribute((ANDROID, name))
        .and_then(|value| value.parse().ok())
        .filter(|value: &f64| value.is_finite())
        .unwrap_or(default)
}

fn read_text(ctx: &Ctx, file: &Path) -> Option<String> {
    let resolved = ctx.resolve(file, Access::Read).ok()?;
    if fs::metadata(resolved).ok()?.len() > 1024 * 1024 {
        return None;
    }
    String::from_utf8(ctx.read(file).ok()?).ok()
}
