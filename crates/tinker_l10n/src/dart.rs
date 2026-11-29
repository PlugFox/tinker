//! Syntactic references to Flutter's generated localizations.

use std::collections::BTreeSet;
use std::ops::Range;

use tinker_syntax::node_text;
use tinker_syntax::tree_sitter::Node;

pub(crate) fn nodes(root: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    std::iter::successors(Some(root), move |node| {
        if let Some(child) = node.named_child(0) {
            return Some(child);
        }
        let mut current = *node;
        while current != root {
            if let Some(sibling) = current.next_named_sibling() {
                return Some(sibling);
            }
            current = current.parent()?;
        }
        None
    })
}

pub(crate) fn references<'a>(
    root: Node<'_>,
    source: &'a str,
    output_class: &str,
) -> BTreeSet<&'a str> {
    let mut keys = BTreeSet::new();
    let mut bindings = Vec::new();
    for node in nodes(root) {
        if matches!(
            node.kind(),
            "initialized_variable_declaration" | "initialized_identifier"
        ) && let Some(name) = node
            .child_by_field_name("name")
            .and_then(|name| node_text(name, source))
        {
            let localized = node
                .child_by_field_name("value")
                .is_some_and(|value| receiver(value, source, output_class, &bindings));
            bindings.push(Binding {
                name,
                visible: node.start_byte()..scope_end(node, root),
                localized,
            });
        }
        if matches!(
            node.kind(),
            "member_expression" | "null_aware_member_expression"
        ) && let Some(object) = node.child_by_field_name("object")
            && receiver(object, source, output_class, &bindings)
            && let Some(property) = node
                .child_by_field_name("property")
                .and_then(|property| node_text(property, source))
        {
            keys.insert(property);
        }
    }
    keys
}

struct Binding<'a> {
    name: &'a str,
    visible: Range<usize>,
    localized: bool,
}

fn scope_end(node: Node<'_>, root: Node<'_>) -> usize {
    let mut cursor = node.parent();
    while let Some(parent) = cursor {
        if matches!(parent.kind(), "block" | "class_body") {
            return parent.end_byte();
        }
        cursor = parent.parent();
    }
    root.end_byte()
}

fn receiver(
    mut node: Node<'_>,
    source: &str,
    output_class: &str,
    bindings: &[Binding<'_>],
) -> bool {
    while matches!(
        node.kind(),
        "null_assertion_expression" | "parenthesized_expression"
    ) {
        let Some(inner) = node
            .child_by_field_name("value")
            .or_else(|| node.named_child(0))
        else {
            return false;
        };
        node = inner;
    }
    if node.kind() == "identifier" {
        return node_text(node, source).is_some_and(|name| {
            bindings
                .iter()
                .rev()
                .find(|binding| {
                    binding.name == name && binding.visible.contains(&node.start_byte())
                })
                .is_some_and(|binding| binding.localized)
        });
    }
    if node.kind() == "member_expression" {
        return node
            .child_by_field_name("object")
            .and_then(|object| node_text(object, source))
            == Some("context")
            && node
                .child_by_field_name("property")
                .and_then(|property| node_text(property, source))
                == Some("l10n");
    }
    if node.kind() != "call_expression" {
        return false;
    }
    let Some(function) = node.child_by_field_name("function") else {
        return false;
    };
    let property = function
        .child_by_field_name("property")
        .and_then(|property| node_text(property, source));
    let Some(object) = function.child_by_field_name("object") else {
        return false;
    };
    let object = object.child_by_field_name("property").unwrap_or(object);
    matches!(property, Some("of" | "maybeOf")) && node_text(object, source) == Some(output_class)
}
