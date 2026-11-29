//! `cargo xtask coverage <JSON> [--check]` (#56, D-023): line coverage per crate, and the
//! floors of the pre-release gate.
//!
//! The input is what `cargo llvm-cov nextest --json --summary-only --output-path <JSON>`
//! writes, llvm-cov's export format: `data[0].files[]`, each with a `filename` and
//! `summary.lines.{count,covered}`. The lines of every file under `crates/<crate>/` are summed
//! into its crate; files elsewhere (the xtask) are left out. One line a crate is printed. With
//! `--check`, a crate below its floor fails, and so does a floor whose crate the report does not
//! mention (a crate renamed or no longer measured). The floors are `xtask/coverage.toml`:
//!
//! ```toml
//! [floors]
//! tinker_core = 80.0   # percent of lines
//! ```
//!
//! For one crate, `cargo llvm-cov nextest -p <crate> --summary-only` is enough: with `-p` the
//! report holds that crate alone. Under `--workspace` a domain's tests also cover core, so the
//! two figures differ (docs/architecture.md, "Testing").

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::{Component, Path};

use toml_edit::Document;

/// Lines of code and how many of them ran.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
struct Lines {
    count: u64,
    covered: u64,
}

impl Lines {
    fn percent(self) -> f64 {
        if self.count == 0 {
            100.0
        } else {
            // Line counts stay far below 2^52, where u64 to f64 loses nothing.
            #[allow(clippy::cast_precision_loss)]
            let ratio = self.covered as f64 / self.count as f64;
            ratio * 100.0
        }
    }
}

/// The crate a file of the report belongs to: `crates/<crate>/...` below `root`.
fn crate_of(file: &Path, root: &Path) -> Option<String> {
    let relative = file.strip_prefix(root).ok()?;
    let mut parts = relative.components().filter_map(|c| match c {
        Component::Normal(part) => part.to_str(),
        _ => None,
    });
    (parts.next()? == "crates").then_some(())?;
    parts.next().map(str::to_owned)
}

/// The lines of the report summed per crate.
fn summarize(report: &serde_json::Value, root: &Path) -> Result<BTreeMap<String, Lines>, String> {
    let files = report
        .pointer("/data/0/files")
        .and_then(serde_json::Value::as_array)
        .ok_or("not llvm-cov's JSON export: no data[0].files")?;
    let mut crates: BTreeMap<String, Lines> = BTreeMap::new();
    for file in files {
        let name = file
            .get("filename")
            .and_then(serde_json::Value::as_str)
            .ok_or("a file without a filename")?;
        let lines = file
            .pointer("/summary/lines")
            .ok_or_else(|| format!("{name}: no summary.lines"))?;
        let number = |key: &str| {
            lines
                .get(key)
                .and_then(serde_json::Value::as_u64)
                .ok_or_else(|| format!("{name}: summary.lines.{key} is not a count"))
        };
        let Some(krate) = crate_of(Path::new(name), root) else {
            continue;
        };
        let sum = crates.entry(krate).or_default();
        sum.count += number("count")?;
        sum.covered += number("covered")?;
    }
    Ok(crates)
}

/// The floors of `xtask/coverage.toml`: crate to percent of lines.
fn floors(text: &str) -> Result<BTreeMap<String, f64>, String> {
    let document = Document::parse(text).map_err(|e| e.message().trim().to_owned())?;
    let mut floors = BTreeMap::new();
    for (key, _) in document.as_table() {
        if key != "floors" {
            return Err(format!("unknown key {key:?}, expected [floors]"));
        }
    }
    let Some(table) = document.as_table().get("floors") else {
        return Ok(floors);
    };
    let table = table.as_table().ok_or("`floors` must be a table")?;
    for (krate, value) in table {
        let percent = value
            .as_float()
            .or_else(|| {
                value
                    .as_integer()
                    .and_then(|i| i32::try_from(i).ok())
                    .map(f64::from)
            })
            .filter(|p| (0.0..=100.0).contains(p))
            .ok_or_else(|| format!("{krate}: the floor is not a percent between 0 and 100"))?;
        floors.insert(krate.to_owned(), percent);
    }
    Ok(floors)
}

/// Every crate below its floor, and every floor without its crate, one line each.
fn below(crates: &BTreeMap<String, Lines>, floors: &BTreeMap<String, f64>) -> Vec<String> {
    let mut out = Vec::new();
    for (krate, &floor) in floors {
        match crates.get(krate) {
            None => out.push(format!(
                "{krate} has a floor of {floor:.1}% but no line in the report"
            )),
            // Mutant (`mutant_xtask_coverage_floor_ignored`): every crate is above its floor.
            Some(lines)
                if lines.percent() < floor
                    && !cfg!(mutant = "mutant_xtask_coverage_floor_ignored") =>
            {
                out.push(format!(
                    "{krate}: {:.1}% of lines, below its floor of {floor:.1}%",
                    lines.percent()
                ));
            }
            Some(_) => {}
        }
    }
    out
}

