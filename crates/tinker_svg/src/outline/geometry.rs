//! Resolve local stroke and fill geometry, then make a single nonzero union.

use std::fmt::Write as _;

use i_overlay::core::fill_rule::FillRule;
use i_overlay::float::simplify::SimplifyShape;
use kurbo::{Affine, PathEl, Point};
use resvg::tiny_skia::{Path, PathSegment, PathStroker, Transform};
use roxmltree::{Document, Node};
use simplecss::{Declaration, DeclarationTokenizer, StyleSheet};
use svgtypes::{Align, AspectRatio, ViewBox};
use tinker_core::Error;

use super::{MAX_SOURCE_BYTES, verify};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const MAX_NODES: usize = 8192;
const MAX_DEPTH: usize = 64;
const MAX_POINTS: usize = 32_768;
const MAX_COORDINATE: f64 = 1_000_000.0;
const FLATNESS: f64 = 0.04;

type Contours = Vec<Vec<[f64; 2]>>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Color {
    Solid(u8, u8, u8),
    Current,
}

impl Default for Color {
    fn default() -> Self {
        Self::Solid(0, 0, 0)
    }
}

impl Color {
    pub(super) fn parse(value: &str) -> Result<Self, Error> {
        match svgtypes::Paint::from_str(value) {
            Ok(svgtypes::Paint::CurrentColor) => Ok(Self::Current),
            Ok(svgtypes::Paint::Color(color)) if color.alpha == u8::MAX => {
                Ok(Self::Solid(color.red, color.green, color.blue))
            }
            _ => Err(Error::Usage(format!("invalid opaque SVG color {value:?}"))),
        }
    }

    fn css(self) -> String {
        match self {
            Self::Solid(red, green, blue) => format!("#{red:02x}{green:02x}{blue:02x}"),
            Self::Current => "currentColor".into(),
        }
    }
}

#[derive(Debug)]
pub(super) struct Failure {
    pub(super) code: &'static str,
    pub(super) message: String,
}

impl Failure {
    pub(super) fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    pub(super) fn limit(message: &str) -> Self {
        Self::new("svg/outline-limit", message)
    }

    fn unsupported(feature: &str) -> Self {
        Self::new(
            "svg/outline-unsupported",
            format!("{feature} cannot be represented by a glyph outline"),
        )
    }
}

pub(super) struct Source {
    tree: usvg::Tree,
    viewport: String,
    to_user: Affine,
    contrasting_color: Option<Result<usvg::Tree, Failure>>,
    unsupported: Option<Failure>,
}

