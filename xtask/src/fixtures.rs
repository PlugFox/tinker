//! `cargo xtask lint-fixtures` (#56, D-021): the fixtures and snapshots are synthetic. The shape
//! follows PlugFox/bosun's `xtask/src/fixtures.rs` (MIT OR Apache-2.0, by the same author); the
//! rules are tinker's.
//!
//! The repository is public (AGENTS.md), so nothing taken from a real project, machine or person
//! may land in a fixture. Every file below a directory named `fixtures` or `snapshots` under
//! `crates/` -- or below each directory given on the command line -- is checked:
//!
//! - its size is at most [`MAX_BYTES`]: corpora are downloaded by checksum, never committed;
//! - a file that is not UTF-8 or contains a NUL byte is a binary of a listed kind
//!   ([`BINARY_EXTENSIONS`]);
//! - a text file holds no home directory but a synthetic one ([`SYNTHETIC_USERS`]: write
//!   `/home/user`, `/Users/user` or `C:\Users\user`), no e-mail address outside the reserved
//!   example domains (`example.com`, `example.org`, `example.net`, `*.example`), and nothing
//!   shaped like a token or a private key ([`TOKENS`]).

use std::path::{Path, PathBuf};
use std::sync::LazyLock;

use regex::Regex;

/// The largest fixture, in bytes.
const MAX_BYTES: u64 = 256 * 1024;

/// The kinds of binary file a fixture may be, by extension; one joins with the first fixture
/// that needs it.
const BINARY_EXTENSIONS: &[&str] = &[
    "basis", "bin", "bmp", "gif", "glb", "ico", "jpeg", "jpg", "ktx2", "otf", "png", "spv", "ttf",
    "webp", "woff2",
];

/// The user names a home directory in a fixture may have: the synthetic user, and the accounts
/// of GitHub's runners, which appear in reports written on CI.
const SYNTHETIC_USERS: &[&str] = &["user", "runner", "runneradmin"];

/// Image extensions for assets named with a density suffix, such as `icon@2x.png`.
const IMAGE_EXTENSIONS: &[&str] = &["avif", "bmp", "gif", "ico", "jpeg", "jpg", "png", "webp"];

fn re(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a valid pattern")
}

