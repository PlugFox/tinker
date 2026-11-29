//! Prepare inline proposals for lines on the checked-out pull request head.

use std::borrow::Cow;
use std::env;
use std::fs;
use std::io::ErrorKind;
use std::ops::RangeInclusive;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;
use serde_json::{Value, json};
use similar::{DiffTag, TextDiff};
use tinker_core::Error;
use tinker_core::changes::Preview;

use crate::{io_error, path_var, text, write_json};

const MAX_COMMENTS: usize = 20;
const MAX_REPLACEMENT: usize = 8 * 1024;

#[derive(Debug)]
pub(crate) struct Pull {
    repository: String,
    number: u64,
    base: String,
    head: String,
}

#[derive(Deserialize)]
struct Event {
    number: u64,
    pull_request: PullRequest,
}

#[derive(Deserialize)]
struct PullRequest {
    base: Reference,
    head: Reference,
}

#[derive(Deserialize)]
struct Reference {
    sha: String,
    repo: Option<Repository>,
}

#[derive(Deserialize)]
struct Repository {
    full_name: String,
}

impl Pull {
    pub(crate) fn read() -> Result<Option<Self>, Error> {
        if env::var("GITHUB_EVENT_NAME").as_deref() != Ok("pull_request")
            || env::var("GITHUB_SERVER_URL").as_deref() != Ok("https://github.com")
        {
            return Ok(None);
        }
        let repository = env::var("GITHUB_REPOSITORY").unwrap_or_default();
        if !repository
            .split_once('/')
            .is_some_and(|(owner, name)| valid_name(owner) && valid_name(name))
        {
            return Err(Error::Usage("invalid GitHub repository name".into()));
        }
        let event = fs::read(path_var("GITHUB_EVENT_PATH")?).map_err(io_error)?;
        let event: Event = serde_json::from_slice(&event)
            .map_err(|_| Error::Usage("could not read the GitHub pull request event".into()))?;
        let PullRequest { base, head } = event.pull_request;
        if event.number == 0 || !valid_sha(&base.sha) || !valid_sha(&head.sha) {
            return Err(Error::Usage("invalid pull request number or commit".into()));
        }
        let same_repository = |reference: &Reference| {
            reference
                .repo
                .as_ref()
                .is_some_and(|repo| repo.full_name.eq_ignore_ascii_case(&repository))
        };
        if !same_repository(&base) || !same_repository(&head) {
            return Ok(None);
        }
        Ok(Some(Self {
            repository,
            number: event.number,
            base: base.sha,
            head: head.sha,
        }))
    }
}

fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && !matches!(name, "." | "..")
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"_.-".contains(&byte))
}

