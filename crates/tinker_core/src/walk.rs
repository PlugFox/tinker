//! A sorted, ignore-aware walk of files in the workspace.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use ignore::{WalkBuilder, WalkState};

use crate::ctx::within_root;
use crate::{Access, Ctx, Error};

impl Ctx {
    /// Walk the requested paths, or the whole workspace if the list is empty.
    ///
    /// # Errors
    ///
    /// Returns an error if a requested path is outside the workspace, cannot be
    /// resolved, or the walk fails.
    pub fn walk(&self, paths: &[PathBuf], extensions: &[&str]) -> Result<Vec<PathBuf>, Error> {
        walk(self, paths, extensions, global_ignore().as_deref())
    }
}

fn walk(
    ctx: &Ctx,
    paths: &[PathBuf],
    extensions: &[&str],
    global_ignore: Option<&Path>,
) -> Result<Vec<PathBuf>, Error> {
    let root = ctx.canonical_root()?;
    let requested: Vec<_> = paths
        .iter()
        .map(|path| {
            let resolved = ctx.resolve(path, Access::Read)?;
            if !within_root(&resolved, &root) {
                return Err(Error::Usage(format!(
                    "{}: walk path is outside the workspace root",
                    path.display()
                )));
            }
            Ok(resolved)
        })
        .collect::<Result<_, _>>()?;
    let mut builder = WalkBuilder::new(&root);
    // Start at the root even for narrower requests so its ignore rules still apply.
    builder
        .current_dir(&root)
        .parents(false)
        .require_git(false)
        .hidden(false)
        .git_global(false)
        .follow_links(false)
        .filter_entry(move |entry| {
            // Mutant (`mutant_walk_tinker_dir_included`): descend into .tinker directories.
            if !cfg!(mutant = "mutant_walk_tinker_dir_included")
                && entry
                    .file_type()
                    .is_some_and(|file_type| file_type.is_dir())
                && entry.file_name() == ".tinker"
            {
                return false;
            }
            requested.is_empty()
                || requested
                    .iter()
                    .any(|path| entry.path().starts_with(path) || path.starts_with(entry.path()))
        });
    if let Some(ignore) = global_ignore {
        match fs::metadata(ignore) {
            Ok(_) => {
                if let Some(error) = builder.add_ignore(ignore) {
                    return Err(Error::Failed(format!("{}: {error}", ignore.display())));
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(Error::Failed(format!("{}: {error}", ignore.display()))),
        }
    }

    let results = Mutex::new((Vec::new(), None));
    builder.build_parallel().run(|| {
        let results = &results;
        let root = &root;
        Box::new(move |entry| {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    results.lock().unwrap().1 = Some(error);
                    return WalkState::Quit;
                }
            };
            if entry
                .file_type()
                .is_some_and(|file_type| file_type.is_file())
                && (extensions.is_empty()
                    || entry
                        .path()
                        .extension()
                        .is_some_and(|ext| extensions.iter().any(|candidate| ext == *candidate)))
            {
                let relative = entry
                    .path()
                    .strip_prefix(root)
                    .expect("walk entries are inside its root");
                results.lock().unwrap().0.push(relative.to_owned());
            }
            WalkState::Continue
        })
    });
    let (mut files, error) = results.into_inner().unwrap();
    if let Some(error) = error {
        return Err(Error::Failed(format!(
            "could not walk {}: {error}",
            root.display()
        )));
    }
    files.sort_unstable();
    Ok(files)
}

fn global_ignore() -> Option<PathBuf> {
    // Git's default excludes file without consulting any Git configuration.
    std::env::var_os("XDG_CONFIG_HOME")
        .filter(|path| !path.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".config")))
        .map(|config| config.join("git").join("ignore"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_walk_is_sorted_and_skips_ignored_files_and_the_tinker_directory() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("workspace");
        for directory in ["zeta", ".tinker/out", "alpha/.tinker/out", "selected"] {
            fs::create_dir_all(root.join(directory)).unwrap();
        }
        for (path, contents) in [
            ("zeta/z.svg", ""),
            ("selected/a.svg", ""),
            ("selected/ignored.svg", ""),
            ("selected/local.svg", ""),
            ("global.svg", ""),
            ("notes.txt", ""),
            (".tinker/out/a.svg", ""),
            ("alpha/.tinker/out/b.svg", ""),
            (".gitignore", "selected/ignored.svg\n"),
            (".ignore", "selected/local.svg\n"),
        ] {
            fs::write(root.join(path), contents).unwrap();
        }
        let global = temporary.path().join("global-ignore");
        fs::write(&global, "/global.svg\n").unwrap();
        let ctx = Ctx::new(root, Vec::new()).unwrap();
        let all = walk(&ctx, &[], &[], Some(&global)).unwrap();
        assert_eq!(
            all,
            [
                ".gitignore",
                ".ignore",
                "notes.txt",
                "selected/a.svg",
                "zeta/z.svg"
            ]
            .map(PathBuf::from)
        );
        let svg = walk(&ctx, &[], &["svg"], Some(&global)).unwrap();
        assert_eq!(svg, ["selected/a.svg", "zeta/z.svg"].map(PathBuf::from));
        let selected = walk(&ctx, &[PathBuf::from("selected")], &["svg"], Some(&global)).unwrap();
        assert_eq!(selected, [PathBuf::from("selected/a.svg")]);
    }
}
