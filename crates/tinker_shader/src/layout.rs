//! The packed Flutter float slots and separately indexed image samplers.

use std::collections::BTreeSet;
use std::fs;
use std::path::{Component, Path, PathBuf};

use schemars::JsonSchema;
use serde::Serialize;
use tinker_core::{Access, Ctx};
use tinker_syntax::tree_sitter::Node;

use crate::source::{Problem, Source, children, syntax_error, uniform, workspace_path};

const RUNTIME_HEADER: &str = "flutter/runtime_effect.glsl";
const INCLUDE_DEPTH: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq, JsonSchema, Serialize)]
pub(crate) enum Type {
    #[serde(rename = "float")]
    Float,
    #[serde(rename = "vec2")]
    Vec2,
    #[serde(rename = "vec3")]
    Vec3,
    #[serde(rename = "vec4")]
    Vec4,
    #[serde(rename = "mat2")]
    Mat2,
    #[serde(rename = "mat3")]
    Mat3,
    #[serde(rename = "mat4")]
    Mat4,
    #[serde(rename = "sampler2D")]
    Sampler2d,
}

impl Type {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        Some(match text {
            "float" => Self::Float,
            "vec2" => Self::Vec2,
            "vec3" => Self::Vec3,
            "vec4" => Self::Vec4,
            "mat2" | "mat2x2" => Self::Mat2,
            "mat3" | "mat3x3" => Self::Mat3,
            "mat4" | "mat4x4" => Self::Mat4,
            "sampler2D" => Self::Sampler2d,
            _ => return None,
        })
    }

    pub(crate) fn dimensions(self) -> (usize, usize) {
        match self {
            Self::Float | Self::Sampler2d => (1, 1),
            Self::Vec2 => (1, 2),
            Self::Vec3 => (1, 3),
            Self::Vec4 => (1, 4),
            Self::Mat2 => (2, 2),
            Self::Mat3 => (3, 3),
            Self::Mat4 => (4, 4),
        }
    }
}

#[derive(Debug, JsonSchema, Serialize)]
pub(crate) struct Uniform {
    pub(crate) name: String,
    #[serde(rename = "type")]
    pub(crate) kind: Type,
    pub(crate) slot: usize,
}

#[derive(Debug, Default)]
pub(crate) struct Layout {
    pub(crate) uniforms: Vec<Uniform>,
    pub(crate) files: BTreeSet<PathBuf>,
    floats: usize,
    samplers: usize,
}

impl Layout {
    pub(crate) fn read(ctx: &Ctx, path: &Path) -> (Self, Result<(), Problem>) {
        let mut loader = Loader {
            ctx,
            entry_dir: path.parent().unwrap_or_else(|| Path::new("")),
            layout: Self::default(),
            stack: Vec::new(),
            macros: BTreeSet::new(),
            names: BTreeSet::new(),
        };
        let result = loader.file(path.to_owned());
        (loader.layout, result)
    }
}

struct Loader<'a> {
    ctx: &'a Ctx,
    entry_dir: &'a Path,
    layout: Layout,
    stack: Vec<PathBuf>,
    macros: BTreeSet<String>,
    names: BTreeSet<String>,
}

