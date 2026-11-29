//! Source-positioned checks for Flutter portability and numeric hazards.

mod facts;

use std::collections::BTreeSet;

use tinker_core::{Ctx, Diagnostic, Location, Severity};
use tinker_syntax::node_span;
use tinker_syntax::tree_sitter::Node;

use self::facts::{Facts, call, declarator_name, unparen};
use crate::layout::Type;
use crate::source::{Source, children, syntax_error, uniform};

pub(crate) fn check(ctx: &Ctx, source: &Source, diagnostics: &mut Vec<Diagnostic>) {
    let root = source.tree.root_node();
    let path = ctx.relative(&source.path);
    let mut report = |node, severity, code: &str, message: &str| {
        diagnostics.push(Diagnostic {
            location: Location::File {
                path: path.clone(),
                span: node_span(node, &source.text),
            },
            severity,
            code: format!("shader/{code}"),
            message: message.into(),
            fix: None,
            provenance: None,
        });
    };
    if let Some(error) = syntax_error(root) {
        report(error, Severity::Error, "syntax", "Invalid GLSL syntax");
        return;
    }

    let nodes: Vec<_> = nodes(root).collect();
    let facts = Facts::new(source, &nodes);
    let mut time_uniforms = BTreeSet::new();
    for &node in &nodes {
        if uniform(node, source) {
            // Mutant (`mutant_shader_permit_uniform_types`): skip the runtime's type constraints.
            if !cfg!(mutant = "mutant_shader_permit_uniform_types") {
                let type_node = node.child_by_field_name("type");
                if type_node.is_none_or(|ty| Type::parse(source.text(ty)).is_none()) {
                    report(
                        type_node.unwrap_or(node),
                        Severity::Error,
                        "uniform-type",
                        "Flutter fragment uniforms require float, vec2–vec4, mat2–mat4 or sampler2D",
                    );
                }
            }
            for name in node
                .children_by_field_name("declarator", &mut node.walk())
                .filter_map(declarator_name)
            {
                if is_time(source.text(name)) {
                    time_uniforms.insert(source.text(name));
                }
            }
        }
    }
    for node in nodes {
        match node.kind() {
            "identifier" | "field_identifier" => {
                if let Some((code, message)) = identifier_finding(source, node, &time_uniforms) {
                    report(node, Severity::Warning, code, message);
                }
            }
            "for_statement" | "while_statement" | "do_statement" => {
                // Mutant (`mutant_shader_dynamic_loops_permitted`): skip unbounded loop checks.
                if !cfg!(mutant = "mutant_shader_dynamic_loops_permitted")
                    && !bounded(source, node, &facts)
                {
                    report(
                        node,
                        Severity::Warning,
                        "dynamic-loop",
                        "Use a loop with a constant bound and step for portable GLSL",
                    );
                }
            }
            "call_expression" => {
                if let Some((node, code, message)) = call_finding(source, node, &facts) {
                    report(node, Severity::Warning, code, message);
                }
            }
            "binary_expression" | "assignment_expression" => {
                // Mutant (`mutant_shader_zero_divisor_ignored`): do not check denominators.
                if !cfg!(mutant = "mutant_shader_zero_divisor_ignored")
                    && node
                        .child_by_field_name("operator")
                        .is_some_and(|op| matches!(source.text(op), "/" | "/="))
                    && let Some(divisor) = node.child_by_field_name("right")
                    && !facts.bounds(divisor).nonzero()
                {
                    report(
                        divisor,
                        Severity::Warning,
                        "zero-divisor",
                        "Division denominator may be zero",
                    );
                }
            }
            _ => {}
        }
    }
}

fn identifier_finding(
    source: &Source,
    node: Node<'_>,
    time_uniforms: &BTreeSet<&str>,
) -> Option<(&'static str, &'static str)> {
    let name = source.text(node);
    match name {
        // Mutant (`mutant_shader_allow_frag_coord`): allow the backend-dependent coordinate.
        "gl_FragCoord" if !cfg!(mutant = "mutant_shader_allow_frag_coord") => Some((
            "frag-coord",
            "Use FlutterFragCoord() instead of gl_FragCoord",
        )),
        // Mutant (`mutant_shader_playground_names_ignored`): accept unported playground inputs.
        "iResolution" | "iTime" | "mainImage"
            if !cfg!(mutant = "mutant_shader_playground_names_ignored") =>
        {
            Some((
                "playground-port",
                "Port this playground name to an explicit Flutter uniform or main()",
            ))
        }
        // Mutant (`mutant_shader_unwrapped_time_ignored`): allow direct long-running time input.
        _ if !cfg!(mutant = "mutant_shader_unwrapped_time_ignored")
            && node.kind() == "identifier"
            && time_uniforms.contains(name)
            && !is_declaration_name(node)
            && !is_wrapped(source, node) =>
        {
            Some((
                "unwrapped-time",
                "Wrap the time uniform with mod(value, period) or fract(value) before use",
            ))
        }
        _ => None,
    }
}