/// A home directory on Linux or macOS and its user's name: `/home/<user>` or `/Users/<user>`
/// at the start of an absolute path, so `assets/home/icon.png` is no home.
static UNIX_HOME: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?:^|[\s"'=:(\[,/])/(?i:home|users)/([^/\\\s"'<>:;,)]+)"#));

/// A home directory on Windows and its user's name: `C:\Users\<user>`, any drive, either slash.
static WINDOWS_HOME: LazyLock<Regex> =
    LazyLock::new(|| re(r#"(?i)\b[a-z]:[\\/]+users[\\/]+([^/\\\s"'<>:;,)]+)"#));

/// An e-mail address: the local part and the domain.
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| re(r"([A-Za-z0-9._%+-]+)@([A-Za-z0-9-]+(?:\.[A-Za-z0-9-]+)+)"));

static IMAGE_DENSITY: LazyLock<Regex> = LazyLock::new(|| re(r"^[0-9]+(?:\.[0-9]+)?x$"));

/// The repository part of `git@host:owner/repo.git` or `git@host:repo.git`.
static SCP_REPOSITORY: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^:(?:(?:[A-Za-z0-9._~-]*/)+[A-Za-z0-9._~-]+|[A-Za-z0-9._~-]+\.git)(?:$|[\s"'<>;,)])"#)
});

/// The optional port and repository path of `ssh://git@host[:port]/owner/repo`.
static SSH_REPOSITORY: LazyLock<Regex> = LazyLock::new(|| {
    re(r#"^(?::[0-9]+)?/(?:[A-Za-z0-9._~-]+/)*[A-Za-z0-9._~-]+(?:$|[\s"'<>;,)])"#)
});

/// Shapes of credentials: the tokens of code hosts, chat and cloud services and model APIs, and
/// private keys.
static TOKENS: LazyLock<Vec<(&'static str, Regex)>> = LazyLock::new(|| {
    [
        ("a GitHub token", r"\bgh[pousr]_[A-Za-z0-9]{36}\b"),
        ("a GitHub token", r"\bgithub_pat_[A-Za-z0-9_]{22,}"),
        ("a GitLab token", r"\bglpat-[A-Za-z0-9_-]{20,}"),
        ("a Slack token", r"\bxox[abprs]-[A-Za-z0-9-]{10,}"),
        ("an AWS key", r"\bAKIA[0-9A-Z]{16}\b"),
        ("a Google API key", r"\bAIza[0-9A-Za-z_-]{35}\b"),
        ("an API key", r"\bsk-(?:ant-)?[A-Za-z0-9_-]{20,}"),
        ("a private key", r"-----BEGIN [A-Z ]*PRIVATE KEY-----"),
    ]
    .into_iter()
    .map(|(what, pattern)| (what, re(pattern)))
    .collect()
});

/// What is wrong in one line of a text fixture, if anything.
fn scan_line(line: &str) -> Vec<String> {
    let mut found = Vec::new();
    // A Windows path written as a URL (`file:///c:/Users/...`) matches both patterns: one
    // finding per user.
    let users: std::collections::BTreeSet<&str> = UNIX_HOME
        .captures_iter(line)
        .chain(WINDOWS_HOME.captures_iter(line))
        .filter_map(|capture| capture.get(1).map(|user| user.as_str()))
        .collect();
    for user in users {
        // Mutant (`mutant_xtask_fixture_home_allowed`): every home directory passes.
        if !SYNTHETIC_USERS.contains(&user) && !cfg!(mutant = "mutant_xtask_fixture_home_allowed") {
            found.push(format!(
                "the home directory of {user:?}: write /home/user, /Users/user or C:\\Users\\user"
            ));
        }
    }
    for capture in EMAIL.captures_iter(line) {
        let address = capture.get(0).expect("the entire match");
        let (local, domain) = (&capture[1], capture[2].to_ascii_lowercase());
        let reserved = ["example.com", "example.org", "example.net"].contains(&domain.as_str())
            || domain.ends_with(".example.com")
            || domain.ends_with(".example.org")
            || domain.ends_with(".example.net")
            || domain.ends_with(".example");
        let asset = domain.rsplit_once('.').is_some_and(|(density, extension)| {
            IMAGE_DENSITY.is_match(density) && IMAGE_EXTENSIONS.contains(&extension)
        });
        let before = &line[..address.start()];
        let after = &line[address.end()..];
        let git_remote = local == "git"
            && (SCP_REPOSITORY.is_match(after)
                || (before.ends_with("ssh://") && SSH_REPOSITORY.is_match(after)));
        // Mutant (`mutant_xtask_fixture_email_allowed`): every address passes.
        if !reserved
            && !asset
            && !git_remote
            && !cfg!(mutant = "mutant_xtask_fixture_email_allowed")
        {
            found.push(format!(
                "the e-mail address {local}@{domain}: use a reserved domain, example.com"
            ));
        }
    }
    for (what, pattern) in TOKENS.iter() {
        // Mutant (`mutant_xtask_fixture_token_allowed`): no token is found.
        if pattern.is_match(line) && !cfg!(mutant = "mutant_xtask_fixture_token_allowed") {
            found.push((*what).to_owned());
        }
    }
    found
}

/// What is wrong with one fixture file, given its path (for the extension) and its bytes.
fn check_file(path: &Path, bytes: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    // Mutant (`mutant_xtask_fixture_size_unchecked`): any size passes.
    if bytes.len() as u64 > MAX_BYTES && !cfg!(mutant = "mutant_xtask_fixture_size_unchecked") {
        found.push(format!(
            "{} bytes, over the limit of {MAX_BYTES}: a corpus is downloaded, never committed",
            bytes.len()
        ));
    }
    if let Ok(text) = std::str::from_utf8(bytes)
        && !bytes.contains(&0)
    {
        for (number, line) in text.lines().enumerate() {
            for problem in scan_line(line) {
                found.push(format!("line {}: {problem}", number + 1));
            }
        }
    } else {
        let extension = path
            .extension()
            .and_then(|e| e.to_str())
            .map_or_else(String::new, str::to_ascii_lowercase);
        // Mutant (`mutant_xtask_fixture_binary_unchecked`): any binary passes.
        if !BINARY_EXTENSIONS.contains(&extension.as_str())
            && !cfg!(mutant = "mutant_xtask_fixture_binary_unchecked")
        {
            found.push(format!(
                "a binary file of an unlisted kind ({extension:?}): list it in \
                 BINARY_EXTENSIONS of xtask/src/fixtures.rs, with the fixture that needs it"
            ));
        }
    }
    found
}

/// Every file below `dir`, sorted, `target` directories skipped.
fn files_below(dir: &Path, out: &mut Vec<PathBuf>) -> Result<(), String> {
    let entries =
        std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut paths: Vec<PathBuf> = entries.flatten().map(|e| e.path()).collect();
    paths.sort();
    for path in paths {
        if path.is_dir() {
            if path.file_name().is_some_and(|n| n != "target") {
                files_below(&path, out)?;
            }
        } else {
            out.push(path);
        }
    }
    Ok(())
}

/// The directories named `fixtures` or `snapshots` below `dir`, sorted, `target` skipped.
fn fixture_dirs(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir())
        .collect();
    paths.sort();
    for path in paths {
        match path.file_name().and_then(|n| n.to_str()) {
            Some("target") => {}
            Some("fixtures" | "snapshots") => out.push(path),
            _ => fixture_dirs(&path, out),
        }
    }
}

/// Every problem in the fixture directories `dirs`, one line each, as `path: problem`.
fn lint(dirs: &[PathBuf]) -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    for dir in dirs {
        let mut files = Vec::new();
        files_below(dir, &mut files)?;
        for file in files {
            let bytes =
                std::fs::read(&file).map_err(|e| format!("cannot read {}: {e}", file.display()))?;
            for problem in check_file(&file, &bytes) {
                found.push(format!("{}: {problem}", file.display()));
            }
        }
    }
    Ok(found)
}