fn valid_sha(sha: &str) -> bool {
    sha.len() == 40 && sha.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub(crate) fn stage(
    workspace: &Path,
    directory: &Path,
    pull: &Pull,
    previews: &[Preview],
) -> Result<Option<PathBuf>, Error> {
    if !is_head(workspace, &pull.head) {
        return Ok(None);
    }
    let mut comments = Vec::new();
    for preview in previews {
        let (Some(old), Some(new)) = (
            preview.before.as_deref().and_then(text),
            text(&preview.after),
        ) else {
            continue;
        };
        // The review applies against the committed head, even if an earlier step changed a file.
        let object = format!("{}:{}", pull.head, preview.path);
        let old = normalize_lines(old);
        let head = git(workspace, &["show", &object]);
        if head
            .as_deref()
            .and_then(text)
            .map(normalize_lines)
            .as_deref()
            != Some(old.as_ref())
        {
            continue;
        }
        let revisions = format!("{}...{}", pull.base, pull.head);
        let Some(diff) = git(
            workspace,
            &[
                "--literal-pathspecs",
                "diff",
                "--no-ext-diff",
                "--no-textconv",
                "--no-color",
                "--unified=3",
                &revisions,
                "--",
                &preview.path,
            ],
        ) else {
            continue;
        };
        let hunks = ranges(&String::from_utf8_lossy(&diff));
        comments.extend(suggestions(
            &preview.path,
            &old,
            &normalize_lines(new),
            &hunks,
            MAX_COMMENTS - comments.len(),
        ));
        if comments.len() == MAX_COMMENTS {
            break;
        }
    }
    if comments.is_empty() {
        return Ok(None);
    }
    write_json(
        directory,
        "review.json",
        &json!({
            "body": "Suggested changes from tinker.",
            "event": "COMMENT",
            "commit_id": pull.head,
            "comments": comments,
        }),
    )
    .map(Some)
}

pub(crate) fn publish(workspace: &Path, directory: &Path) -> Result<(), Error> {
    let pull = Pull::read()?
        .filter(|pull| is_head(workspace, &pull.head))
        .ok_or_else(|| {
            Error::Usage(
                "review suggestions require a same-repository pull request head checkout".into(),
            )
        })?;
    if env::var_os("GH_TOKEN").is_none_or(|token| token.is_empty()) {
        return Err(Error::Usage(
            "review suggestions require a GitHub token with pull requests write access".into(),
        ));
    }
    let file = fs::File::open(directory.join("review.json")).map_err(io_error)?;
    let endpoint = format!("repos/{}/pulls/{}/reviews", pull.repository, pull.number);
    let output = Command::new("gh")
        .args([
            "api",
            "--hostname",
            "github.com",
            "--method",
            "POST",
            &endpoint,
            "--input",
            "-",
        ])
        .stdin(file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                Error::MissingProgram {
                    program: "gh".into(),
                    hint: "Install GitHub CLI on the runner to publish review suggestions".into(),
                }
            } else {
                io_error(error)
            }
        })?;
    if output.success() {
        Ok(())
    } else {
        Err(Error::Failed(
            "GitHub rejected the review suggestions".into(),
        ))
    }
}

fn is_head(workspace: &Path, head: &str) -> bool {
    git(workspace, &["rev-parse", "HEAD"])
        .and_then(|bytes| String::from_utf8(bytes).ok())
        .is_some_and(|value| value.trim() == head)
}

fn normalize_lines(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

fn git(workspace: &Path, args: &[&str]) -> Option<Vec<u8>> {
    let output = Command::new("git")
        .arg("-C")
        .arg(workspace)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null())
        .output()
        .ok()?;
    output.status.success().then_some(output.stdout)
}

fn ranges(diff: &str) -> Vec<RangeInclusive<usize>> {
    diff.lines()
        .filter_map(|line| line.strip_prefix("@@ "))
        .filter_map(|line| line.split_ascii_whitespace().nth(1))
        .filter_map(|range| range.strip_prefix('+'))
        .filter_map(|right| {
            let (start, count) = right.split_once(',').unwrap_or((right, "1"));
            let first = start.parse().ok()?;
            let count: usize = count.parse().ok()?;
            Some(first..=count.checked_sub(1)?.checked_add(first)?)
        })
        .collect()
}

fn suggestions(
    path: &str,
    old: &str,
    new: &str,
    ranges: &[RangeInclusive<usize>],
    limit: usize,
) -> Vec<Value> {
    let diff = TextDiff::from_lines(old, new);
    let old_lines = diff.old_slices();
    let new_lines = diff.new_slices();
    let mut last_line = 0;
    let mut comments = Vec::new();
    for change in diff
        .ops()
        .iter()
        .filter(|change| change.tag() != DiffTag::Equal)
    {
        if comments.len() == limit {
            break;
        }
        let range = change.old_range();
        let mut first = range.start + 1;
        let mut last = range.end;
        let Some(lines) = new_lines.get(change.new_range()) else {
            continue;
        };
        let mut replacement = lines.concat();
        if range.is_empty() {
            if first > 1 {
                first -= 1;
                let Some(anchor) = old_lines.get(first - 1) else {
                    continue;
                };
                replacement.insert_str(0, anchor);
            } else if let Some(anchor) = old_lines.first() {
                last = 1;
                replacement.push_str(anchor);
            } else {
                continue;
            }
        }
        if first <= last_line || replacement.len() > MAX_REPLACEMENT {
            continue;
        }
        // Mutant (`mutant_action_review_unanchored`): propose changes outside the PR diff.
        if !cfg!(mutant = "mutant_action_review_unanchored")
            && !ranges
                .iter()
                .any(|range| range.contains(&first) && range.contains(&last))
        {
            continue;
        }
        let body = suggestion_body(&replacement);
        let mut comment = json!({"path": path, "line": last, "side": "RIGHT", "body": body});
        if first != last {
            comment["start_line"] = json!(first);
            comment["start_side"] = json!("RIGHT");
        }
        comments.push(comment);
        last_line = last;
    }
    comments
}

