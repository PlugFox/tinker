//! Proposed file changes, previewed or applied by a frontend.

mod preview;

pub use preview::Preview;

use std::fs;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use schemars::JsonSchema;
use serde::{Serialize, Serializer};
use similar::TextDiff;
use tempfile::NamedTempFile;

use crate::ctx::{display_path, has_path_prefix};
use crate::{Access, Ctx, Error};

#[derive(Debug, Default, JsonSchema, Serialize)]
#[serde(transparent)]
pub struct Changes(pub Vec<Change>);

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, JsonSchema, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Change {
    Create {
        #[serde(serialize_with = "serialize_path")]
        #[schemars(with = "String")]
        path: PathBuf,
        #[serde(serialize_with = "serialize_bytes")]
        #[schemars(with = "Content<'_>")]
        bytes: Vec<u8>,
    },
    Replace {
        #[serde(serialize_with = "serialize_path")]
        #[schemars(with = "String")]
        path: PathBuf,
        #[serde(serialize_with = "serialize_bytes")]
        #[schemars(with = "Content<'_>")]
        bytes: Vec<u8>,
    },
    /// A replacement computed from particular original contents.
    ReplaceIfUnchanged {
        #[serde(serialize_with = "serialize_path")]
        #[schemars(with = "String")]
        path: PathBuf,
        #[serde(skip)]
        #[schemars(skip)]
        expected: std::sync::Arc<[u8]>,
        #[serde(serialize_with = "serialize_bytes")]
        #[schemars(with = "Content<'_>")]
        bytes: Vec<u8>,
    },
    Edit {
        #[serde(serialize_with = "serialize_path")]
        #[schemars(with = "String")]
        path: PathBuf,
        edits: Vec<TextEdit>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, JsonSchema, Serialize)]
pub struct TextEdit {
    pub start: usize,
    pub end: usize,
    pub text: String,
}

#[derive(Debug, JsonSchema, Serialize)]
pub struct Applied {
    pub paths: Vec<String>,
}

#[derive(JsonSchema, Serialize)]
#[serde(untagged)]
enum Content<'a> {
    Text(&'a str),
    Binary { size: usize },
}

impl Change {
    pub(crate) fn path(&self) -> &Path {
        match self {
            Self::Create { path, .. }
            | Self::Replace { path, .. }
            | Self::ReplaceIfUnchanged { path, .. }
            | Self::Edit { path, .. } => path,
        }
    }
}

impl Changes {
    /// Render the unified diff for these changes, with a size summary for binary files.
    ///
    /// # Errors
    ///
    /// Returns an error if a change cannot be prepared or the preview cannot be written.
    pub fn render_diff(&self, ctx: &Ctx, out: &mut dyn Write) -> Result<(), Error> {
        for change in prepare(self, ctx)? {
            let path = ctx.relative(&change.target);
            let old = change.previous.as_deref().unwrap_or_default();
            if old == change.bytes && change.previous.is_some() {
                continue;
            }
            if let (Some(old), Some(new)) = (text(old), text(&change.bytes)) {
                let source = if change.previous.is_some() {
                    format!("a/{path}")
                } else {
                    "/dev/null".into()
                };
                let destination = format!("b/{path}");
                TextDiff::from_lines(old, new)
                    .unified_diff()
                    .header(&source, &destination)
                    .to_writer(&mut *out)
                    .map_err(|error| failure(&change.target, "write diff", &error))?;
                if change.previous.is_none() && new.is_empty() {
                    writeln!(out, "create {path} (0 bytes)")
                        .map_err(|error| failure(&change.target, "write preview", &error))?;
                }
            } else {
                let result = if let Some(previous) = change.previous {
                    writeln!(
                        out,
                        "replace {path} ({} -> {} bytes)",
                        previous.len(),
                        change.bytes.len()
                    )
                } else {
                    writeln!(out, "create {path} ({} bytes)", change.bytes.len())
                };
                result.map_err(|error| failure(&change.target, "write preview", &error))?;
            }
        }
        Ok(())
    }
}

