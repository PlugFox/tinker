use tinker_core::Position;
use tree_sitter::Point;

use super::{Language, SyntaxError, position};

#[test]
fn enabled_grammars_parse_their_fixtures_without_errors() {
    let fixtures: &[(Language, &str)] = &[
        #[cfg(feature = "dart")]
        (
            Language::Dart,
            include_str!("../tests/fixtures/sample.dart"),
        ),
        #[cfg(feature = "rust")]
        (Language::Rust, include_str!("../tests/fixtures/sample.rs")),
        #[cfg(feature = "typescript")]
        (
            Language::TypeScript,
            include_str!("../tests/fixtures/sample.ts"),
        ),
        #[cfg(feature = "typescript")]
        (Language::Tsx, include_str!("../tests/fixtures/sample.tsx")),
        #[cfg(feature = "python")]
        (
            Language::Python,
            include_str!("../tests/fixtures/sample.py"),
        ),
        #[cfg(feature = "yaml")]
        (
            Language::Yaml,
            include_str!("../tests/fixtures/sample.yaml"),
        ),
        #[cfg(feature = "glsl")]
        (
            Language::Glsl,
            include_str!("../tests/fixtures/sample.glsl"),
        ),
        #[cfg(feature = "wgsl")]
        (
            Language::Wgsl,
            include_str!("../tests/fixtures/sample.wgsl"),
        ),
    ];
    for &(language, source) in fixtures {
        let tree = language.parse(source).unwrap();
        let root = tree.root_node();
        assert!(root.named_child_count() > 0, "empty {language:?} tree");
        assert!(!root.has_error(), "{language:?}: {}", root.to_sexp());
    }
}

#[test]
fn disabled_grammars_are_reported_without_selecting_a_fallback() {
    for (language, enabled) in [
        (Language::Dart, cfg!(feature = "dart")),
        (Language::Rust, cfg!(feature = "rust")),
        (Language::TypeScript, cfg!(feature = "typescript")),
        (Language::Tsx, cfg!(feature = "typescript")),
        (Language::Python, cfg!(feature = "python")),
        (Language::Yaml, cfg!(feature = "yaml")),
        (Language::Glsl, cfg!(feature = "glsl")),
        (Language::Wgsl, cfg!(feature = "wgsl")),
    ] {
        if enabled {
            assert!(language.grammar().is_ok(), "{language:?}");
        } else {
            assert!(matches!(
                language.parse(""),
                Err(SyntaxError::Disabled(disabled)) if disabled == language
            ));
        }
    }
}

#[test]
fn diagnostic_columns_count_characters_after_the_line_start() {
    let source = "header\nxé😀";
    let point = Point {
        row: 1,
        column: "xé😀".len(),
    };
    assert_eq!(
        position(point, source.len(), source),
        Some(Position { line: 2, column: 4 })
    );
}

#[cfg(feature = "rust")]
#[test]
fn a_query_returns_named_captures_with_source_ranges_and_text() {
    use tinker_core::Span;

    use super::{byte_range, captures, node_span, node_text, parse_rust};

    let source = "fn café() {}\nfn next() {}\n";
    let tree = parse_rust(source).unwrap();
    let query = Language::Rust
        .query("(function_item name: (identifier) @name)")
        .unwrap();
    let found = captures(&query, tree.root_node(), source);
    assert_eq!(query.capture_names(), ["name"]);
    assert_eq!(found.len(), 2);
    assert_eq!(node_text(found[0].node, source), Some("café"));
    assert_eq!(node_text(found[1].node, source), Some("next"));
    assert_eq!(byte_range(found[0].node), 3..8);
    assert_eq!(node_text(found[0].node, ""), None);
    assert_eq!(
        node_span(found[0].node, source),
        Some(Span {
            start: Position { line: 1, column: 4 },
            end: Position { line: 1, column: 8 },
        })
    );
}

#[cfg(feature = "rust")]
#[test]
fn the_ast_grep_adapter_uses_the_shared_grammar() {
    use super::LanguageExt;

    let language = Language::Rust.ast_grep().unwrap();
    assert_eq!(
        language.get_ts_language(),
        Language::Rust.grammar().unwrap()
    );
    let ast = language.ast_grep("fn sample() {}");
    let root = ast.root();
    let found = root.find("fn $NAME() {}").unwrap();
    assert_eq!(found.text(), "fn sample() {}");
}

#[cfg(feature = "rust")]
#[test]
fn parse_errors_remain_available_to_callers() {
    let tree = Language::Rust.parse("fn {").unwrap();
    assert!(tree.root_node().has_error());
}
