//! Conservative expression bounds for local GLSL checks.

use std::collections::BTreeMap;

use tinker_syntax::tree_sitter::Node;

use crate::source::{Source, children};

#[derive(Clone, Copy)]
pub(super) struct Bounds {
    low: f64,
    high: f64,
}

impl Bounds {
    const UNKNOWN: Self = Self {
        low: f64::NEG_INFINITY,
        high: f64::INFINITY,
    };

    fn between(low: f64, high: f64) -> Self {
        if low <= high {
            Self { low, high }
        } else {
            Self::UNKNOWN
        }
    }

    fn exact(value: f64) -> Self {
        Self {
            low: value,
            high: value,
        }
    }

    pub(super) fn constant(self) -> Option<f64> {
        let Self { low, high } = self;
        (low.is_finite() && low.to_bits() == high.to_bits()).then_some(low)
    }

    pub(super) fn nonnegative(self) -> bool {
        self.low >= 0.0
    }

    pub(super) fn nonzero(self) -> bool {
        self.low > 0.0 || self.high < 0.0
    }

    fn abs(self) -> Self {
        if self.low >= 0.0 {
            self
        } else if self.high <= 0.0 {
            Self::between(-self.high, -self.low)
        } else {
            Self::between(0.0, self.high.max(-self.low))
        }
    }

    fn product(self, other: Self) -> Self {
        Self::extrema([
            self.low * other.low,
            self.low * other.high,
            self.high * other.low,
            self.high * other.high,
        ])
    }

    fn extrema(values: [f64; 4]) -> Self {
        if values.iter().any(|value| value.is_nan()) {
            return Self::UNKNOWN;
        }
        Self::between(
            values.into_iter().fold(f64::INFINITY, f64::min),
            values.into_iter().fold(f64::NEG_INFINITY, f64::max),
        )
    }
}

pub(super) struct Facts<'a> {
    source: &'a Source,
    constants: BTreeMap<&'a str, Bounds>,
}