/// Validate the entire set of changes, then write each changed file atomically.
///
/// # Errors
///
/// Returns an error if a change is refused or the filesystem operation fails.
pub fn apply(changes: &Changes, ctx: &Ctx) -> Result<Applied, Error> {
    let mut applied = Applied { paths: Vec::new() };
    // Mutant (`mutant_changes_partial_apply`): prepare and write one change at a time.
    if cfg!(mutant = "mutant_changes_partial_apply") {
        for change in &changes.0 {
            let prepared = prepare_change(change, ctx)?;
            write_files(vec![prepared], ctx, &mut applied)?;
        }
    } else {
        write_files(prepare(changes, ctx)?, ctx, &mut applied)?;
    }
    Ok(applied)
}

struct Prepared {
    source: PathBuf,
    target: PathBuf,
    previous: Option<Vec<u8>>,
    permissions: Option<fs::Permissions>,
    bytes: Vec<u8>,
}

fn prepare(changes: &Changes, ctx: &Ctx) -> Result<Vec<Prepared>, Error> {
    let mut prepared: Vec<Prepared> = Vec::with_capacity(changes.0.len());
    for change in &changes.0 {
        let next = prepare_change(change, ctx)?;
        if let Some(other) = prepared.iter().find(|other| {
            has_path_prefix(&next.target, &other.target)
                || has_path_prefix(&other.target, &next.target)
        }) {
            return Err(refused(
                change.path(),
                format!("conflicts with {}", other.source.display()),
            ));
        }
        prepared.push(next);
    }
    Ok(prepared)
}

fn prepare_change(change: &Change, ctx: &Ctx) -> Result<Prepared, Error> {
    let source = change.path();
    if source.is_absolute() {
        return Err(refused(
            source,
            "change paths must be relative to the workspace",
        ));
    }
    let target = ctx.resolve(source, Access::Write)?;
    let (previous, permissions, bytes) = match change {
        Change::Create { bytes, .. } => {
            match fs::symlink_metadata(&target) {
                Ok(_) => return Err(refused(source, "file already exists")),
                Err(error) if error.kind() == ErrorKind::NotFound => {}
                Err(error) => return Err(failure(source, "inspect destination", &error)),
            }
            (None, None, bytes.clone())
        }
        Change::Replace { .. } | Change::ReplaceIfUnchanged { .. } | Change::Edit { .. } => {
            let metadata = fs::metadata(&target)
                .map_err(|error| refused(source, format!("expected an existing file: {error}")))?;
            if !metadata.is_file() {
                return Err(refused(source, "expected a regular file"));
            }
            let previous =
                fs::read(&target).map_err(|error| failure(source, "read file", &error))?;
            let bytes = match change {
                Change::Replace { bytes, .. } => bytes.clone(),
                Change::ReplaceIfUnchanged {
                    expected, bytes, ..
                } => {
                    // Mutant (`mutant_fix_stale_plan_applied`): overwrite a newer file.
                    if !cfg!(mutant = "mutant_fix_stale_plan_applied") && previous != **expected {
                        return Err(refused(source, "file changed since planning the fix"));
                    }
                    bytes.clone()
                }
                Change::Edit { edits, .. } => edited(source, &previous, edits)?.into_bytes(),
                Change::Create { .. } => unreachable!(),
            };
            (Some(previous), Some(metadata.permissions()), bytes)
        }
    };
    Ok(Prepared {
        source: source.to_owned(),
        target,
        previous,
        permissions,
        bytes,
    })
}

pub(crate) fn edited(path: &Path, previous: &[u8], edits: &[TextEdit]) -> Result<String, Error> {
    let mut text = std::str::from_utf8(previous)
        .map_err(|error| refused(path, format!("text edits require UTF-8: {error}")))?
        .to_owned();
    let mut edits: Vec<_> = edits.iter().collect();
    edits.sort_unstable_by_key(|edit| (edit.start, edit.end));
    for edit in &edits {
        if edit.start > edit.end
            || !text.is_char_boundary(edit.start)
            || !text.is_char_boundary(edit.end)
        {
            return Err(refused(
                path,
                format!("invalid text edit range {}..{}", edit.start, edit.end),
            ));
        }
    }
    // Mutant (`mutant_changes_overlap_unchecked`): apply overlapping edits.
    if !cfg!(mutant = "mutant_changes_overlap_unchecked")
        && edits.windows(2).any(|pair| edits_overlap(pair[0], pair[1]))
    {
        return Err(refused(path, "text edits overlap"));
    }
    for edit in edits.into_iter().rev() {
        text.replace_range(edit.start..edit.end, &edit.text);
    }
    Ok(text)
}

