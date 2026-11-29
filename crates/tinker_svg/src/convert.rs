//! Keep information about unsupported features through SVG normalization.

use std::collections::BTreeSet;
use std::ops::Range;

use usvg::roxmltree::{Document, Node};

const SVG_NS: &str = "http://www.w3.org/2000/svg";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Feature {
    Mask,
    Filter,
    Pattern,
    Image,
    Text,
    Dash,
}

impl Feature {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Mask => "mask",
            Self::Filter => "filter",
            Self::Pattern => "pattern",
            Self::Image => "image",
            Self::Text => "text",
            Self::Dash => "dash",
        }
    }

    pub(crate) fn code(self) -> String {
        format!("svg2canvas/{}", self.name())
    }
}

#[derive(Debug)]
pub(crate) struct Omission {
    pub(crate) feature: Feature,
    pub(crate) element: String,
}

impl Omission {
    pub(crate) fn new(feature: Feature, tag: &str, id: &str) -> Self {
        let element = if id.is_empty() {
            tag.to_owned()
        } else {
            format!("{tag} #{id}")
        };
        Self { feature, element }
    }
}

pub(crate) fn parse(source: &str) -> Result<(usvg::Tree, Vec<Omission>), String> {
    let document = Document::parse(source).map_err(|error| error.to_string())?;
    let mut omissions = Vec::new();
    let omitted = source_omissions(&document, &mut omissions);
    let options = usvg::Options {
        image_href_resolver: usvg::ImageHrefResolver {
            resolve_data: Box::new(|_, _, _| None),
            resolve_string: Box::new(|_, _| None),
        },
        ..usvg::Options::default()
    };
    let tree = if omitted.is_empty() {
        usvg::Tree::from_xmltree(&document, &options)
    } else {
        let mut retained = source.to_owned();
        for range in omitted.into_iter().rev() {
            retained.replace_range(range, "");
        }
        usvg::Tree::from_str(&retained, &options)
    }
    .map_err(|error| error.to_string())?;
    Ok((tree, omissions))
}

fn source_omissions(document: &Document<'_>, omissions: &mut Vec<Omission>) -> Vec<Range<usize>> {
    let root = document.root_element();
    let patterns: BTreeSet<_> = root
        .descendants()
        .filter(|node| node.has_tag_name((SVG_NS, "pattern")))
        .filter_map(|node| node.attribute("id"))
        .collect();
    let mut omitted: Vec<Range<usize>> = Vec::new();
    for node in root
        .descendants()
        .filter(|node| node.tag_name().namespace() == Some(SVG_NS))
    {
        let tag = node.tag_name().name();
        let features = source_features(node, tag, &patterns);
        if features.is_empty() {
            continue;
        }
        let range = node.range();
        if omitted.last().is_some_and(|outer| range.end <= outer.end) {
            continue;
        }
        let id = node.attribute("id").unwrap_or_default();
        for feature in features {
            warn(omissions, feature, tag, id);
        }
        if node == root {
            omitted.extend(root.children().map(|child| child.range()));
            break;
        }
        omitted.push(range);
    }
    omitted
}

fn source_features(node: Node<'_, '_>, tag: &str, patterns: &BTreeSet<&str>) -> Vec<Feature> {
    // Images and text can be discarded by normalization before they reach the emitter.
    // A failed mask, filter, or pattern can also erase its use or leave only fallback paint.
    let mut features = Vec::new();
    if tag == "image" {
        features.push(Feature::Image);
    }
    if tag == "text" {
        features.push(Feature::Text);
    }
    if matches!(tag, "svg" | "g" | "a" | "switch" | "use" | "image" | "text") || is_shape(tag) {
        for (property, feature) in [("mask", Feature::Mask), ("filter", Feature::Filter)] {
            if property_value(node, property).is_some_and(|value| {
                !matches!(value, "" | "none" | "initial" | "unset" | "inherit")
            }) {
                features.push(feature);
            }
        }
    }
    if is_shape(tag)
        && ["fill", "stroke"].into_iter().any(|property| {
            property_value(node, property)
                .and_then(fragment_url)
                .is_some_and(|id| patterns.contains(id))
        })
    {
        features.push(Feature::Pattern);
    }
    features
}

fn is_shape(tag: &str) -> bool {
    matches!(
        tag,
        "path" | "rect" | "circle" | "ellipse" | "line" | "polyline" | "polygon"
    )
}

fn property_value<'a>(node: Node<'a, '_>, name: &str) -> Option<&'a str> {
    let inline = node.attribute("style").and_then(|style| {
        style
            .rsplit(';')
            .filter_map(|rule| rule.split_once(':'))
            .find(|(property, _)| property.trim().eq_ignore_ascii_case(name))
            .map(|(_, value)| value)
    });
    inline.or_else(|| node.attribute(name)).map(|value| {
        let value = value.trim();
        value
            .strip_suffix("!important")
            .map_or(value, str::trim_end)
    })
}

fn fragment_url(value: &str) -> Option<&str> {
    value
        .strip_prefix("url")?
        .trim_start()
        .strip_prefix('(')?
        .split_once(')')?
        .0
        .trim()
        .trim_matches(['\'', '"'])
        .strip_prefix('#')
}

pub(crate) fn omit_group(group: &usvg::Group, omissions: &mut Vec<Omission>) -> bool {
    let mask = group.mask().is_some();
    let filter = !group.filters().is_empty();
    if mask {
        warn(omissions, Feature::Mask, "group", group.id());
    }
    if filter {
        warn(omissions, Feature::Filter, "group", group.id());
    }
    mask || filter
}

pub(crate) fn omit_path(path: &usvg::Path, omissions: &mut Vec<Omission>) -> bool {
    let pattern = path
        .fill()
        .is_some_and(|fill| matches!(fill.paint(), usvg::Paint::Pattern(_)))
        || path
            .stroke()
            .is_some_and(|stroke| matches!(stroke.paint(), usvg::Paint::Pattern(_)));
    let dashed = path
        .stroke()
        .is_some_and(|stroke| stroke.dasharray().is_some());
    if pattern {
        warn(omissions, Feature::Pattern, "path", path.id());
    }
    if dashed {
        warn(omissions, Feature::Dash, "path", path.id());
    }
    pattern || dashed
}

pub(crate) fn warn(omissions: &mut Vec<Omission>, feature: Feature, tag: &str, id: &str) {
    // Mutant (`mutant_svg_unsupported_silent`): omit unsupported elements without a warning.
    if !cfg!(mutant = "mutant_svg_unsupported_silent") {
        omissions.push(Omission::new(feature, tag, id));
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn what_does_not_translate_is_reported() {
        let source =
            include_str!("../tests/fixtures/flutter-generate-svg2canvas/unsupported/in.svg");
        let result = crate::emit::render(
            source,
            "ExamplePainter",
            "tinker flutter generate svg2canvas",
            2,
        )
        .unwrap();
        let mut codes: Vec<_> = result
            .omissions
            .iter()
            .map(|omission| omission.feature.code())
            .collect();
        codes.sort();
        assert_eq!(
            codes,
            [
                "svg2canvas/dash",
                "svg2canvas/filter",
                "svg2canvas/image",
                "svg2canvas/mask",
                "svg2canvas/pattern",
                "svg2canvas/text",
            ]
        );
        assert_eq!(result.paths, 0);
        assert!(!result.dart.contains("drawPath"));
    }
}