/// One line a crate: name, lines, covered, percent and floor.
fn table(crates: &BTreeMap<String, Lines>, floors: &BTreeMap<String, f64>) -> String {
    let width = crates.keys().map(String::len).max().unwrap_or(5).max(5);
    let mut out = format!(
        "{:<width$}  {:>7}  {:>7}  {:>6}  floor\n",
        "crate", "lines", "covered", "%"
    );
    for (krate, lines) in crates {
        let floor = floors
            .get(krate)
            .map_or_else(|| "-".to_owned(), |f| format!("{f:.1}"));
        let _ = writeln!(
            out,
            "{krate:<width$}  {:>7}  {:>7}  {:>6.1}  {floor}",
            lines.count,
            lines.covered,
            lines.percent()
        );
    }
    out
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let mut check = false;
    let mut input = None;
    for arg in args {
        match arg.as_str() {
            "--check" => check = true,
            flag if flag.starts_with("--") => return Err(format!("unknown flag {flag}")),
            path if input.is_none() => input = Some(path.to_owned()),
            extra => return Err(format!("one report only, got {extra:?} as well")),
        }
    }
    let input = input.ok_or("usage: cargo xtask coverage <JSON> [--check]")?;
    let text = std::fs::read_to_string(&input).map_err(|e| format!("cannot read {input}: {e}"))?;
    let report: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("{input}: {e}"))?;
    let root = crate::workspace_root();
    let crates = summarize(&report, &root)?;
    let floors_path = root.join("xtask").join("coverage.toml");
    let floors = floors(
        &std::fs::read_to_string(&floors_path)
            .map_err(|e| format!("cannot read {}: {e}", floors_path.display()))?,
    )
    .map_err(|e| format!("{}: {e}", floors_path.display()))?;
    print!("{}", table(&crates, &floors));
    if !check {
        return Ok(());
    }
    let found = below(&crates, &floors);
    if found.is_empty() {
        return Ok(());
    }
    for line in &found {
        eprintln!("  {line}");
    }
    Err(format!(
        "{} crate(s) below their coverage floor",
        found.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::{Lines, below, crate_of, floors, summarize, table};
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};

    fn root() -> PathBuf {
        PathBuf::from("/work/tinker")
    }

    /// llvm-cov's export with one file a (path, count, covered).
    fn report(files: &[(&str, u64, u64)]) -> serde_json::Value {
        let files: Vec<serde_json::Value> = files
            .iter()
            .map(|(path, count, covered)| {
                serde_json::json!({
                    "filename": root().join(path).to_string_lossy(),
                    "summary": { "lines": { "count": count, "covered": covered, "percent": 0.0 } }
                })
            })
            .collect();
        serde_json::json!({ "type": "llvm.coverage.json.export", "data": [{ "files": files }] })
    }

    #[test]
    fn lines_are_summed_per_crate_and_the_rest_is_left_out() {
        let r = report(&[
            ("crates/tinker_core/src/lib.rs", 10, 8),
            ("crates/tinker_core/src/cli.rs", 30, 12),
            ("crates/tinker_svg/src/lib.rs", 5, 5),
            ("xtask/src/main.rs", 100, 0),
        ]);
        let crates = summarize(&r, &root()).unwrap();
        assert_eq!(
            crates.into_iter().collect::<Vec<_>>(),
            [
                (
                    "tinker_core".to_owned(),
                    Lines {
                        count: 40,
                        covered: 20
                    }
                ),
                (
                    "tinker_svg".to_owned(),
                    Lines {
                        count: 5,
                        covered: 5
                    }
                ),
            ]
        );
        assert!(summarize(&serde_json::json!({}), &root()).is_err());
        assert_eq!(
            crate_of(Path::new("/elsewhere/crates/x/a.rs"), &root()),
            None
        );
    }

    #[test]
    fn a_crate_below_its_floor_fails() {
        let crates = summarize(
            &report(&[
                ("crates/tinker_core/src/lib.rs", 100, 79),
                ("crates/tinker_svg/src/lib.rs", 100, 90),
            ]),
            &root(),
        )
        .unwrap();
        let floors = floors("[floors]\ntinker_core = 80.0\ntinker_svg = 90\n").unwrap();
        let found = below(&crates, &floors);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].starts_with("tinker_core: 79.0%"), "{found:?}");
    }

    #[test]
    fn a_floor_without_its_crate_in_the_report_fails() {
        let found = below(
            &BTreeMap::new(),
            &floors("[floors]\ntinker_gone = 50\n").unwrap(),
        );
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("no line in the report"), "{found:?}");
    }

    #[test]
    fn the_floors_file_is_strict() {
        assert!(floors("").unwrap().is_empty());
        assert!(floors("[floors]\n").unwrap().is_empty());
        for bad in [
            "[floors]\nx = 101\n",
            "[floors]\nx = \"80\"\n",
            "[limits]\nx = 1\n",
            "floors = 1\n",
        ] {
            assert!(floors(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_table_has_one_line_a_crate() {
        let mut crates = BTreeMap::new();
        crates.insert(
            "tinker_core".to_owned(),
            Lines {
                count: 4,
                covered: 3,
            },
        );
        crates.insert("tinker_svg".to_owned(), Lines::default());
        let floors = floors("[floors]\ntinker_core = 70\n").unwrap();
        let text = table(&crates, &floors);
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), 3, "{text}");
        assert!(
            lines[1].starts_with("tinker_core") && lines[1].ends_with("75.0  70.0"),
            "{text}"
        );
        assert!(lines[2].ends_with("100.0  -"), "{text}");
    }
}