pub(crate) fn edits_overlap(left: &TextEdit, right: &TextEdit) -> bool {
    let (first, second) = if (left.start, left.end) <= (right.start, right.end) {
        (left, right)
    } else {
        (right, left)
    };
    first.end > second.start || (first.start, first.end) == (second.start, second.end)
}

fn write_files(prepared: Vec<Prepared>, ctx: &Ctx, applied: &mut Applied) -> Result<(), Error> {
    let mut staged = Vec::new();
    for change in prepared {
        if change.previous.as_deref() == Some(change.bytes.as_slice()) {
            continue;
        }
        confirm_target(&change, ctx)?;
        let parent = change
            .target
            .parent()
            .expect("a file in the workspace has a parent");
        fs::create_dir_all(parent)
            .map_err(|error| failure(&change.source, "create output directory", &error))?;
        confirm_target(&change, ctx)?;
        let mut temporary = NamedTempFile::new_in(parent)
            .map_err(|error| failure(&change.source, "create temporary file", &error))?;
        temporary
            .write_all(&change.bytes)
            .map_err(|error| failure(&change.source, "write temporary file", &error))?;
        if let Some(permissions) = &change.permissions {
            temporary
                .as_file()
                .set_permissions(permissions.clone())
                .map_err(|error| failure(&change.source, "preserve file permissions", &error))?;
        }
        staged.push((change, temporary));
    }
    for (change, temporary) in staged {
        confirm_target(&change, ctx)?;
        let result = if let Some(previous) = &change.previous {
            let current = fs::read(&change.target)
                .map_err(|error| failure(&change.source, "recheck file", &error))?;
            if current != *previous {
                return Err(refused(
                    &change.source,
                    "file changed while preparing the write",
                ));
            }
            temporary.persist(&change.target)
        } else {
            temporary.persist_noclobber(&change.target)
        };
        result.map_err(|error| failure(&change.source, "persist file", &error.error))?;
        applied.paths.push(ctx.relative(&change.target));
    }
    Ok(())
}

fn confirm_target(change: &Prepared, ctx: &Ctx) -> Result<(), Error> {
    if ctx.resolve(&change.source, Access::Write)? != change.target {
        return Err(refused(
            &change.source,
            "destination changed while preparing the write",
        ));
    }
    Ok(())
}

pub(crate) fn text(bytes: &[u8]) -> Option<&str> {
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.contains('\0'))
}

fn serialize_path<S: Serializer>(path: &Path, serializer: S) -> Result<S::Ok, S::Error> {
    serializer.serialize_str(&display_path(path))
}

fn serialize_bytes<S: Serializer>(bytes: &[u8], serializer: S) -> Result<S::Ok, S::Error> {
    text(bytes)
        .map_or(Content::Binary { size: bytes.len() }, Content::Text)
        .serialize(serializer)
}

fn refused(path: &Path, reason: impl std::fmt::Display) -> Error {
    Error::Usage(format!("{}: {reason}", path.display()))
}