impl Source {
    pub(super) fn parse(bytes: &[u8]) -> Result<Self, Failure> {
        if bytes.len() > MAX_SOURCE_BYTES {
            return Err(Failure::limit("SVG input exceeds 128 KiB"));
        }
        let xml = std::str::from_utf8(bytes)
            .map_err(|error| Failure::new("svg/parse", error.to_string()))?;
        let document = Document::parse_with_options(
            xml,
            roxmltree::ParsingOptions {
                nodes_limit: u32::try_from(MAX_NODES).expect("the SVG node limit fits"),
                ..roxmltree::ParsingOptions::default()
            },
        )
        .map_err(|error| Failure::new("svg/parse", error.to_string()))?;
        let root = document.root_element();
        if root.tag_name().name() != "svg" || root.tag_name().namespace() != Some(SVG_NS) {
            return Err(Failure::new(
                "svg/parse",
                "expected an SVG root element in the SVG namespace",
            ));
        }
        let mut unsupported = None;
        for node in document.descendants().filter(Node::is_element) {
            if node.ancestors().take(MAX_DEPTH + 1).count() > MAX_DEPTH {
                return Err(Failure::limit("SVG exceeds the outline nesting limit"));
            }
            if unsupported.is_none() {
                unsupported = reject_unrendered(node).err();
            }
        }
        if document
            .root()
            .children()
            .any(|node| node.pi().is_some_and(|pi| pi.target == "xml-stylesheet"))
        {
            unsupported = Some(Failure::unsupported("external stylesheets"));
        }
        let options = usvg::Options {
            max_depth: u32::try_from(MAX_DEPTH).expect("the SVG depth limit fits"),
            image_href_resolver: usvg::ImageHrefResolver {
                resolve_data: Box::new(|_, _, _| None),
                resolve_string: Box::new(|_, _| None),
            },
            ..usvg::Options::default()
        };
        let tree = usvg::Tree::from_xmltree(&document, &options)
            .map_err(|error| Failure::new("svg/parse", error.to_string()))?;
        let (mut nodes, mut points) = (0, 0);
        measure(tree.root(), &mut nodes, &mut points)?;
        let to_user = user_space(root, tree.size())?;
        let mut viewport = format!("<svg xmlns=\"{SVG_NS}\"");
        for name in ["width", "height", "viewBox", "preserveAspectRatio"] {
            if let Some(value) = root.attribute(name) {
                let value = value
                    .replace('&', "&amp;")
                    .replace('<', "&lt;")
                    .replace('"', "&quot;");
                let _ = write!(viewport, " {name}=\"{value}\"");
            }
        }
        viewport.push_str(">\n");
        Ok(Self {
            tree,
            viewport,
            to_user,
            contrasting_color: xml.to_ascii_lowercase().contains("currentcolor").then(|| {
                // Parse again with an inherited color to verify uses of currentColor
                // when the icon is embedded under a different text color.
                let contrasting = alternate_color(xml, root.range().start);
                usvg::Tree::from_str(&contrasting, &options).map_err(|_| {
                    Failure::unsupported("a local color declaration in a currentColor icon fix")
                })
            }),
            unsupported,
        })
    }

    pub(super) fn issues(&self) -> Vec<Failure> {
        let mut stroke = false;
        let mut open = false;
        let mut even_odd = false;
        for_each_path(self.tree.root(), &mut |path| {
            stroke |= path.stroke().is_some();
            if let Some(fill) = fill(path) {
                open |= implicitly_closed(path.data());
                even_odd |= fill.rule() == usvg::FillRule::EvenOdd;
            }
        });
        let mut issues = Vec::new();
        if stroke {
            issues.push(Failure::new(
                "svg/icon-stroke",
                "icons cannot contain stroked shapes",
            ));
        }
        if open {
            issues.push(Failure::new(
                "svg/icon-open-fill",
                "filled icon subpaths must close explicitly",
            ));
        }
        if even_odd {
            issues.push(Failure::new(
                "svg/icon-fill-rule",
                "icon fills must use nonzero winding",
            ));
        }
        issues
    }

    pub(super) fn source_color(&self) -> Result<Color, Failure> {
        if self.contrasting_color.is_some() {
            return Ok(Color::Current);
        }
        let mut color = None;
        let mut result = Ok(());
        for_each_path(self.tree.root(), &mut |path| {
            for paint in [
                fill(path).map(usvg::Fill::paint),
                path.stroke().map(usvg::Stroke::paint),
            ]
            .into_iter()
            .flatten()
            {
                let usvg::Paint::Color(paint) = paint else {
                    result = Err(Failure::unsupported("gradients or patterns"));
                    continue;
                };
                let next = Color::Solid(paint.red, paint.green, paint.blue);
                if *color.get_or_insert(next) != next {
                    result = Err(Failure::unsupported(
                        "multiple source colors in an automatic fix",
                    ));
                }
            }
        });
        result.map(|()| color.unwrap_or_default())
    }

