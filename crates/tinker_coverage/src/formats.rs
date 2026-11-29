//! Read the line coverage reported by LCOV, Cobertura and Istanbul.

use std::collections::BTreeMap;

use serde::Deserialize;

use crate::Lines;

pub(crate) struct File {
    pub path: String,
    pub lines: Lines,
}

pub(crate) struct Parsed {
    pub files: Vec<File>,
    pub roots: Vec<String>,
}

pub(crate) fn parse(text: &str) -> Result<Parsed, String> {
    let input = text.trim_start_matches('\u{feff}').trim_start();
    if input.starts_with('<') {
        cobertura(input)
    } else if input.starts_with('{') {
        Ok(Parsed {
            files: istanbul(input)?,
            roots: Vec::new(),
        })
    } else {
        Ok(Parsed {
            files: lcov(input)?,
            roots: Vec::new(),
        })
    }
}

fn lcov(input: &str) -> Result<Vec<File>, String> {
    let mut files = Vec::new();
    let mut current = None::<File>;
    for (index, line) in input.lines().enumerate() {
        let err = |reason: &str| format!("LCOV line {}: {reason}", index + 1);
        if let Some(path) = line
            .strip_prefix("SF:")
            .or_else(|| line.strip_prefix("KF:"))
        {
            if path.is_empty() || current.is_some() {
                return Err(err(
                    "expected a source path after the previous record ended",
                ));
            }
            current = Some(File {
                path: path.to_owned(),
                lines: Lines::new(),
            });
        } else if let Some(fields) = line.strip_prefix("DA:") {
            let file = current.as_mut().ok_or_else(|| err("DA without SF"))?;
            let mut fields = fields.split(',');
            let number = line_number(fields.next()).map_err(|reason| err(&reason))?;
            let hits = count(fields.next()).map_err(|reason| err(&reason))?;
            add(&mut file.lines, number, hits);
        } else if line == "end_of_record" {
            files.push(
                current
                    .take()
                    .ok_or_else(|| err("end_of_record without SF"))?,
            );
        } else if !line.trim().is_empty()
            && !line.starts_with('#')
            && line.split_once(':').is_none()
        {
            return Err(err("expected a coverage record"));
        }
    }
    if current.is_some() {
        return Err("LCOV source record has no end_of_record".into());
    }
    if files.is_empty()
        && input
            .lines()
            .any(|line| !line.trim().is_empty() && !line.starts_with('#'))
    {
        return Err("report contains no LCOV source records".into());
    }
    Ok(files)
}

fn cobertura(input: &str) -> Result<Parsed, String> {
    // Accept the DTD declaration commonly emitted by Cobertura. Parse the report locally.
    let document = roxmltree::Document::parse_with_options(
        input,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .map_err(|error| error.to_string())?;
    if !document.root_element().has_tag_name("coverage") {
        return Err("Cobertura report must have a coverage root element".into());
    }
    let roots = document
        .root_element()
        .children()
        .filter(|node| node.has_tag_name("sources"))
        .flat_map(|sources| sources.children())
        .filter(|node| node.has_tag_name("source"))
        .filter_map(|source| source.text())
        .map(str::trim)
        .filter(|source| !source.is_empty())
        .map(str::to_owned)
        .collect();
    let mut files = BTreeMap::<String, Lines>::new();
    for class in document
        .descendants()
        .filter(|node| node.has_tag_name("class"))
    {
        let path = class
            .attribute("filename")
            .filter(|path| !path.is_empty())
            .ok_or_else(|| "Cobertura class is missing its filename".to_owned())?;
        let lines = files.entry(path.to_owned()).or_default();
        for entry in class
            .children()
            .filter(|node| node.has_tag_name("lines"))
            .flat_map(|lines| lines.children())
            .filter(|node| node.has_tag_name("line"))
        {
            let number = line_number(entry.attribute("number"))?;
            let hits = count(entry.attribute("hits"))?;
            max(lines, number, hits);
        }
    }
    let files = files
        .into_iter()
        .map(|(path, lines)| File { path, lines })
        .collect();
    Ok(Parsed { files, roots })
}

#[derive(Deserialize)]
struct IstanbulFile {
    path: Option<String>,
    #[serde(rename = "statementMap")]
    statements: BTreeMap<String, Statement>,
    #[serde(rename = "s")]
    counts: BTreeMap<String, u64>,
}

#[derive(Deserialize)]
struct Statement {
    start: Start,
    #[serde(default)]
    skip: bool,
}

#[derive(Deserialize)]
struct Start {
    line: u32,
}

fn istanbul(input: &str) -> Result<Vec<File>, String> {
    let data: BTreeMap<String, IstanbulFile> = serde_json::from_str(input)
        .map_err(|error| format!("invalid Istanbul statement coverage: {error}"))?;
    data.into_iter()
        .map(|(key, data)| {
            let path = data.path.unwrap_or(key);
            let mut lines = Lines::new();
            for (id, hits) in data.counts {
                let statement = data.statements.get(&id).ok_or_else(|| {
                    format!("{path}: statement {id} has counts without a location")
                })?;
                if statement.start.line == 0 {
                    return Err(format!("{path}: Istanbul statement lines are one-based"));
                }
                if !statement.skip {
                    // Mutant (`mutant_coverage_sums_istanbul_statements`): add hits on a single line.
                    if cfg!(mutant = "mutant_coverage_sums_istanbul_statements") {
                        add(&mut lines, statement.start.line, hits);
                    } else {
                        max(&mut lines, statement.start.line, hits);
                    }
                }
            }
            Ok(File { path, lines })
        })
        .collect()
}

pub(crate) fn add(lines: &mut Lines, line: u32, hits: u64) {
    let count = lines.entry(line).or_default();
    *count = count.saturating_add(hits);
}

fn max(lines: &mut Lines, line: u32, hits: u64) {
    let count = lines.entry(line).or_default();
    *count = (*count).max(hits);
}

fn line_number(field: Option<&str>) -> Result<u32, String> {
    field
        .and_then(|line| line.trim().parse::<u32>().ok())
        .filter(|number| *number > 0)
        .ok_or_else(|| format!("expected a positive line number, got {field:?}"))
}

fn count(field: Option<&str>) -> Result<u64, String> {
    field
        .and_then(|hits| hits.trim().parse().ok())
        .ok_or_else(|| format!("expected a non-negative hit count, got {field:?}"))
}