impl Loader<'_> {
    fn file(&mut self, path: PathBuf) -> Result<(), Problem> {
        self.layout.files.insert(path.clone());
        let source = Source::read(self.ctx, path.clone())?;
        let root = source.tree.root_node();
        if let Some(error) = syntax_error(root) {
            return Err(source.problem(error, "invalid GLSL syntax"));
        }
        self.stack.push(path);
        let result = self.top_level(&source, root);
        self.stack.pop();
        result
    }

    fn top_level(&mut self, source: &Source, root: Node<'_>) -> Result<(), Problem> {
        let nodes: Vec<_> = children(root)
            .into_iter()
            .filter(|node| node.kind() != "comment")
            .collect();
        // A conventional whole-file include guard affects presence, not slot order.
        if let [guard] = nodes.as_slice()
            && let Some(name) = include_guard(*guard, source)
        {
            return if self.macros.contains(name) {
                Ok(())
            } else {
                self.visit(source, children(*guard), false)
            };
        }
        self.visit(source, nodes, false)
    }

    fn visit(
        &mut self,
        source: &Source,
        nodes: Vec<Node<'_>>,
        conditional: bool,
    ) -> Result<(), Problem> {
        for node in nodes {
            match node.kind() {
                "declaration" if uniform(node, source) => {
                    if conditional {
                        return Err(source
                            .problem(node, "uniform layout depends on a preprocessor condition"));
                    }
                    self.declare(source, node)?;
                }
                "preproc_include" => self.include(source, node, conditional)?,
                "preproc_def" | "preproc_function_def" => self.define(source, node)?,
                "preproc_if" | "preproc_ifdef" | "preproc_elif" | "preproc_elifdef"
                | "preproc_else" => self.visit(source, children(node), true)?,
                _ => {}
            }
        }
        Ok(())
    }

    fn define(&mut self, source: &Source, node: Node<'_>) -> Result<(), Problem> {
        if let Some(value) = node.child_by_field_name("value") {
            let value = source.text(value);
            if value.contains("##")
                || value
                    .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                    .any(|token| token == "uniform")
            {
                return Err(source.problem(
                    node,
                    "uniform declarations must be written directly in GLSL",
                ));
            }
        }
        if let Some(name) = node.child_by_field_name("name") {
            self.macros.insert(source.text(name).into());
        }
        Ok(())
    }

    fn include(
        &mut self,
        source: &Source,
        node: Node<'_>,
        conditional: bool,
    ) -> Result<(), Problem> {
        let path = node
            .child_by_field_name("path")
            .ok_or_else(|| source.problem(node, "expected a literal GLSL include path"))?;
        let path = source.text(path);
        let path = path
            .strip_prefix('"')
            .and_then(|path| path.strip_suffix('"'))
            .or_else(|| {
                path.strip_prefix('<')
                    .and_then(|path| path.strip_suffix('>'))
            })
            .ok_or_else(|| source.problem(node, "expected a literal GLSL include path"))?;
        let include = Path::new(path);
        if include.has_root() || matches!(include.components().next(), Some(Component::Prefix(_))) {
            return Err(source.problem(node, "GLSL include paths must be relative"));
        }
        // Mutant (`mutant_shader_uniform_skip_includes`): declarations in headers disappear.
        if cfg!(mutant = "mutant_shader_uniform_skip_includes") {
            return Ok(());
        }
        let current_dir = source.path.parent().unwrap_or_else(|| Path::new(""));
        for directory in [current_dir, self.entry_dir] {
            let candidate = directory.join(include);
            match fs::symlink_metadata(self.ctx.root().join(&candidate)) {
                Ok(_) => {
                    if conditional {
                        return Err(
                            source.problem(node, "uniform layout depends on a conditional include")
                        );
                    }
                    let file = workspace_path(self.ctx, &candidate, Access::Read)
                        .map_err(|error| source.problem(node, error.to_string()))?;
                    if self.stack.contains(&file) || self.stack.len() >= INCLUDE_DEPTH {
                        return Err(source.problem(node, "GLSL include cycle or excessive nesting"));
                    }
                    return self.file(file);
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(source.problem(node, error.to_string())),
            }
        }
        // The SDK header provides FlutterFragCoord and the backend input, with no uniforms.
        // Its implementation is supplied by Flutter at compile time.
        if path == RUNTIME_HEADER {
            return Ok(());
        }
        Err(source.problem(node, format!("GLSL include `{path}` was not found")))
    }

    fn declare(&mut self, source: &Source, node: Node<'_>) -> Result<(), Problem> {
        if let Some(layout) = children(node)
            .into_iter()
            .find(|child| child.kind() == "layout_specification")
        {
            return Err(source.problem(
                layout,
                "explicit uniform layouts can change Flutter slot order",
            ));
        }
        let type_node = node.child_by_field_name("type").ok_or_else(|| {
            source.problem(
                node,
                "uniform blocks are unsupported by Flutter fragment shaders",
            )
        })?;
        let kind = Type::parse(source.text(type_node)).ok_or_else(|| {
            source.problem(
                type_node,
                format!("unsupported uniform type `{}`", source.text(type_node)),
            )
        })?;
        for declarator in node.children_by_field_name("declarator", &mut node.walk()) {
            if declarator.kind() != "identifier" {
                return Err(source.problem(
                    declarator,
                    "expected a plain uniform name without an array or initializer",
                ));
            }
            let name = source.text(declarator);
            if self.macros.contains(name) {
                return Err(
                    source.problem(declarator, "uniform names must be written directly in GLSL")
                );
            }
            if !self.names.insert(name.into()) {
                return Err(source.problem(declarator, format!("duplicate uniform `{name}`")));
            }
            // Mutant (`mutant_shader_uniform_sampler_shared_slots`): count samplers as floats.
            let slot = if kind == Type::Sampler2d
                && !cfg!(mutant = "mutant_shader_uniform_sampler_shared_slots")
            {
                let slot = self.layout.samplers;
                self.layout.samplers += 1;
                slot
            } else {
                let slot = self.layout.floats;
                let (columns, rows) = kind.dimensions();
                self.layout.floats += columns * rows;
                slot
            };
            self.layout.uniforms.push(Uniform {
                name: name.into(),
                kind,
                slot,
            });
        }
        Ok(())
    }
}

fn include_guard<'a>(node: Node<'_>, source: &'a Source) -> Option<&'a str> {
    if node.kind() != "preproc_ifdef"
        || node.child(0)?.kind() != "#ifndef"
        || node.child_by_field_name("alternative").is_some()
    {
        return None;
    }
    let name = node.child_by_field_name("name")?;
    let definition = children(node)
        .into_iter()
        .find(|child| *child != name && child.kind() != "comment")?;
    (definition.kind() == "preproc_def"
        && source.text(definition.child_by_field_name("name")?) == source.text(name))
    .then(|| source.text(name))
}