    pub(super) fn convert(
        &self,
        color: Color,
        precision: u8,
        verify_color: bool,
    ) -> Result<String, Failure> {
        let scale = verify::scale(self.tree.size(), verify::MAX_SIDE);
        let mut geometry = Geometry {
            scale,
            points: 0,
            contours: Vec::new(),
        };
        self.visit_supported_paths(|path| geometry.path(path))?;
        // With each input paint resolved into outward and inward contours, positive
        // coverage accumulates even when a source transform reflected the paths.
        // Mutant (`mutant_svg_outline_overlap_retained`): leave overlapping boundaries.
        let contours = if cfg!(mutant = "mutant_svg_outline_overlap_retained") {
            geometry.contours
        } else {
            geometry
                .contours
                .simplify_shape(FillRule::NonZero)
                .into_iter()
                .flatten()
                .collect()
        };
        let mut svg = self.viewport.clone();
        if !contours.is_empty() {
            let _ = write!(svg, "  <path fill=\"{}\" d=\"", color.css());
            emit(
                &mut svg,
                &contours,
                self.to_user * Affine::scale(1.0 / f64::from(scale)),
                precision,
            );
            svg.push_str("\"/>\n");
        }
        svg.push_str("</svg>\n");
        if svg.len() > MAX_SOURCE_BYTES {
            return Err(Failure::limit(
                "outlined SVG exceeds 128 KiB; try lower precision",
            ));
        }
        // Mutant (`mutant_svg_outline_verification_skipped`): accept even known excessive raster differences.
        if !cfg!(mutant = "mutant_svg_outline_verification_skipped") {
            verify::appearance(&self.tree, &svg, verify_color)?;
            if verify_color && let Some(background) = &self.contrasting_color {
                let source = background
                    .as_ref()
                    .map_err(|failure| Failure::new(failure.code, &failure.message))?;
                verify::appearance(source, &alternate_color(&svg, 0), true)?;
            }
        }
        Ok(svg)
    }

    pub(super) fn check_effects(&self) -> Result<(), Failure> {
        self.visit_supported_paths(|_| Ok(()))
    }

    fn visit_supported_paths(
        &self,
        mut visit: impl FnMut(&usvg::Path) -> Result<(), Failure>,
    ) -> Result<(), Failure> {
        if let Some(failure) = &self.unsupported {
            return Err(Failure::new(failure.code, &failure.message));
        }
        visit_group(self.tree.root(), &mut visit)
    }
}

fn alternate_color(svg: &str, root_start: usize) -> String {
    let offset = root_start
        + svg[root_start..]
            .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
            .expect("a parsed SVG root has a complete start tag");
    let mut colored = String::with_capacity(svg.len() + 16);
    colored.push_str(&svg[..offset]);
    colored.push_str(" color=\"#b319d4\"");
    colored.push_str(&svg[offset..]);
    colored
}

fn reject_unrendered(node: Node<'_, '_>) -> Result<(), Failure> {
    if node.tag_name().namespace() != Some(SVG_NS) {
        return Ok(());
    }
    let name = node.tag_name().name();
    match name {
        "image" | "text" | "foreignObject" | "script" | "animate" | "animateMotion"
        | "animateTransform" | "set" => return Err(Failure::unsupported(name)),
        "use"
            if node
                .attributes()
                .any(|attr| attr.name() == "href" && !attr.value().starts_with('#')) =>
        {
            return Err(Failure::unsupported("external SVG references"));
        }
        _ => {}
    }
    let unsupported_declaration =
        |declaration: Declaration<'_>| unsupported_property(declaration.name, declaration.value);
    if let Some(property) = node
        .attributes()
        .filter(|attribute| attribute.namespace().is_none())
        .find_map(|attribute| unsupported_property(attribute.name(), attribute.value()))
        .or_else(|| {
            DeclarationTokenizer::from(node.attribute("style").unwrap_or_default())
                .find_map(unsupported_declaration)
        })
    {
        return Err(Failure::unsupported(property));
    }
    if name == "style" {
        let stylesheet = StyleSheet::parse(node.text().unwrap_or_default());
        if let Some(property) = stylesheet
            .rules
            .into_iter()
            .flat_map(|rule| rule.declarations)
            .find_map(unsupported_declaration)
        {
            return Err(Failure::unsupported(property));
        }
    }
    Ok(())
}

