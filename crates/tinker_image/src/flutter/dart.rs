//! Static asset references from Dart string literals.

use tinker_core::{Error, Span};
use tinker_syntax::{Language, node_span, node_text, tree_sitter::Node};

pub(super) struct Reference {
    pub(super) path: String,
    pub(super) span: Option<Span>,
    pub(super) asset_call: bool,
}

pub(super) fn references(source: &str) -> Result<Vec<Reference>, Error> {
    let tree = Language::Dart
        .parse(source)
        .map_err(|error| Error::Failed(error.to_string()))?;
    let mut cursor = tree.walk();
    let mut references = Vec::new();
    loop {
        let node = cursor.node();
        if node.kind() == "string_literal"
            && !node.has_error()
            && let Some(path) = string(node, source)
            && !path.is_empty()
            && !external_package(node, source)
        {
            references.push(Reference {
                path,
                span: node_span(node, source),
                asset_call: calls_asset(node, source),
            });
        } else if cursor.goto_first_child() {
            continue;
        }
        loop {
            if cursor.goto_next_sibling() {
                break;
            }
            if !cursor.goto_parent() {
                return Ok(references);
            }
        }
    }
}

fn arguments(mut node: Node<'_>) -> Option<Node<'_>> {
    while let Some(parent) = node.parent() {
        if parent.kind() == "arguments" && parent.named_child(0) == Some(node) {
            return Some(parent);
        }
        if parent.kind() != "parenthesized_expression" {
            return None;
        }
        node = parent;
    }
    None
}

fn calls_asset(node: Node<'_>, source: &str) -> bool {
    let Some(args) = arguments(node) else {
        return false;
    };
    let Some(tail) = source.get(..args.start_byte()) else {
        return false;
    };
    let mut tokens = tail
        .trim_end()
        .rsplit(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '_' || ch == '.'));
    let callable = tokens.next().unwrap_or_default();
    [
        "AssetImage",
        "ExactAssetImage",
        "Image.asset",
        "SvgPicture.asset",
        "Lottie.asset",
        "ImmutableBuffer.fromAsset",
        "rootBundle.load",
        "rootBundle.loadString",
        "rootBundle.loadBuffer",
    ]
    .iter()
    .any(|candidate| {
        callable == *candidate
            || callable
                .strip_suffix(candidate)
                .is_some_and(|prefix| prefix.ends_with('.'))
    })
}

fn external_package(node: Node<'_>, source: &str) -> bool {
    let Some(args) = arguments(node) else {
        return false;
    };
    let mut cursor = args.walk();
    args.named_children(&mut cursor).any(|child| {
        child.kind() == "named_argument"
            && child
                .named_child(0)
                .and_then(|label| node_text(label, source))
                .is_some_and(|label| label.trim_end_matches(':').trim() == "package")
    })
}

fn string(node: Node<'_>, source: &str) -> Option<String> {
    let mut cursor = node.walk();
    let mut combined = String::new();
    for part in node.named_children(&mut cursor) {
        let value = node_text(part, source)?;
        let (raw, value) = value
            .strip_prefix('r')
            .map_or((false, value), |raw| (true, raw));
        let delimiter = ["\"\"\"", "'''", "\"", "'"]
            .into_iter()
            .find(|delimiter| value.starts_with(delimiter))?;
        let inner = value.strip_prefix(delimiter)?.strip_suffix(delimiter)?;
        if raw {
            combined.push_str(inner);
        } else {
            unescape(inner, &mut combined)?;
        }
    }
    Some(combined)
}

fn unescape(value: &str, output: &mut String) -> Option<()> {
    let mut chars = value.chars();
    while let Some(ch) = chars.next() {
        match ch {
            '$' => return None,
            '\\' => output.push(match chars.next()? {
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                'b' => '\u{8}',
                'f' => '\u{c}',
                'v' => '\u{b}',
                'x' => hex(&mut chars, 2)?,
                'u' if chars.as_str().starts_with('{') => {
                    chars.next()?;
                    let digits = chars.as_str().find('}')?;
                    if digits > 6 {
                        return None;
                    }
                    let value = hex(&mut chars, digits)?;
                    chars.next()?;
                    value
                }
                'u' => hex(&mut chars, 4)?,
                character => character,
            }),
            character => output.push(character),
        }
    }
    Some(())
}

fn hex(chars: &mut std::str::Chars<'_>, count: usize) -> Option<char> {
    let mut codepoint = 0;
    for _ in 0..count {
        codepoint = codepoint * 16 + chars.next()?.to_digit(16)?;
    }
    char::from_u32(codepoint)
}