impl<'a> Facts<'a> {
    pub(super) fn new(source: &'a Source, nodes: &[Node<'_>]) -> Self {
        let mut counts = BTreeMap::new();
        let mut initializers = Vec::new();
        for &node in nodes {
            if matches!(node.kind(), "preproc_def" | "preproc_function_def")
                && let Some(name) = node.child_by_field_name("name")
            {
                let name = source.text(name);
                *counts.entry(name).or_insert(0) += 1;
                if node.kind() == "preproc_def"
                    && let Some(value) = node.child_by_field_name("value")
                {
                    initializers.push((name, value));
                }
                continue;
            }
            if !matches!(node.kind(), "declaration" | "parameter_declaration") {
                continue;
            }
            let constant = node
                .children(&mut node.walk())
                .any(|child| source.text(child) == "const");
            for child in node.children_by_field_name("declarator", &mut node.walk()) {
                if let Some(name) = declarator_name(child) {
                    let name = source.text(name);
                    *counts.entry(name).or_insert(0) += 1;
                    if constant && let Some(value) = child.child_by_field_name("value") {
                        initializers.push((name, value));
                    }
                }
            }
        }
        let mut facts = Self {
            source,
            constants: BTreeMap::new(),
        };
        for (name, value) in initializers {
            // GLSL permits shadowing. Do not use a name whose binding could differ.
            if counts[name] == 1
                && let Some(value) = facts.bounds(value).constant()
            {
                facts.constants.insert(name, Bounds::exact(value));
            }
        }
        facts
    }

    pub(super) fn bounds(&self, node: Node<'_>) -> Bounds {
        self.expression(unparen(node), 0).unwrap_or(Bounds::UNKNOWN)
    }

    pub(super) fn vector_nonzero(&self, node: Node<'_>) -> bool {
        let node = unparen(node);
        self.bounds(node).nonzero()
            || call(node, self.source).is_some_and(|(name, args)| {
                vector(name) && args.into_iter().any(|arg| self.bounds(arg).nonzero())
            })
    }

    fn expression(&self, node: Node<'_>, depth: usize) -> Option<Bounds> {
        if depth >= 64 {
            return None;
        }
        let bound = |argument| {
            self.expression(unparen(argument), depth + 1)
                .unwrap_or(Bounds::UNKNOWN)
        };
        Some(match node.kind() {
            "number_literal" | "preproc_arg" => {
                Bounds::exact(number(self.source.text(node).trim())?)
            }
            "identifier" => *self.constants.get(self.source.text(node))?,
            "unary_expression" => {
                let inner = bound(node.child_by_field_name("argument")?);
                match self.source.text(node.child_by_field_name("operator")?) {
                    "+" => inner,
                    "-" => Bounds::between(-inner.high, -inner.low),
                    _ => return None,
                }
            }
            "binary_expression" => {
                let left = node.child_by_field_name("left")?;
                let right = node.child_by_field_name("right")?;
                let a = bound(left);
                let b = bound(right);
                match self.source.text(node.child_by_field_name("operator")?) {
                    "+" => Bounds::between(a.low + b.low, a.high + b.high),
                    "-" => Bounds::between(a.low - b.high, a.high - b.low),
                    "*" if left.kind() == "identifier"
                        && self.source.text(left) == self.source.text(right) =>
                    {
                        Bounds::between(0.0, f64::INFINITY)
                    }
                    "*" => a.product(b),
                    // Division may be integer division. Its result type requires resolution.
                    _ => return None,
                }
            }
            "call_expression" => {
                let (name, args) = call(node, self.source)?;
                match (name, args.as_slice()) {
                    ("abs", [arg]) => bound(*arg).abs(),
                    ("max", [left, right]) => {
                        let (a, b) = (bound(*left), bound(*right));
                        Bounds::between(a.low.max(b.low), a.high.max(b.high))
                    }
                    ("min", [left, right]) => {
                        let (a, b) = (bound(*left), bound(*right));
                        Bounds::between(a.low.min(b.low), a.high.min(b.high))
                    }
                    ("clamp", [_, low, high]) => {
                        Bounds::between(bound(*low).low, bound(*high).high)
                    }
                    ("fract" | "length" | "sqrt", [_]) => Bounds::between(0.0, f64::INFINITY),
                    ("float", [arg]) => bound(*arg),
                    (name, [first, rest @ ..]) if vector(name) => {
                        rest.iter().fold(bound(*first), |range, &arg| {
                            let next = bound(arg);
                            Bounds::between(range.low.min(next.low), range.high.max(next.high))
                        })
                    }
                    _ => return None,
                }
            }
            _ => return None,
        })
    }
}

pub(super) fn declarator_name(node: Node<'_>) -> Option<Node<'_>> {
    if node.kind() == "identifier" {
        Some(node)
    } else {
        node.child_by_field_name("declarator")
            .and_then(declarator_name)
    }
}

pub(super) fn unparen(mut node: Node<'_>) -> Node<'_> {
    while node.kind() == "parenthesized_expression" {
        let Some(inner) = children(node)
            .into_iter()
            .find(|child| child.kind() != "comment")
        else {
            break;
        };
        node = inner;
    }
    node
}

pub(super) fn call<'tree, 'text>(
    node: Node<'tree>,
    source: &'text Source,
) -> Option<(&'text str, Vec<Node<'tree>>)> {
    let function = node.child_by_field_name("function")?;
    let arguments = node.child_by_field_name("arguments")?;
    let args = children(arguments)
        .into_iter()
        .filter(|arg| arg.kind() != "comment")
        .collect();
    Some((source.text(function), args))
}

fn number(text: &str) -> Option<f64> {
    let text = text.trim_end_matches(['u', 'U']);
    let value = if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        f64::from(u32::from_str_radix(hex, 16).ok()?)
    } else if text.starts_with('0') && text.len() > 1 && text.bytes().all(|b| b.is_ascii_digit()) {
        f64::from(u32::from_str_radix(text, 8).ok()?)
    } else {
        text.trim_end_matches(['f', 'F', 'l', 'L']).parse().ok()?
    };
    value.is_finite().then_some(value)
}

fn vector(name: &str) -> bool {
    matches!(name, "vec2" | "vec3" | "vec4")
}