fn suggestion_body(replacement: &str) -> String {
    let mut run = 0;
    let mut longest = 2;
    for char in replacement.chars() {
        run = if char == '`' { run + 1 } else { 0 };
        longest = longest.max(run);
    }
    let fence = "`".repeat(longest + 1);
    let mut body = format!("{fence}suggestion\n{replacement}");
    if !body.ends_with('\n') {
        body.push('\n');
    }
    body.push_str(&fence);
    body
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::{Pull, git, ranges, stage, suggestions};
    use tinker_core::changes::Preview;

    #[test]
    fn review_only_suggests_lines_on_the_pull_request_diff() {
        let hunks = ranges("@@ -2,2 +2,2 @@\n next");
        let comments = suggestions(
            "input.txt",
            "A\nB\nC\nD\n",
            "out of diff\n``` replacement\nC\nD\n",
            &hunks,
            20,
        );
        assert!(comments.is_empty(), "{comments:?}");
        let comments = suggestions(
            "input.txt",
            "A\nB\nC\nD\n",
            "A\n``` replacement\nC\nD\n",
            &hunks,
            20,
        );
        assert_eq!(comments.len(), 1);
        assert_eq!(comments[0]["line"], 2);
        assert_eq!(comments[0]["body"], "````suggestion\n``` replacement\n````");
    }

    #[test]
    fn review_is_staged_from_the_checked_out_diff() {
        let workspace = tempfile::tempdir().unwrap();
        let directory = tempfile::tempdir().unwrap();
        let root = workspace.path();
        git(root, &["init", "-q"]).unwrap();
        let path = "source.txt";
        let update = |content| {
            fs::write(root.join(path), content).unwrap();
            git(root, &["-c", "core.autocrlf=false", "add", "--", path]).unwrap();
            git(
                root,
                &[
                    "-c",
                    "user.email=example@example.invalid",
                    "-c",
                    "user.name=Example",
                    "-c",
                    "commit.gpgsign=false",
                    "commit",
                    "-qm",
                    "Synthetic fixture",
                ],
            )
            .unwrap();
            String::from_utf8(git(root, &["rev-parse", "HEAD"]).unwrap())
                .unwrap()
                .trim()
                .into()
        };
        let pull = Pull {
            repository: "example/repository".into(),
            number: 1,
            base: update("old\nlast\n"),
            head: update("middle\nlast\n"),
        };
        let preview = |before: &str| Preview {
            path: path.into(),
            before: Some(before.as_bytes().to_vec()),
            after: b"new\r\nlast\r\n".to_vec(),
        };
        let ignored = stage(root, directory.path(), &pull, &[preview("old\nlast\n")]).unwrap();
        assert!(ignored.is_none());
        let report = stage(
            root,
            directory.path(),
            &pull,
            &[preview("middle\r\nlast\r\n")],
        )
        .unwrap()
        .unwrap();
        let data: serde_json::Value =
            serde_json::from_reader(fs::File::open(report).unwrap()).unwrap();
        assert_eq!(data["commit_id"], pull.head);
        assert_eq!(data["comments"][0]["path"], path);
        assert_eq!(data["comments"][0]["line"], 1);
        assert_eq!(data["comments"][0]["body"], "```suggestion\nnew\n```");
    }
}