fn unsupported_property(name: &str, value: &str) -> Option<&'static str> {
    [
        ("vector-effect", "none", false),
        ("stroke-alignment", "center", false),
        ("stroke-linejoin", "arcs", true),
    ]
    .into_iter()
    .find(|(property, special, unsupported)| {
        name.eq_ignore_ascii_case(property)
            && value.trim().eq_ignore_ascii_case(special) == *unsupported
    })
    .map(|(property, _, _)| property)
}

fn measure(group: &usvg::Group, nodes: &mut usize, points: &mut usize) -> Result<(), Failure> {
    for child in group.children() {
        *nodes += 1;
        if *nodes > MAX_NODES {
            return Err(Failure::limit(
                "normalized SVG exceeds the outline node limit",
            ));
        }
        match child {
            usvg::Node::Group(child) => measure(child, nodes, points)?,
            usvg::Node::Path(path) => {
                *points += path.data().points().len();
                if *points > MAX_POINTS {
                    return Err(Failure::limit(
                        "normalized SVG exceeds the outline point limit",
                    ));
                }
            }
            usvg::Node::Image(_) | usvg::Node::Text(_) => {
                return Err(Failure::unsupported("images or text"));
            }
        }
    }
    Ok(())
}

fn user_space(root: Node<'_, '_>, size: usvg::Size) -> Result<Affine, Failure> {
    let Some(raw) = root.attribute("viewBox") else {
        return Ok(Affine::IDENTITY);
    };
    let view_box = raw
        .parse::<ViewBox>()
        .map_err(|error| Failure::new("svg/parse", error.to_string()))?;
    let aspect = root
        .attribute("preserveAspectRatio")
        .unwrap_or_default()
        .parse::<AspectRatio>()
        .unwrap_or_default();
    // usvg exposes paths in viewport coordinates. Undo only the viewport mapping,
    // so the emitted paths still include root and descendant transforms.
    let width = f64::from(size.width());
    let height = f64::from(size.height());
    let (mut sx, mut sy) = (width / view_box.w, height / view_box.h);
    if aspect.align != Align::None {
        let uniform = if aspect.slice { sx.max(sy) } else { sx.min(sy) };
        (sx, sy) = (uniform, uniform);
    }
    if !(sx > 0.0 && sy > 0.0 && sx.is_finite() && sy.is_finite()) {
        return Err(Failure::new(
            "svg/parse",
            "SVG viewBox needs finite positive dimensions",
        ));
    }
    let (align_x, align_y) = alignment(aspect.align);
    let tx = align_x * (width - view_box.w * sx) - view_box.x * sx;
    let ty = align_y * (height - view_box.h * sy) - view_box.y * sy;
    // Mutant (`mutant_svg_outline_viewport_double_applied`): emit viewport-space coordinates unchanged.
    let mapping = Affine::new([sx, 0.0, 0.0, sy, tx, ty]);
    Ok(
        if cfg!(mutant = "mutant_svg_outline_viewport_double_applied") {
            Affine::IDENTITY
        } else {
            mapping.inverse()
        },
    )
}

fn alignment(align: Align) -> (f64, f64) {
    let x = match align {
        Align::XMidYMin | Align::XMidYMid | Align::XMidYMax => 0.5,
        Align::XMaxYMin | Align::XMaxYMid | Align::XMaxYMax => 1.0,
        _ => 0.0,
    };
    let y = match align {
        Align::XMinYMid | Align::XMidYMid | Align::XMaxYMid => 0.5,
        Align::XMinYMax | Align::XMidYMax | Align::XMaxYMax => 1.0,
        _ => 0.0,
    };
    (x, y)
}

fn for_each_path(group: &usvg::Group, visit: &mut impl FnMut(&usvg::Path)) {
    for child in group.children() {
        match child {
            usvg::Node::Group(group) => for_each_path(group, visit),
            usvg::Node::Path(path) if path.is_visible() => visit(path),
            _ => {}
        }
    }
}

