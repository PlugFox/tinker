//! Check the original SVG elements and attributes before a renderer normalizes them.

use std::ops::Range;
use std::path::PathBuf;
use std::str;

use clap::{Args, ValueEnum};
use roxmltree::{Document, Node, TextPos};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use tinker_core::{
    Check, Command, CommandConfig, ConfigSection, Ctx, Diagnostic, Effect, Error, Location, Meta,
    Position, Report, Scope, Severity, Span,
};

const SVG_NS: &str = "http://www.w3.org/2000/svg";
const XLINK_NS: &str = "http://www.w3.org/1999/xlink";
const DEFAULT_MAX_BYTES: usize = 8192;

pub(crate) struct SvgCheck;

#[derive(Debug, Default, Deserialize, JsonSchema)]
#[serde(default, deny_unknown_fields)]
struct Settings {
    /// Apply icon constraints when checking project SVGs.
    icon: bool,
}

impl ConfigSection for Settings {
    const PATH: &'static [&'static str] = &["svg", "check"];
}

#[derive(Args, Debug, Deserialize, JsonSchema, PartialEq, Serialize)]
pub(crate) struct Input {
    /// Check these files or directories, or the whole workspace when omitted.
    #[arg(value_name = "PATH")]
    #[serde(default)]
    paths: Vec<PathBuf>,

    /// Check for features this renderer does not support.
    #[arg(long, value_enum, default_value = "flutter_svg")]
    #[serde(default)]
    renderer: Renderer,

    /// Apply the icon pipeline's constraints.
    #[arg(long)]
    #[serde(default)]
    icon: bool,

    /// Maximum file size when checking icons.
    #[arg(long, default_value_t = DEFAULT_MAX_BYTES, value_name = "N")]
    #[serde(default = "default_max_bytes")]
    max_bytes: usize,
}

#[derive(Clone, Copy, Debug, Default, Deserialize, JsonSchema, PartialEq, Serialize, ValueEnum)]
#[serde(rename_all = "snake_case")]
enum Renderer {
    #[default]
    #[value(name = "flutter_svg")]
    FlutterSvg,
}

const fn default_max_bytes() -> usize {
    DEFAULT_MAX_BYTES
}

impl Command for SvgCheck {
    type Input = Input;
    type Output = Report;

    const META: Meta = Meta {
        path: Settings::PATH,
        summary: "Check SVG renderer support and icon constraints",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &["svg check icons", "svg check icons --icon --max-bytes 8192"],
    };

    fn config() -> Option<CommandConfig> {
        Some(CommandConfig::new::<Settings>(&[]))
    }

    fn run(&self, ctx: &Ctx, mut input: Input) -> Result<Report, Error> {
        input.icon |= ctx
            .config::<Settings>()
            .is_some_and(|settings| settings.icon);
        let mut report = Report::default();
        for path in ctx.walk(&input.paths, &["svg"])? {
            ctx.execution().check()?;
            let display_path = ctx.relative(&path);
            let bytes = ctx.read(&path)?;
            let start = report.diagnostics.len();
            check_svg(&display_path, &bytes, &input, &mut report);
            if input.icon
                && !report.diagnostics[start..]
                    .iter()
                    .any(|diagnostic| diagnostic.code == "svg/parse")
            {
                crate::outline::icon_outline(
                    ctx,
                    &path,
                    &bytes,
                    input.max_bytes,
                    &mut report,
                    start,
                )?;
            }
        }
        Ok(report)
    }
}

