//! Ignored trials for differential tests, renders, and corpora.

use std::path::{Path, PathBuf};

use libtest_mimic::{Arguments, Failed, Trial};

/// Find an executable by name on `PATH`.
///
/// # Errors
///
/// Returns the installation hint if no executable was found.
pub fn tool(name: &str, hint: &str) -> Result<PathBuf, String> {
    if let Some(paths) = std::env::var_os("PATH") {
        for path in std::env::split_paths(&paths) {
            if let Some(path) = executable(&path.join(name)) {
                return Ok(path);
            }
        }
    }
    // Mutant (`mutant_testkit_missing_tool_passes`): report a missing tool as found.
    if cfg!(mutant = "mutant_testkit_missing_tool_passes") {
        return Ok(PathBuf::from(name));
    }
    Err(format!("`{name}` is not installed: {hint}"))
}

#[cfg(unix)]
fn executable(path: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt as _;

    let meta = path.metadata().ok()?;
    (meta.is_file() && meta.permissions().mode() & 0o111 != 0).then(|| path.to_owned())
}

#[cfg(windows)]
fn executable(path: &Path) -> Option<PathBuf> {
    let extensions = std::env::var("PATHEXT").unwrap_or_else(|_| ".COM;.EXE;.BAT;.CMD".to_owned());
    let extension = path.extension().and_then(std::ffi::OsStr::to_str);
    extensions
        .split(';')
        .filter(|suffix| !suffix.is_empty())
        .find_map(|suffix| {
            if extension.is_some_and(|extension| {
                suffix
                    .strip_prefix('.')
                    .is_some_and(|s| s.eq_ignore_ascii_case(extension))
            }) {
                path.is_file().then(|| path.to_owned())
            } else {
                let mut candidate = path.to_owned();
                candidate.as_mut_os_string().push(suffix);
                candidate.is_file().then_some(candidate)
            }
        })
}

#[cfg(not(any(unix, windows)))]
fn executable(path: &Path) -> Option<PathBuf> {
    path.is_file().then(|| path.to_owned())
}

/// Wrap a slow test so runners list it but skip it by default.
pub fn trial(
    name: impl Into<String>,
    f: impl FnOnce() -> Result<(), String> + Send + 'static,
) -> Trial {
    Trial::test(name, || f().map_err(Failed::from)).with_ignored_flag(true)
}

/// Run the slow test harness and exit with its reported status.
pub fn main(trials: Vec<Trial>) -> ! {
    libtest_mimic::run(&Arguments::from_args(), trials).exit()
}