fn implicitly_closed(path: &Path) -> bool {
    let mut edges = 0;
    for segment in path.segments() {
        match segment {
            PathSegment::MoveTo(_) if edges >= 2 => return true,
            PathSegment::MoveTo(_) | PathSegment::Close => edges = 0,
            PathSegment::LineTo(_) => edges += 1,
            PathSegment::QuadTo(..) | PathSegment::CubicTo(..) => edges += 2,
        }
    }
    edges >= 2
}

fn fill(path: &usvg::Path) -> Option<&usvg::Fill> {
    let bounds = path.data().bounds();
    path.fill()
        .filter(|_| bounds.width() > 0.0 && bounds.height() > 0.0)
}

struct Geometry {
    scale: f32,
    points: usize,
    contours: Contours,
}

fn visit_group(
    group: &usvg::Group,
    visit: &mut impl FnMut(&usvg::Path) -> Result<(), Failure>,
) -> Result<(), Failure> {
    if group.clip_path().is_some() {
        return Err(Failure::unsupported("clip paths"));
    }
    if group.mask().is_some() {
        return Err(Failure::unsupported("masks"));
    }
    if !group.filters().is_empty() {
        return Err(Failure::unsupported("filters"));
    }
    if group.opacity().get() < 1.0 {
        return Err(Failure::unsupported("group opacity"));
    }
    if group.blend_mode() != usvg::BlendMode::Normal {
        return Err(Failure::unsupported("blend modes"));
    }
    for child in group.children() {
        match child {
            usvg::Node::Group(group) => visit_group(group, visit)?,
            usvg::Node::Path(path) if path.is_visible() => {
                if let Some(fill) = fill(path) {
                    solid_paint(fill.paint(), fill.opacity())?;
                }
                if let Some(stroke) = path.stroke() {
                    solid_paint(stroke.paint(), stroke.opacity())?;
                }
                visit(path)?;
            }
            _ => {}
        }
    }
    Ok(())
}

impl Geometry {
    fn path(&mut self, path: &usvg::Path) -> Result<(), Failure> {
        let transform =
            Transform::from_scale(self.scale, self.scale).pre_concat(path.abs_transform());
        if let Some(fill) = fill(path) {
            // Mutant (`mutant_svg_outline_even_odd_lost`): interpret every source fill as nonzero.
            let rule = if fill.rule() == usvg::FillRule::EvenOdd
                && !cfg!(mutant = "mutant_svg_outline_even_odd_lost")
            {
                FillRule::EvenOdd
            } else {
                FillRule::NonZero
            };
            self.add(path.data(), transform, rule)?;
        }
        if let Some(stroke) = path.stroke()
            && let Some(outline) = stroked(path.data(), stroke, transform)?
        {
            self.add(&outline, transform, FillRule::NonZero)?;
        }
        Ok(())
    }

    fn add(&mut self, path: &Path, transform: Transform, rule: FillRule) -> Result<(), Failure> {
        let transform = Affine::new([
            f64::from(transform.sx),
            f64::from(transform.ky),
            f64::from(transform.kx),
            f64::from(transform.sy),
            f64::from(transform.tx),
            f64::from(transform.ty),
        ]);
        let point = |point: resvg::tiny_skia::Point| {
            transform * Point::new(f64::from(point.x), f64::from(point.y))
        };
        if path
            .points()
            .iter()
            .copied()
            .map(point)
            .any(|point| !point.is_finite() || point.x.abs().max(point.y.abs()) > MAX_COORDINATE)
        {
            return Err(Failure::limit(
                "SVG geometry is too far outside the viewport",
            ));
        }
        let elements = path.segments().map(|segment| match segment {
            PathSegment::MoveTo(p) => PathEl::MoveTo(point(p)),
            PathSegment::LineTo(p) => PathEl::LineTo(point(p)),
            PathSegment::QuadTo(p1, p2) => PathEl::QuadTo(point(p1), point(p2)),
            PathSegment::CubicTo(p1, p2, p3) => PathEl::CurveTo(point(p1), point(p2), point(p3)),
            PathSegment::Close => PathEl::ClosePath,
        });
        let mut contours = Vec::new();
        let mut contour = Vec::new();
        kurbo::flatten(elements, FLATNESS, |element| {
            match element {
                PathEl::MoveTo(_) | PathEl::ClosePath if !contour.is_empty() => {
                    contours.push(std::mem::take(&mut contour));
                }
                _ => {}
            }
            if let PathEl::MoveTo(p) | PathEl::LineTo(p) = element {
                self.points += 1;
                if self.points <= MAX_POINTS {
                    contour.push([p.x, p.y]);
                }
            }
        });
        if !contour.is_empty() {
            contours.push(contour);
        }
        if self.points > MAX_POINTS {
            return Err(Failure::limit(
                "flattened SVG exceeds the outline point limit",
            ));
        }
        self.contours
            .extend(contours.simplify_shape(rule).into_iter().flatten());
        Ok(())
    }
}

