//! User-visible string literals in known Flutter widget arguments.

use std::path::Path;

use tinker_core::{Ctx, Diagnostic, Error, Location, Report, Severity};
use tinker_syntax::tree_sitter::Node;
use tinker_syntax::{node_span, node_text, parse_dart};

use crate::{dart, text};

const CODE: &str = "l10n/hardcoded-string";
const IGNORE: &str = "tinker:ignore l10n/hardcoded-string";

pub(crate) fn check(ctx: &Ctx, report: &mut Report, path: &Path) -> Result<(), Error> {
    // Mutant (`mutant_l10n_test_strings_included`): scan test and generated source too.
    if excluded(path) && !cfg!(mutant = "mutant_l10n_test_strings_included") {
        return Ok(());
    }
    let source = text(ctx, path)?;
    let tree = parse_dart(&source)
        .map_err(|error| Error::Failed(format!("{}: {error}", ctx.relative(path))))?;
    let root = tree.root_node();
    let mut ignores = Vec::new();
    for node in dart::nodes(root).filter(|node| node.kind() == "comment") {
        if let Some(reason) = node_text(node, &source)
            .and_then(|comment| comment.strip_prefix("//"))
            .and_then(|comment| comment.trim_start().strip_prefix(IGNORE))
            .filter(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        {
            if reason
                .trim()
                .strip_prefix("--")
                .is_some_and(|reason| !reason.trim().is_empty())
            {
                let before = &source[..node.start_byte()];
                let standalone = before
                    .rsplit('\n')
                    .next()
                    .is_some_and(|line| line.trim().is_empty());
                ignores.push((node.start_position().row, standalone));
            } else {
                finding(
                    report,
                    ctx,
                    path,
                    node,
                    &source,
                    "l10n/suppression",
                    "expected a reason after `--` in the localization suppression",
                );
            }
        }
    }

    // Mutant (`mutant_l10n_visible_strings_ignored`): skip widget literals.
    if cfg!(mutant = "mutant_l10n_visible_strings_ignored") {
        return Ok(());
    }
    for node in dart::nodes(root) {
        let Some(widget) = widget(node, &source) else {
            continue;
        };
        let Some(arguments) = node.child_by_field_name("arguments") else {
            continue;
        };
        let mut cursor = arguments.walk();
        for (index, arg) in arguments
            .named_children(&mut cursor)
            .filter(|arg| !arg.is_extra())
            .enumerate()
        {
            let value = if arg.kind() == "named_argument" {
                let mut cursor = arg.walk();
                let mut children = arg
                    .named_children(&mut cursor)
                    .filter(|child| !child.is_extra());
                let label = children.next().and_then(|label| label.named_child(0));
                label
                    .and_then(|label| node_text(label, &source))
                    .filter(|label| visible_label(widget, label))
                    .and_then(|_| children.next())
            } else {
                (index == 0 && matches!(widget, "Text" | "SelectableText")).then_some(arg)
            };
            if let Some(value) = value {
                let mut literals = Vec::new();
                collect_literals(value, &mut literals);
                for literal in literals {
                    if visible_literal(literal, &source)
                        && !suppressed(&ignores, [node, arg, literal])
                    {
                        finding(
                            report,
                            ctx,
                            path,
                            literal,
                            &source,
                            CODE,
                            "user-visible string literal should use a localization key",
                        );
                    }
                }
            }
        }
    }
    Ok(())
}

fn excluded(path: &Path) -> bool {
    path.iter().any(|part| {
        matches!(
            part.to_str(),
            Some("test" | "tests" | "integration_test" | "generated" | "build" | ".dart_tool")
        )
    }) || path
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| {
            name.ends_with("_test.dart")
                || name.ends_with(".g.dart")
                || name.ends_with(".freezed.dart")
                || name.starts_with("app_localizations")
        })
}

fn widget<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    let ty = match node.kind() {
        "call_expression" => {
            let function = node.child_by_field_name("function")?;
            let name = function.child_by_field_name("property").unwrap_or(function);
            if node_text(name, source)
                .is_some_and(|name| matches!(name, "asset" | "file" | "memory" | "network"))
                && let Some(object) = function.child_by_field_name("object")
                && node_text(
                    object.child_by_field_name("property").unwrap_or(object),
                    source,
                ) == Some("Image")
            {
                return Some("Image");
            }
            name
        }
        "constructor_invocation" | "const_object_expression" => {
            let mut cursor = node.walk();
            node.children_by_field_name("type", &mut cursor)
                .filter(Node::is_named)
                .last()?
        }
        _ => return None,
    };
    node_text(ty, source)
}

fn visible_label(widget: &str, name: &str) -> bool {
    match widget {
        "Text" | "SelectableText" | "Icon" | "Image" => name == "semanticLabel",
        "TextSpan" => matches!(name, "text" | "semanticsLabel"),
        "Tooltip" => name == "message",
        "Semantics" => matches!(
            name,
            "label" | "hint" | "value" | "increasedValue" | "decreasedValue"
        ),
        "InputDecoration" => matches!(
            name,
            "labelText"
                | "hintText"
                | "helperText"
                | "errorText"
                | "counterText"
                | "prefixText"
                | "suffixText"
        ),
        "BottomNavigationBarItem" => matches!(name, "label" | "tooltip"),
        "NavigationDestination" => matches!(name, "label" | "tooltip"),
        "Tab" => name == "text",
        "MaterialApp" | "CupertinoApp" | "WidgetsApp" => name == "title",
        _ => false,
    }
}

fn collect_literals<'tree>(node: Node<'tree>, out: &mut Vec<Node<'tree>>) {
    match node.kind() {
        "string_literal" => out.push(node),
        "conditional_expression" => {
            for field in ["consequence", "alternative"] {
                if let Some(branch) = node.child_by_field_name(field) {
                    collect_literals(branch, out);
                }
            }
        }
        "parenthesized_expression" | "additive_expression" | "if_null_expression" => {
            let mut cursor = node.walk();
            for value in node.named_children(&mut cursor) {
                collect_literals(value, out);
            }
        }
        _ => {}
    }
}

fn visible_literal(node: Node<'_>, source: &str) -> bool {
    let mut root = node.walk();
    node.named_children(&mut root).any(|part| {
        let mut child = part.walk();
        part.named_children(&mut child).any(|contents| {
            let Some(text) = node_text(contents, source) else {
                return false;
            };
            let kind = contents.kind();
            (kind.starts_with("template_chars") && !text.trim().is_empty())
                || (kind == "escape_sequence"
                    && !matches!(text, "\\n" | "\\r" | "\\t" | "\\f" | "\\v"))
        })
    })
}

fn suppressed(ignores: &[(usize, bool)], nodes: [Node<'_>; 3]) -> bool {
    // Mutant (`mutant_l10n_string_suppression_ignored`): print findings despite valid reasons.
    if cfg!(mutant = "mutant_l10n_string_suppression_ignored") {
        return false;
    }
    nodes.iter().any(|node| {
        let line = node.start_position().row;
        ignores
            .iter()
            .any(|(row, standalone)| *row == line || (*standalone && *row + 1 == line))
    })
}

fn finding(
    report: &mut Report,
    ctx: &Ctx,
    path: &Path,
    node: Node<'_>,
    source: &str,
    code: &str,
    message: &str,
) {
    report.diagnostics.push(Diagnostic {
        location: Location::File {
            path: ctx.relative(path),
            span: node_span(node, source),
        },
        severity: Severity::Warning,
        code: code.into(),
        message: message.into(),
        fix: None,
        provenance: None,
    });
}
