//! Shared grammars and source locations for the domains that parse source code.
//!
//! The crate has no default grammars. Enable the Cargo features for the languages a
//! domain uses. The `typescript` feature includes TSX from the same grammar package.

use std::fmt;
use std::ops::Range;

use tinker_core::{Position, Span};
use tree_sitter::{Node, Parser, Point, Query, QueryCapture, QueryCursor, StreamingIterator, Tree};

pub use tree_sitter;

#[cfg(any(
    feature = "dart",
    feature = "rust",
    feature = "typescript",
    feature = "python",
    feature = "yaml"
))]
pub use ast_grep_language::{LanguageExt, SupportLang};

/// The grammars tinker can use. Each one must be enabled by its Cargo feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Language {
    Dart,
    Rust,
    TypeScript,
    Tsx,
    Python,
    Yaml,
    Glsl,
    Wgsl,
}

impl Language {
    /// Return the enabled ast-grep adapter for this language.
    #[cfg(any(
        feature = "dart",
        feature = "rust",
        feature = "typescript",
        feature = "python",
        feature = "yaml"
    ))]
    #[must_use]
    pub fn ast_grep(self) -> Option<SupportLang> {
        match self {
            #[cfg(feature = "dart")]
            Self::Dart => Some(SupportLang::Dart),
            #[cfg(feature = "rust")]
            Self::Rust => Some(SupportLang::Rust),
            #[cfg(feature = "typescript")]
            Self::TypeScript => Some(SupportLang::TypeScript),
            #[cfg(feature = "typescript")]
            Self::Tsx => Some(SupportLang::Tsx),
            #[cfg(feature = "python")]
            Self::Python => Some(SupportLang::Python),
            #[cfg(feature = "yaml")]
            Self::Yaml => Some(SupportLang::Yaml),
            _ => None,
        }
    }

    /// Return the grammar from the same runtime used by ast-grep.
    ///
    /// # Errors
    ///
    /// Returns [`SyntaxError::Disabled`] when the grammar feature is off.
    pub fn grammar(self) -> Result<tree_sitter::Language, SyntaxError> {
        #[cfg(any(
            feature = "dart",
            feature = "rust",
            feature = "typescript",
            feature = "python",
            feature = "yaml"
        ))]
        if let Some(language) = self.ast_grep() {
            return Ok(language.get_ts_language());
        }
        match self {
            #[cfg(feature = "glsl")]
            Self::Glsl => Ok(tree_sitter_glsl::LANGUAGE_GLSL.into()),
            #[cfg(feature = "wgsl")]
            Self::Wgsl => Ok(tree_sitter_wgsl_bevy::LANGUAGE.into()),
            _ => Err(SyntaxError::Disabled(self)),
        }
    }

    /// Parse UTF-8 source. The returned tree retains syntax errors and missing nodes.
    ///
    /// # Errors
    ///
    /// Returns an error when the grammar is disabled, incompatible, or produces no tree.
    pub fn parse(self, source: &str) -> Result<Tree, SyntaxError> {
        let grammar = self.grammar()?;
        let mut parser = Parser::new();
        parser
            .set_language(&grammar)
            .map_err(SyntaxError::Grammar)?;
        // Mutant (`mutant_syntax_parse_empty`): discard the supplied source.
        let source = if cfg!(mutant = "mutant_syntax_parse_empty") {
            ""
        } else {
            source
        };
        parser.parse(source, None).ok_or(SyntaxError::NoTree(self))
    }

    /// Compile a tree-sitter query for this grammar.
    ///
    /// # Errors
    ///
    /// Returns an error when the grammar is disabled or the query is invalid.
    pub fn query(self, pattern: &str) -> Result<Query, SyntaxError> {
        Query::new(&self.grammar()?, pattern).map_err(SyntaxError::Query)
    }
}

/// A failure to set up a grammar, parse a source, or compile a query.
#[derive(Debug)]
pub enum SyntaxError {
    Disabled(Language),
    Grammar(tree_sitter::LanguageError),
    NoTree(Language),
    Query(tree_sitter::QueryError),
}

impl fmt::Display for SyntaxError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Disabled(language) => write!(f, "{language:?} grammar is disabled"),
            Self::Grammar(error) => error.fmt(f),
            Self::NoTree(language) => write!(f, "{language:?} parser returned no tree"),
            Self::Query(error) => error.fmt(f),
        }
    }
}

impl std::error::Error for SyntaxError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Grammar(error) => Some(error),
            Self::Query(error) => Some(error),
            Self::Disabled(_) | Self::NoTree(_) => None,
        }
    }
}

macro_rules! parse_helpers {
    ($(($feature:literal, $parse:ident, $language:ident, $label:literal)),+ $(,)?) => {
        $(
            #[cfg(feature = $feature)]
            #[doc = concat!("Parse ", $label, " source.")]
            ///
            /// # Errors
            ///
            /// See [`Language::parse`].
            pub fn $parse(source: &str) -> Result<Tree, SyntaxError> {
                Language::$language.parse(source)
            }
        )+
    };
}

parse_helpers!(
    ("dart", parse_dart, Dart, "Dart"),
    ("rust", parse_rust, Rust, "Rust"),
    ("typescript", parse_typescript, TypeScript, "TypeScript"),
    ("typescript", parse_tsx, Tsx, "TSX"),
    ("python", parse_python, Python, "Python"),
    ("yaml", parse_yaml, Yaml, "YAML"),
    ("glsl", parse_glsl, Glsl, "GLSL"),
    ("wgsl", parse_wgsl, Wgsl, "WGSL"),
);

/// Collect a query's captures in source order using the text the tree was parsed from.
#[must_use]
pub fn captures<'tree>(query: &Query, node: Node<'tree>, source: &str) -> Vec<QueryCapture<'tree>> {
    // Mutant (`mutant_syntax_captures_empty`): ignore all query captures.
    if cfg!(mutant = "mutant_syntax_captures_empty") {
        return Vec::new();
    }
    let mut cursor = QueryCursor::new();
    let mut matches = cursor.captures(query, node, source.as_bytes());
    let mut captures = Vec::new();
    while let Some((matched, index)) = matches.next() {
        captures.push(matched.captures()[*index]);
    }
    captures
}

/// The node's half-open byte range, suitable for slicing or applying a text edit.
#[must_use]
pub fn byte_range(node: Node<'_>) -> Range<usize> {
    node.byte_range()
}

/// Borrow the node text, returning `None` if the range cannot slice this source.
#[must_use]
pub fn node_text<'source>(node: Node<'_>, source: &'source str) -> Option<&'source str> {
    source.get(byte_range(node))
}

/// Convert a UTF-8 node's range into a one-based diagnostic span.
///
/// Columns count Unicode scalar values. Supply the same source as for the tree.
#[must_use]
pub fn node_span(node: Node<'_>, source: &str) -> Option<Span> {
    let range = node.range();
    Some(Span {
        start: position(range.start_point, range.start_byte, source)?,
        end: position(range.end_point, range.end_byte, source)?,
    })
}

fn position(point: Point, byte: usize, source: &str) -> Option<Position> {
    let line_start = byte.checked_sub(point.column)?;
    let prefix = source.get(line_start..byte)?;
    // Mutant (`mutant_syntax_byte_column`): report UTF-8 bytes as diagnostic columns.
    let column = if cfg!(mutant = "mutant_syntax_byte_column") {
        point.column
    } else {
        prefix.chars().count()
    };
    Some(Position {
        line: point.row + 1,
        column: column + 1,
    })
}

#[cfg(test)]
mod tests;