impl Check for SvgCheck {
    fn input_for(scope: &Scope) -> Input {
        Input {
            paths: scope.paths.clone(),
            renderer: Renderer::FlutterSvg,
            icon: false,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

fn check_svg(path: &str, bytes: &[u8], input: &Input, report: &mut Report) {
    let text = match str::from_utf8(bytes) {
        Ok(text) => text,
        Err(error) => {
            let valid =
                str::from_utf8(&bytes[..error.valid_up_to()]).expect("the valid UTF-8 prefix");
            let position = Position {
                line: valid.matches('\n').count() + 1,
                column: valid
                    .rsplit('\n')
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .count()
                    + 1,
            };
            report_parse_error(report, path, position, "SVG is not UTF-8");
            return;
        }
    };
    let document = match Document::parse(text) {
        Ok(document) => document,
        Err(error) => {
            report_parse_error(report, path, position(error.pos()), error.to_string());
            return;
        }
    };
    let svg = Svg { path, document };
    match input.renderer {
        Renderer::FlutterSvg => svg.check_flutter_svg(report),
    }
    // Mutant (`mutant_svg_check_icon_always`): always apply the icon rules.
    if input.icon || cfg!(mutant = "mutant_svg_check_icon_always") {
        svg.check_icon(bytes.len(), input.max_bytes, report);
    }
}

fn position(found: TextPos) -> Position {
    Position {
        line: found.row as usize,
        column: found.col as usize,
    }
}

fn report_parse_error(
    report: &mut Report,
    path: &str,
    position: Position,
    message: impl Into<String>,
) {
    // Mutant (`mutant_svg_check_parse_ignored`): invalid XML has no finding.
    if !cfg!(mutant = "mutant_svg_check_parse_ignored") {
        report.diagnostics.push(diagnostic(
            path,
            Severity::Error,
            "svg/parse",
            message,
            Span {
                start: position,
                end: position,
            },
        ));
    }
}

fn diagnostic(
    path: &str,
    severity: Severity,
    code: &str,
    message: impl Into<String>,
    span: Span,
) -> Diagnostic {
    Diagnostic {
        location: Location::File {
            path: path.into(),
            // Mutant (`mutant_svg_check_position_lost`): findings have no span.
            span: (!cfg!(mutant = "mutant_svg_check_position_lost")).then_some(span),
        },
        severity,
        code: code.into(),
        message: message.into(),
        fix: None,
        provenance: None,
    }
}

struct Svg<'input, 'path> {
    path: &'path str,
    document: Document<'input>,
}

impl Svg<'_, '_> {
    fn at(
        &self,
        severity: Severity,
        code: &str,
        message: impl Into<String>,
        range: Range<usize>,
    ) -> Diagnostic {
        diagnostic(
            self.path,
            severity,
            code,
            message,
            Span {
                start: position(self.document.text_pos_at(range.start)),
                end: position(self.document.text_pos_at(range.end)),
            },
        )
    }

    fn check_flutter_svg(&self, report: &mut Report) {
        for node in self.document.descendants().filter(|node| is_svg(*node)) {
            let element_rule = match node.tag_name().name() {
                // Mutant (`mutant_svg_check_filter_unseen`): skip filter elements and attributes.
                "filter" if !cfg!(mutant = "mutant_svg_check_filter_unseen") => Some((
                    "svg/filter",
                    "filter elements are unsupported by flutter_svg",
                )),
                "style" => Some((
                    "svg/style-sheet",
                    "style sheets are unsupported by flutter_svg",
                )),
                "mask" => Some(("svg/mask", "masks are unsupported by flutter_svg")),
                "pattern" => Some(("svg/pattern", "patterns are unsupported by flutter_svg")),
                "foreignObject" => Some((
                    "svg/foreign-object",
                    "foreignObject is unsupported by flutter_svg",
                )),
                "textPath" => Some(("svg/text-path", "textPath is unsupported by flutter_svg")),
                _ => None,
            };
            if let Some((code, message)) = element_rule {
                report
                    .diagnostics
                    .push(self.at(Severity::Warning, code, message, node.range()));
            }

            if !cfg!(mutant = "mutant_svg_check_filter_unseen")
                && let Some(filter) = node.attribute_node("filter")
            {
                report.diagnostics.push(self.at(
                    Severity::Warning,
                    "svg/filter",
                    "filter attributes are unsupported by flutter_svg",
                    filter.range(),
                ));
            }

            if node.tag_name().name() == "image"
                && let Some(href) = node
                    .attribute_node("href")
                    .or_else(|| node.attribute_node((XLINK_NS, "href")))
                && !is_data_uri(href.value())
            {
                report.diagnostics.push(self.at(
                    Severity::Warning,
                    "svg/external-image",
                    "an image must use a data URI with flutter_svg",
                    href.range(),
                ));
            }
        }
    }

    fn check_icon(&self, bytes: usize, max_bytes: usize, report: &mut Report) {
        let root = self.document.root_element();
        let view_box = root.attribute_node("viewBox");
        if !view_box
            .as_ref()
            .is_some_and(|attr| is_square_view_box(attr.value()))
        {
            report.diagnostics.push(self.at(
                Severity::Error,
                "svg/icon-view-box",
                "icons need a square viewBox with positive dimensions",
                view_box.map_or_else(|| root.range(), |attr| attr.range()),
            ));
        }
        if bytes > max_bytes {
            report.diagnostics.push(self.at(
                Severity::Error,
                "svg/icon-size",
                format!("icon is {bytes} bytes, over the {max_bytes}-byte limit"),
                root.range(),
            ));
        }

        let mut first_colour = None;
        let mut multiple_colours = false;
        for node in self.document.descendants().filter(|node| is_svg(*node)) {
            let tag = node.tag_name().name();
            if tag == "image" {
                report.diagnostics.push(self.at(
                    Severity::Error,
                    "svg/icon-raster",
                    "icons cannot contain images",
                    node.range(),
                ));
            }
            if !is_shape(tag) {
                continue;
            }

            let stroke = effective_paint(node, "stroke")
                .filter(|(paint, _)| !paint.eq_ignore_ascii_case("none"));
            if !multiple_colours && !in_definition(node) {
                let fill = if tag == "line" {
                    None
                } else {
                    effective_paint(node, "fill").or_else(|| {
                        // Mutant (`mutant_svg_check_default_fill_ignored`): no initial black fill.
                        (!cfg!(mutant = "mutant_svg_check_default_fill_ignored"))
                            .then(|| ("black", node.range()))
                    })
                };
                for (paint, range) in [fill, stroke.clone()].into_iter().flatten() {
                    let Some(colour) = literal_colour(paint) else {
                        continue;
                    };
                    let first = first_colour.get_or_insert_with(|| colour.clone());
                    if *first != colour {
                        report.diagnostics.push(self.at(
                            Severity::Error,
                            "svg/icon-colours",
                            "icons may use only one fill or stroke colour",
                            range,
                        ));
                        multiple_colours = true;
                        break;
                    }
                }
            }
            if let Some((_, range)) = stroke {
                report.diagnostics.push(self.at(
                    Severity::Error,
                    "svg/icon-stroke",
                    "icons cannot contain stroked shapes",
                    range,
                ));
            }
        }
    }
}

fn is_svg(node: Node<'_, '_>) -> bool {
    node.is_element() && matches!(node.tag_name().namespace(), None | Some(SVG_NS))
}

fn is_data_uri(href: &str) -> bool {
    href.trim()
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
}

fn is_square_view_box(value: &str) -> bool {
    if value.split(',').any(|part| part.trim().is_empty()) {
        return false;
    }
    let values = value
        .split(|character: char| character.is_ascii_whitespace() || character == ',')
        .filter(|part| !part.is_empty())
        .map(str::parse::<f64>)
        .collect::<Result<Vec<_>, _>>();
    let Ok(values) = values else {
        return false;
    };
    let [x, y, width, height] = values.as_slice() else {
        return false;
    };
    [x, y, width, height]
        .into_iter()
        .all(|part| part.is_finite())
        && *width > 0.0
        && width.total_cmp(height).is_eq()
}

fn is_shape(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
    )
}

fn in_definition(node: Node<'_, '_>) -> bool {
    node.ancestors()
        .skip(1)
        .filter(|ancestor| is_svg(*ancestor))
        .any(|ancestor| {
            matches!(
                ancestor.tag_name().name(),
                "defs" | "clipPath" | "mask" | "pattern" | "marker" | "symbol"
            )
        })
}

fn presentation<'a>(node: Node<'a, '_>, name: &str) -> Option<(&'a str, Range<usize>)> {
    if let Some(style) = node.attribute_node("style")
        && let Some(value) = style
            .value()
            .rsplit(';')
            .filter_map(|declaration| declaration.split_once(':'))
            .find(|(property, _)| property.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value.trim())
    {
        let value = value
            .strip_suffix("!important")
            .map_or(value, str::trim_end);
        return Some((value, style.range()));
    }
    node.attribute_node(name)
        .map(|attribute| (attribute.value().trim(), attribute.range()))
}

fn literal_colour(paint: &str) -> Option<String> {
    let paint = paint.to_ascii_lowercase();
    // Mutant (`mutant_svg_check_current_color_counted`): count currentColor as a literal.
    if (paint == "currentcolor" && !cfg!(mutant = "mutant_svg_check_current_color_counted"))
        || paint == "none"
        || paint.starts_with("url(")
    {
        return None;
    }
    if let Some(hex) = paint.strip_prefix('#')
        && matches!(hex.len(), 3 | 4)
        && hex.bytes().all(|digit| digit.is_ascii_hexdigit())
    {
        return Some(
            std::iter::once('#')
                .chain(hex.chars().flat_map(|digit| [digit, digit]))
                .collect(),
        );
    }
    if paint == "black" {
        return Some("#000000".into());
    }
    Some(paint)
}

fn effective_paint<'a>(node: Node<'a, '_>, name: &str) -> Option<(&'a str, Range<usize>)> {
    for ancestor in node.ancestors().filter(|ancestor| is_svg(*ancestor)) {
        let Some((value, range)) = presentation(ancestor, name) else {
            continue;
        };
        if ["", "inherit", "unset", "revert", "revert-layer"]
            .iter()
            .any(|keyword| value.eq_ignore_ascii_case(keyword))
        {
            continue;
        }
        if value.eq_ignore_ascii_case("initial") {
            return None;
        }
        let range = if node == ancestor {
            range
        } else {
            node.range()
        };
        return Some((value, range));
    }
    None
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::time::{SystemTime, UNIX_EPOCH};

    use tinker_core::{Exit, Location, Position, Report, Severity, Span};

    use super::{DEFAULT_MAX_BYTES, Input, Renderer, check_svg};

    fn examine(body: &str, icon: bool) -> Report {
        let xml =
            format!("<svg xmlns='http://www.w3.org/2000/svg' viewBox='0 0 24 24'>{body}</svg>");
        examine_document(xml.as_bytes(), icon, DEFAULT_MAX_BYTES)
    }

    fn examine_document(xml: &[u8], icon: bool, max_bytes: usize) -> Report {
        let mut report = Report::default();
        check_svg(
            "icon.svg",
            xml,
            &Input {
                paths: Vec::new(),
                renderer: Renderer::FlutterSvg,
                icon,
                max_bytes,
            },
            &mut report,
        );
        report
    }

    fn span(report: &Report) -> Span {
        let Location::File { path, span } = &report.diagnostics[0].location else {
            panic!("expected a file finding");
        };
        assert_eq!(path, "icon.svg");
        span.expect("the finding has a span")
    }

    #[test]
    fn each_renderer_rule_finds_its_feature() {
        for (body, code) in [
            ("<filter id='soft'/>", "svg/filter"),
            ("<rect filter='url(#soft)'/>", "svg/filter"),
            ("<style>rect { fill: blue; }</style>", "svg/style-sheet"),
            ("<mask id='fade'/>", "svg/mask"),
            ("<pattern id='tiles'/>", "svg/pattern"),
            (
                "<foreignObject><div xmlns='http://www.w3.org/1999/xhtml'><style>div { color: blue; }</style></div></foreignObject>",
                "svg/foreign-object",
            ),
            ("<image href='tile.png'/>", "svg/external-image"),
            (
                "<image xmlns:xlink='http://www.w3.org/1999/xlink' xlink:href='tile.png'/>",
                "svg/external-image",
            ),
            (
                "<text><textPath href='#line'>Label</textPath></text>",
                "svg/text-path",
            ),
        ] {
            let report = examine(body, false);
            let [diagnostic] = report.diagnostics.as_slice() else {
                panic!("expected one finding for {body}: {report:?}");
            };
            assert_eq!(diagnostic.code, code, "{body}");
            assert_eq!(diagnostic.severity, Severity::Warning);
        }
        let report = examine("<image href=' DATA:image/png;base64,AA=='/>", false);
        assert_eq!(report.diagnostics.len(), 0, "{report:?}");
    }

    #[test]
    fn a_diagnostic_points_at_its_element() {
        let xml = b"<svg>\n  <defs>\n    <filter/>\n  </defs>\n</svg>";
        let report = examine_document(xml, false, DEFAULT_MAX_BYTES);
        assert_eq!(
            span(&report),
            Span {
                start: Position { line: 3, column: 5 },
                end: Position {
                    line: 3,
                    column: 14
                },
            }
        );

        let xml = b"<svg>\n  <rect filter=\"url(#soft)\"/>\n</svg>";
        let report = examine_document(xml, false, DEFAULT_MAX_BYTES);
        assert_eq!(
            span(&report),
            Span {
                start: Position { line: 2, column: 9 },
                end: Position {
                    line: 2,
                    column: 28
                },
            }
        );
    }

    #[test]
    fn icon_rules_apply_only_with_icon() {
        let xml = b"<svg><path fill='red'/><rect fill='blue' stroke='red'/><image href='data:image/png;base64,AA=='/></svg>";
        let normal = examine_document(xml, false, xml.len() - 1);
        assert_eq!(normal.diagnostics.len(), 0, "{normal:?}");

        let icons = examine_document(xml, true, xml.len() - 1);
        let mut codes = Vec::new();
        for diagnostic in &icons.diagnostics {
            assert_eq!(diagnostic.severity, Severity::Error);
            codes.push(diagnostic.code.as_str());
        }
        codes.sort_unstable();
        assert_eq!(
            codes,
            [
                "svg/icon-colours",
                "svg/icon-raster",
                "svg/icon-size",
                "svg/icon-stroke",
                "svg/icon-view-box",
            ]
        );

        let at_limit = examine_document(xml, true, xml.len());
        assert!(
            !at_limit
                .diagnostics
                .iter()
                .any(|item| item.code == "svg/icon-size")
        );
        let non_square = examine_document(b"<svg viewBox='0 0 18 24'/>", true, DEFAULT_MAX_BYTES);
        assert_eq!(non_square.diagnostics[0].code, "svg/icon-view-box");
    }

    #[test]
    fn icon_colours_ignore_current_color_and_none() {
        let report = examine(
            "<rect fill='currentColor'/><rect fill='none'/><rect fill='#abc'/><rect style='fill: #AABBCC'/>",
            true,
        );
        assert_eq!(report.diagnostics.len(), 0, "{report:?}");
    }

    #[test]
    fn icon_colours_include_the_default_and_inherited_fill() {
        let mixed = examine(
            "<rect width='2' height='2'/><rect x='3' width='2' height='2' fill='red'/>",
            true,
        );
        let [diagnostic] = mixed.diagnostics.as_slice() else {
            panic!("expected one colour finding: {mixed:?}");
        };
        assert_eq!(diagnostic.code, "svg/icon-colours");

        for single_colour in [
            "<rect/><rect fill='black'/><rect fill='#000'/>",
            "<g style='fill: red'><rect/><circle fill='inherit'/></g><rect fill='red'/>",
            "<g fill='red'><rect fill='none'/><rect fill='currentColor'/></g><rect/>",
            "<defs><clipPath id='cut'><rect/></clipPath></defs><path fill='red' clip-path='url(#cut)'/>",
            "<line x2='24' y2='24'/><rect fill='red'/>",
        ] {
            let report = examine(single_colour, true);
            assert_eq!(report.diagnostics.len(), 0, "{single_colour}: {report:?}");
        }
    }

    #[test]
    fn a_shape_can_inherit_a_stroke_or_disable_it() {
        let report = examine(
            "<g style='stroke: currentColor'><path/><path stroke='none'/></g>",
            true,
        );
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one stroke finding: {report:?}");
        };
        assert_eq!(diagnostic.code, "svg/icon-stroke");
    }

    #[test]
    fn a_parse_failure_reports_one_position_even_with_icon_checks() {
        let xml = "<svg>\n<rect></svg>";
        let report = examine_document(xml.as_bytes(), true, 0);
        let error = roxmltree::Document::parse(xml).unwrap_err();
        let expected = super::position(error.pos());
        let [diagnostic] = report.diagnostics.as_slice() else {
            panic!("expected one parse error: {report:?}");
        };
        assert_eq!(
            span(&report),
            Span {
                start: expected,
                end: expected
            }
        );
        assert_eq!(diagnostic.code, "svg/parse");
        assert_eq!(diagnostic.severity, Severity::Error);
    }

    #[test]
    fn svg_check_joins_tinker_check() {
        let fixture =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/svg-check/renderer");
        let aggregate_case = TemporaryCase::new();
        for entry in fs::read_dir(&fixture).unwrap() {
            let entry = entry.unwrap();
            if entry.file_name() != "cmd" {
                fs::copy(entry.path(), aggregate_case.0.join(entry.file_name())).unwrap();
            }
        }
        fs::write(aggregate_case.0.join("cmd"), "check . --format json\n").unwrap();
        let direct = tinker_testkit::cli(crate::register, &fixture);
        let aggregate = tinker_testkit::cli(crate::register, &aggregate_case.0);
        assert_eq!(direct.exit, Exit::Success);
        assert_eq!(
            direct.stdout.matches("\"severity\": \"warning\"").count(),
            7
        );
        assert_eq!(aggregate, direct);
    }

    struct TemporaryCase(PathBuf);

    impl TemporaryCase {
        fn new() -> Self {
            let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
            let root = std::env::temp_dir().join(format!(
                "tinker-svg-check-{}-{}",
                std::process::id(),
                now.as_nanos()
            ));
            fs::create_dir(&root).unwrap();
            Self(root)
        }
    }

    impl Drop for TemporaryCase {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
}
