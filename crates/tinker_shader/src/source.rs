//! Parsed GLSL files and the location of a source problem.

use std::path::{Path, PathBuf};

use tinker_core::{Access, Ctx, Error, Span};
use tinker_syntax::tree_sitter::{Node, Tree};
use tinker_syntax::{node_span, node_text, parse_glsl};

pub(crate) struct Source {
    pub(crate) path: PathBuf,
    pub(crate) text: String,
    pub(crate) tree: Tree,
}

#[derive(Debug)]
pub(crate) struct Problem {
    pub(crate) path: PathBuf,
    pub(crate) span: Option<Span>,
    pub(crate) message: String,
}

impl Source {
    pub(crate) fn read(ctx: &Ctx, path: PathBuf) -> Result<Self, Problem> {
        let result = ctx.read(&path).and_then(|bytes| {
            String::from_utf8(bytes).map_err(|_| Error::Failed("GLSL source is not UTF-8".into()))
        });
        let read = || {
            let text = result?;
            let tree = parse_glsl(&text).map_err(|error| Error::Failed(error.to_string()))?;
            Ok::<_, Error>((text, tree))
        };
        let (text, tree) = read().map_err(|error| Problem {
            path: path.clone(),
            span: None,
            message: error.to_string(),
        })?;
        Ok(Self { path, text, tree })
    }

    pub(crate) fn text(&self, node: Node<'_>) -> &str {
        node_text(node, &self.text).expect("node belongs to the parsed source")
    }

    pub(crate) fn problem(&self, node: Node<'_>, message: impl Into<String>) -> Problem {
        Problem {
            path: self.path.clone(),
            span: node_span(node, &self.text),
            message: message.into(),
        }
    }
}

impl Problem {
    pub(crate) fn into_error(self, ctx: &Ctx) -> Error {
        let mut path = ctx.relative(&self.path);
        if let Some(span) = self.span {
            use std::fmt::Write as _;
            let _ = write!(path, ":{}:{}", span.start.line, span.start.column);
        }
        Error::Failed(format!("{path}: {}", self.message))
    }
}

/// Accept absolute input paths within the workspace, and retain their real path components.
pub(crate) fn workspace_path(ctx: &Ctx, path: &Path, access: Access) -> Result<PathBuf, Error> {
    let root = ctx.resolve(Path::new("."), Access::Read)?;
    let resolved = ctx.resolve(path, access)?;
    resolved
        .strip_prefix(root)
        .map(Path::to_owned)
        .map_err(|_| {
            Error::Usage(format!(
                "{}: expected a path inside the workspace",
                path.display()
            ))
        })
}

/// Named children in syntax order, including preprocessor directives and comments.
pub(crate) fn children(node: Node<'_>) -> Vec<Node<'_>> {
    node.named_children(&mut node.walk()).collect()
}

/// Return the first offending node, omitting its ancestors.
pub(crate) fn syntax_error(node: Node<'_>) -> Option<Node<'_>> {
    if node.is_error() || node.is_missing() {
        return Some(node);
    }
    if !node.has_error() {
        return None;
    }
    node.children(&mut node.walk()).find_map(syntax_error)
}

pub(crate) fn uniform(node: Node<'_>, source: &Source) -> bool {
    node.kind() == "declaration"
        && node.children(&mut node.walk()).any(|child| {
            child.kind() == "uniform"
                || (child.kind() == "type_qualifier" && source.text(child) == "uniform")
        })
}