pub(crate) fn run(args: &[String]) -> Result<(), String> {
    let dirs: Vec<PathBuf> = if args.is_empty() {
        let mut dirs = Vec::new();
        fixture_dirs(&crate::workspace_root().join("crates"), &mut dirs);
        dirs
    } else {
        args.iter().map(PathBuf::from).collect()
    };
    let found = lint(&dirs)?;
    if found.is_empty() {
        println!("fixtures are synthetic ({} directories)", dirs.len());
        return Ok(());
    }
    for line in &found {
        eprintln!("  {line}");
    }
    Err(format!("{} problem(s) in fixtures", found.len()))
}

#[cfg(test)]
mod tests {
    use super::{MAX_BYTES, check_file, fixture_dirs, lint, scan_line};
    use std::path::{Path, PathBuf};

    fn text(line: &str) -> Vec<String> {
        check_file(Path::new("case/input.txt"), line.as_bytes())
    }

    #[test]
    fn a_home_directory_in_a_fixture_is_refused() {
        // Any user but the synthetic ones.
        let name = "someone";
        for line in [
            format!("SF:/Users/{name}/project/lib/main.dart"),
            format!("path: /home/{name}/src/app.rs"),
            format!("C:\\Users\\{name}\\AppData\\icon.png"),
            format!("file:///c:/Users/{name}/repo/a.svg"),
        ] {
            let found = text(&line);
            assert_eq!(found.len(), 1, "{line}: {found:?}");
            assert!(found[0].contains("home directory"), "{found:?}");
        }
    }

    #[test]
    fn the_synthetic_user_and_the_ci_runners_are_allowed() {
        for line in [
            "SF:/home/user/project/lib/main.dart",
            "/Users/user/Library/a.png",
            "C:\\Users\\user\\repo\\a.svg",
            "SF:/home/runner/work/app/app/lib/main.dart",
            "C:\\Users\\runneradmin\\a.dart",
            "relative/path/home/icon.png",
        ] {
            assert_eq!(text(line), Vec::<String>::new(), "{line}");
        }
    }

