//! Command path validation and the derived MCP tool name.

/// Join the path segments into the MCP tool name.
#[must_use]
pub fn mcp_name(path: &[&str]) -> String {
    path.join("_")
}

/// Whether a path has valid CLI segments and fits the MCP tool name limit.
#[must_use]
pub fn is_valid(path: &[&str]) -> bool {
    // The full name includes the 13-character prefix "mcp__tinker__".
    (1..=4).contains(&path.len())
        && path.iter().all(|segment| valid_segment(segment))
        && mcp_name(path).len() <= 51
}

fn valid_segment(segment: &str) -> bool {
    // Mutant (`mutant_core_segment_unchecked`): allow every segment.
    cfg!(mutant = "mutant_core_segment_unchecked")
        || (segment
            .as_bytes()
            .first()
            .is_some_and(|&byte| is_lowercase_or_digit(byte))
            && !segment.ends_with('-')
            && segment
                .bytes()
                .all(|byte| is_lowercase_or_digit(byte) || byte == b'-'))
}

fn is_lowercase_or_digit(byte: u8) -> bool {
    byte.is_ascii_lowercase() || byte.is_ascii_digit()
}

#[cfg(test)]
mod tests {
    use super::is_valid;

    #[test]
    fn a_segment_outside_the_alphabet_is_refused() {
        let long_segment = "x".repeat(50);
        for path in [
            &["flutter_generate"][..],
            &["Flutter"],
            &["-x"],
            &["x-"],
            &[""],
            &[],
            &["a", "b", "c", "d", "e"],
            &[&long_segment, "y"],
        ] {
            assert!(!is_valid(path), "accepted {path:?}");
        }
        for path in [
            &["svg2canvas"][..],
            &["shader-uniforms"],
            &["9"],
            &["a", "b", "c", "d"],
            &[&long_segment],
            &[&"x".repeat(49), "y"],
        ] {
            assert!(is_valid(path), "refused {path:?}");
        }
    }
}