fn failure(path: &Path, operation: &str, error: &std::io::Error) -> Error {
    Error::Failed(format!(
        "{}: could not {operation}: {error}",
        path.display()
    ))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn nothing_is_written_when_one_change_is_refused() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let ctx = Ctx::new(&root, Vec::new()).unwrap();
        let changes = Changes(
            ["nested/first.txt", "second.txt", "../outside.txt"]
                .into_iter()
                .map(|path| Change::Create {
                    path: path.into(),
                    bytes: b"text".to_vec(),
                })
                .collect(),
        );
        assert!(
            matches!(apply(&changes, &ctx), Err(Error::Usage(message)) if message.contains("outside.txt"))
        );
        assert!(!root.join("nested").exists());
        assert!(!root.join("second.txt").exists());
        assert!(!temporary.path().join("outside.txt").exists());
    }

    #[test]
    fn overlapping_edits_are_refused() {
        let temporary = tempfile::tempdir().unwrap();
        let file = temporary.path().join("input.txt");
        fs::write(&file, "abcdef").unwrap();
        let ctx = Ctx::new(temporary.path(), Vec::new()).unwrap();
        let changes = Changes(vec![Change::Edit {
            path: "input.txt".into(),
            edits: vec![
                TextEdit {
                    start: 0,
                    end: 3,
                    text: "ABC".into(),
                },
                TextEdit {
                    start: 2,
                    end: 4,
                    text: "CD".into(),
                },
            ],
        }]);
        assert!(
            matches!(apply(&changes, &ctx), Err(Error::Usage(message)) if message.contains("edits overlap"))
        );
        assert_eq!(fs::read_to_string(&file).unwrap(), "abcdef");
    }

    #[test]
    fn edits_apply_from_the_end_and_twice_equals_once() {
        let temporary = tempfile::tempdir().unwrap();
        let file = temporary.path().join("input.txt");
        fs::write(&file, "raw text is stale").unwrap();
        let ctx = Ctx::new(temporary.path(), Vec::new()).unwrap();
        let fix = |input: &str| {
            let edits: Vec<_> = [("raw", "polished"), ("stale", "ready")]
                .into_iter()
                .filter_map(|(old, new)| {
                    let start = input.find(old)?;
                    Some(TextEdit {
                        start,
                        end: start + old.len(),
                        text: new.into(),
                    })
                })
                .collect();
            Changes(vec![Change::Edit {
                path: "input.txt".into(),
                edits,
            }])
        };
        let original = fs::read_to_string(&file).unwrap();
        assert_eq!(apply(&fix(&original), &ctx).unwrap().paths, ["input.txt"]);
        let once = fs::read_to_string(&file).unwrap();
        assert_eq!(once, "polished text is ready");
        assert_eq!(
            apply(&fix(&once), &ctx).unwrap().paths.as_slice(),
            [] as [String; 0]
        );
        assert_eq!(fs::read_to_string(file).unwrap(), once);
    }

    #[test]
    fn invalid_byte_ranges_are_refused_before_any_write() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path();
        fs::write(root.join("input.txt"), "aéz").unwrap();
        let ctx = Ctx::new(root, Vec::new()).unwrap();
        let changes = Changes(vec![
            Change::Create {
                path: "output.txt".into(),
                bytes: b"output".to_vec(),
            },
            Change::Edit {
                path: "input.txt".into(),
                edits: vec![TextEdit {
                    start: 1,
                    end: 2,
                    text: "e".into(),
                }],
            },
        ]);
        assert!(
            matches!(apply(&changes, &ctx), Err(Error::Usage(message)) if message.contains("invalid text edit range"))
        );
        assert!(!root.join("output.txt").exists());
        assert_eq!(fs::read_to_string(root.join("input.txt")).unwrap(), "aéz");
    }

    #[test]
    fn proposed_changes_serialize_text_and_binary_sizes() {
        let temporary = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(temporary.path(), Vec::new()).unwrap();
        let changes = Changes(vec![
            Change::Create {
                path: PathBuf::from("nested").join("text.txt"),
                bytes: b"text\n".to_vec(),
            },
            Change::Create {
                path: "data.bin".into(),
                bytes: vec![0, 1, 2],
            },
        ]);
        assert_eq!(
            serde_json::to_value(&changes).unwrap(),
            json!([
                {"kind": "create", "path": "nested/text.txt", "bytes": "text\n"},
                {"kind": "create", "path": "data.bin", "bytes": {"size": 3}},
            ])
        );
        let mut preview = Vec::new();
        changes.render_diff(&ctx, &mut preview).unwrap();
        let preview = String::from_utf8(preview).unwrap();
        assert!(preview.contains("+++ b/nested/text.txt\n"));
        assert!(preview.contains("create data.bin (3 bytes)\n"));
        assert!(!temporary.path().join("nested").exists());
        assert_eq!(
            apply(&changes, &ctx).unwrap().paths,
            ["nested/text.txt", "data.bin"]
        );
        assert_eq!(
            fs::read(temporary.path().join("data.bin")).unwrap(),
            [0, 1, 2]
        );
    }
}