    #[test]
    fn an_e_mail_address_outside_the_example_domains_is_refused() {
        for address in [
            ["someone", "@", "gmail.com"].concat(),
            ["git", "@", "service.test"].concat(),
            ["someone", "@", "fixture-policy.rs"].concat(),
            ["someone", "@", "assets.png"].concat(),
        ] {
            let found = text(&format!("author: {address}"));
            assert_eq!(found.len(), 1, "{found:?}");
            assert!(found[0].contains("e-mail"), "{found:?}");
        }
        for line in [
            "author: someone@example.com",
            "author: a.b@mail.example.org",
            "author: a@build.example",
            "remote: git@github.com:owner/repo.git",
            "remote: ssh://git@github.com:22/owner/repo",
            "assets/icon@2x.png and icon@3.0x.webp",
        ] {
            assert_eq!(text(line), Vec::<String>::new(), "{line}");
        }
    }

    #[test]
    fn a_token_or_a_private_key_is_refused() {
        // Built at run time, so this file holds no token-shaped literal.
        let github = ["gh", "p_", &"a1".repeat(18)].concat();
        let key = ["-----BEGIN ", "RSA PRIVATE", " KEY-----"].concat();
        assert_eq!(scan_line(&format!("token: {github}")).len(), 1);
        assert_eq!(scan_line(&key).len(), 1);
        assert_eq!(
            scan_line("token: ${{ secrets.GITHUB_TOKEN }}"),
            Vec::<String>::new()
        );
    }

    #[test]
    fn a_fixture_over_the_size_limit_is_refused() {
        let at_limit = vec![b'a'; usize::try_from(MAX_BYTES).unwrap()];
        assert_eq!(
            check_file(Path::new("big.txt"), &at_limit),
            Vec::<String>::new()
        );
        let over = vec![b'a'; usize::try_from(MAX_BYTES).unwrap() + 1];
        let found = check_file(Path::new("big.txt"), &over);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("over the limit"), "{found:?}");
    }

    #[test]
    fn a_binary_of_an_unlisted_kind_is_refused() {
        let binary = [0u8, 159, 146, 150, 0xff];
        assert_eq!(
            check_file(Path::new("a.png"), &binary),
            Vec::<String>::new()
        );
        assert_eq!(
            check_file(Path::new("a.PNG"), &binary),
            Vec::<String>::new()
        );
        let found = check_file(Path::new("a.exe"), &binary);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("unlisted"), "{found:?}");
        // An SVG is text: one that is not UTF-8 is refused too.
        assert_eq!(check_file(Path::new("a.svg"), &binary).len(), 1);
        // Binary content can be valid UTF-8, including ASCII with embedded NULs.
        let ascii_binary = b"MZ\0\x01";
        let found = check_file(Path::new("a.exe"), ascii_binary);
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("unlisted"), "{found:?}");
        assert_eq!(
            check_file(Path::new("a.bin"), ascii_binary),
            Vec::<String>::new()
        );
    }

    #[test]
    fn only_fixture_and_snapshot_directories_are_scanned() {
        let root = tempfile::tempdir().unwrap();
        let write = |rel: &str, content: &str| {
            let path = root.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        let name = "someone";
        write("a/tests/fixtures/case/in.txt", &format!("/home/{name}/x"));
        write("a/src/snapshots/s.snap", "fine");
        write(
            "a/src/lib.rs",
            &format!("// /home/{name}/x is not a fixture"),
        );
        write("a/target/fixtures/x.txt", &format!("/home/{name}/x"));

        let mut dirs = Vec::new();
        fixture_dirs(root.path(), &mut dirs);
        let relative: Vec<PathBuf> = dirs
            .iter()
            .map(|d| d.strip_prefix(root.path()).unwrap().to_path_buf())
            .collect();
        assert_eq!(
            relative,
            [
                PathBuf::from("a").join("src").join("snapshots"),
                PathBuf::from("a").join("tests").join("fixtures"),
            ]
        );
        let found = lint(&dirs).unwrap();
        assert_eq!(found.len(), 1, "{found:?}");
        assert!(found[0].contains("in.txt"), "{found:?}");
    }
}