fn call_finding<'tree>(
    source: &Source,
    node: Node<'tree>,
    facts: &Facts<'_>,
) -> Option<(Node<'tree>, &'static str, &'static str)> {
    let (name, args) = call(node, source)?;
    match (name, args.as_slice()) {
        // Mutant (`mutant_shader_negative_pow_ignored`): accept possibly negative bases.
        ("pow", [base, _])
            if !cfg!(mutant = "mutant_shader_negative_pow_ignored")
                && !facts.bounds(*base).nonnegative() =>
        {
            Some((*base, "negative-pow", "pow base may be negative"))
        }
        // Mutant (`mutant_shader_zero_normalize_ignored`): accept possibly zero vectors.
        ("normalize", [vector])
            if !cfg!(mutant = "mutant_shader_zero_normalize_ignored")
                && !facts.vector_nonzero(*vector) =>
        {
            Some((
                *vector,
                "zero-normalize",
                "normalize argument may be a zero vector",
            ))
        }
        _ => None,
    }
}

fn is_time(name: &str) -> bool {
    let name = name.to_ascii_lowercase().replace('_', "");
    let name = name.strip_prefix('u').unwrap_or(&name);
    matches!(
        name,
        "time" | "elapsedtime" | "globaltime" | "timeseconds" | "itime"
    )
}

fn is_declaration_name(node: Node<'_>) -> bool {
    node.parent().is_some_and(|parent| {
        parent
            .children_by_field_name("declarator", &mut parent.walk())
            .any(|name| name == node)
    })
}

fn is_wrapped(source: &Source, mut node: Node<'_>) -> bool {
    while let Some(parent) = node.parent() {
        match parent.kind() {
            "argument_list" => {
                if let Some(call_node) = parent.parent()
                    && let Some(("mod" | "fract", args)) = call(call_node, source)
                    && args.first() == Some(&node)
                {
                    return true;
                }
            }
            "binary_expression" => {
                if parent.child_by_field_name("left") == Some(node)
                    && parent
                        .child_by_field_name("operator")
                        .is_some_and(|op| source.text(op) == "%")
                {
                    return true;
                }
            }
            "expression_statement" | "declaration" | "compound_statement" => break,
            _ => {}
        }
        node = parent;
    }
    false
}

fn bounded(source: &Source, node: Node<'_>, facts: &Facts<'_>) -> bool {
    let Some(condition) = node.child_by_field_name("condition").map(unparen) else {
        return false;
    };
    if source.text(condition) == "false" {
        return true;
    }
    node.kind() == "for_statement" && counted_loop(source, node, condition, facts).unwrap_or(false)
}

fn counted_loop(
    source: &Source,
    node: Node<'_>,
    condition: Node<'_>,
    facts: &Facts<'_>,
) -> Option<bool> {
    let initializer = node.child_by_field_name("initializer")?;
    let mut cursor = initializer.walk();
    let mut declarations = initializer.children_by_field_name("declarator", &mut cursor);
    let declaration = declarations.next()?;
    if declarations.next().is_some() {
        return None;
    }
    let variable = source.text(declarator_name(declaration)?);
    facts
        .bounds(declaration.child_by_field_name("value")?)
        .constant()?;
    let left = unparen(condition.child_by_field_name("left")?);
    let right = unparen(condition.child_by_field_name("right")?);
    let operator = source.text(condition.child_by_field_name("operator")?);
    let ascending = if source.text(left) == variable {
        facts.bounds(right).constant()?;
        match operator {
            "<" | "<=" => true,
            ">" | ">=" => false,
            _ => return None,
        }
    } else if source.text(right) == variable {
        facts.bounds(left).constant()?;
        match operator {
            ">" | ">=" => true,
            "<" | "<=" => false,
            _ => return None,
        }
    } else {
        return None;
    };
    let update = unparen(node.child_by_field_name("update")?);
    let target = update
        .child_by_field_name("argument")
        .or_else(|| update.child_by_field_name("left"))?;
    let operator = source.text(update.child_by_field_name("operator")?);
    let step = match (update.kind(), operator) {
        ("update_expression", "++") => 1.0,
        ("update_expression", "--") => -1.0,
        ("assignment_expression", "+=") => facts
            .bounds(update.child_by_field_name("right")?)
            .constant()?,
        ("assignment_expression", "-=") => -facts
            .bounds(update.child_by_field_name("right")?)
            .constant()?,
        _ => return None,
    };
    let body = node.child_by_field_name("body")?;
    let changed = nodes(body).any(|node| {
        matches!(node.kind(), "assignment_expression" | "update_expression")
            && node
                .child_by_field_name("left")
                .or_else(|| node.child_by_field_name("argument"))
                .is_some_and(|item| source.text(item) == variable)
    });
    Some(source.text(target) == variable && step != 0.0 && (step > 0.0) == ascending && !changed)
}

pub(crate) fn nodes(root: Node<'_>) -> impl Iterator<Item = Node<'_>> {
    let mut stack = vec![root];
    std::iter::from_fn(move || {
        let node = stack.pop()?;
        stack.extend(children(node).into_iter().rev());
        Some(node)
    })
}