fn solid_paint(paint: &usvg::Paint, opacity: usvg::Opacity) -> Result<(), Failure> {
    // Mutant (`mutant_svg_outline_effects_dropped`): silently turn gradients and opacity into opaque shapes.
    if cfg!(mutant = "mutant_svg_outline_effects_dropped") {
        return Ok(());
    }
    if !matches!(paint, usvg::Paint::Color(_)) {
        return Err(Failure::unsupported("gradients or patterns"));
    }
    if opacity.get() < 1.0 {
        return Err(Failure::unsupported("paint opacity"));
    }
    Ok(())
}

fn stroked(
    path: &Path,
    stroke: &usvg::Stroke,
    transform: Transform,
) -> Result<Option<Path>, Failure> {
    let style = stroke.to_tiny_skia();
    let resolution = PathStroker::compute_resolution_scale(&transform).clamp(1.0, 4096.0);
    // Mutant (`mutant_svg_outline_dashes_ignored`): stroke the original centerline continuously.
    if let Some(dash) = &style.dash
        && !cfg!(mutant = "mutant_svg_outline_dashes_ignored")
    {
        let length = path
            .points()
            .windows(2)
            .map(|points| (points[0].x - points[1].x).hypot(points[0].y - points[1].y))
            .sum::<f32>();
        let intervals = stroke.dasharray().unwrap_or_default();
        let cycle = intervals.iter().sum::<f32>();
        #[expect(
            clippy::cast_precision_loss,
            reason = "the dash count here is only a bound"
        )]
        let segments = length / cycle * intervals.len() as f32;
        if segments > 4096.0 || !segments.is_finite() {
            return Err(Failure::limit(
                "dash pattern exceeds the outline segment limit",
            ));
        }
        return Ok(path
            .dash(dash, resolution)
            .and_then(|dashed| dashed.stroke(&style, resolution)));
    }
    Ok(path.stroke(&style, resolution))
}

fn emit(svg: &mut String, contours: &Contours, transform: Affine, precision: u8) {
    let precision = usize::from(precision);
    let precision_factor = 10_f64.powi(i32::try_from(precision).expect("precision fits"));
    let rounded = |value: f64| {
        let result = (value * precision_factor).round() / precision_factor;
        if result == 0.0 { 0.0 } else { result }
    };
    for contour in contours {
        let points = contour.iter().map(|&[x, y]| {
            let point = transform * Point::new(x, y);
            [rounded(point.x), rounded(point.y)]
        });
        let mut previous = None;
        for [x, y] in points {
            if previous != Some([x, y]) {
                let command = if previous.is_none() { 'M' } else { 'L' };
                let _ = write!(svg, "{command}{x} {y}");
                previous = Some([x, y]);
            }
        }
        // Mutant (`mutant_svg_outline_implicit_close`): let the fill rule close the contour.
        if !cfg!(mutant = "mutant_svg_outline_implicit_close") {
            svg.push('Z');
        }
    }
}
