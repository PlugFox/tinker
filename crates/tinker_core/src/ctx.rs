//! The workspace and registry resources available to a running command.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};

use crate::check::DynCheck;
use crate::config::{ConfigTree, ProjectConfig, SectionPath};
use crate::cpu;
use crate::{ConfigSection, Error, Execution, Found, Meta, Program, program};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    Read,
    Write,
}

#[derive(Clone)]
pub struct Ctx {
    root: PathBuf,
    commands: Vec<Meta>,
    checkers: Vec<Arc<dyn DynCheck>>,
    programs: Vec<&'static Program>,
    program_path: Option<OsString>,
    config_declarations: Arc<ConfigTree>,
    config: Arc<ProjectConfig>,
    execution: Execution,
    pub(crate) cache_dir: PathBuf,
    pub(crate) artifact_dir: PathBuf,
    preview: bool,
    overlay: Arc<Overlay>,
    read_snapshot: Option<Arc<Mutex<Overlay>>>,
}

pub(crate) type Overlay = BTreeMap<PathBuf, Arc<[u8]>>;

impl fmt::Debug for Ctx {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ctx")
            .field("root", &self.root)
            .field("preview", &self.preview)
            .finish_non_exhaustive()
    }
}

impl Ctx {
    /// Resolve the workspace root to an absolute path without requiring it to exist.
    ///
    /// # Errors
    ///
    /// Returns an error if the root cannot be made absolute.
    pub fn new(root: impl AsRef<Path>, commands: Vec<Meta>) -> Result<Self, Error> {
        Self::with_registry(
            root,
            commands,
            Vec::new(),
            Vec::new(),
            std::env::var_os("PATH"),
        )
    }

    pub(crate) fn with_registry(
        root: impl AsRef<Path>,
        commands: Vec<Meta>,
        checkers: Vec<Arc<dyn DynCheck>>,
        programs: Vec<&'static Program>,
        program_path: Option<OsString>,
    ) -> Result<Self, Error> {
        let root = std::path::absolute(root)
            .map_err(|error| Error::Failed(format!("could not resolve workspace root: {error}")))?;
        Ok(Self {
            root,
            commands,
            checkers,
            programs,
            program_path,
            config_declarations: Arc::default(),
            config: Arc::default(),
            execution: Execution::default(),
            cache_dir: PathBuf::from(".tinker/cache"),
            artifact_dir: PathBuf::from(".tinker/out"),
            preview: false,
            overlay: Arc::default(),
            read_snapshot: None,
        })
    }

    pub(crate) fn load_config(
        &mut self,
        declarations: Arc<ConfigTree>,
        config: Option<&Path>,
        load: bool,
    ) -> Result<(), Error> {
        let file = config.unwrap_or_else(|| Path::new("tinker.toml"));
        let label = self.root.join(file);
        let implicit_missing = || {
            config.is_none()
                && fs::symlink_metadata(&label)
                    .is_err_and(|error| error.kind() == ErrorKind::NotFound)
        };
        let loaded = if load && !implicit_missing() {
            let resolved = self
                .resolve(file, Access::Read)
                .map_err(|error| Error::Usage(format!("{}: {error}", label.display())))?;
            declarations.load(&resolved, &label)?
        } else {
            declarations.defaults()
        };
        self.config = Arc::new(loaded);
        self.config_declarations = declarations;
        Ok(())
    }

    /// A shared configuration section. A registered section has a value even if it was omitted.
    #[must_use]
    pub fn config<S: ConfigSection>(&self) -> Option<&S> {
        self.config.get(S::PATH)
    }

    /// A command's configuration section at its command path.
    #[must_use]
    pub fn command_config<S: 'static>(&self, path: &[&str]) -> Option<&S> {
        self.config.get(path)
    }

    pub(crate) fn config_schema(&self) -> serde_json::Value {
        self.config_declarations.schema()
    }

    pub(crate) fn input_defaults(
        &self,
        path: SectionPath,
    ) -> Option<&serde_json::Map<String, serde_json::Value>> {
        self.config.input_defaults(path)
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Set whether this invocation previews changes instead of applying them.
    #[must_use]
    pub fn with_preview(mut self, preview: bool) -> Self {
        self.preview = preview;
        self
    }

    pub(crate) fn previews_changes(&self) -> bool {
        self.preview
    }

    pub(crate) fn with_overlay(mut self, overlay: Arc<Overlay>) -> Self {
        self.overlay = overlay;
        self
    }

    pub(crate) fn overlay(&self) -> &Arc<Overlay> {
        &self.overlay
    }

    pub(crate) fn with_read_snapshot(mut self) -> Self {
        self.read_snapshot = Some(Arc::default());
        self
    }

    /// Read a file, including the current proposed contents during aggregate fix rounds.
    ///
    /// # Errors
    ///
    /// Returns an error if the file cannot be resolved or read.
    pub fn read(&self, path: &Path) -> Result<Vec<u8>, Error> {
        self.read_shared(path).map(|contents| contents.to_vec())
    }

    pub(crate) fn read_shared(&self, path: &Path) -> Result<Arc<[u8]>, Error> {
        let file = self.resolve(path, Access::Read)?;
        if let Some(bytes) = self.overlay.get(&file) {
            return Ok(Arc::clone(bytes));
        }
        let read = |file: &Path| {
            fs::read(file)
                .map(Arc::from)
                .map_err(|error| Error::Failed(format!("{}: {error}", path.display())))
        };
        if let Some(snapshot) = &self.read_snapshot {
            let mut contents = snapshot
                .lock()
                .map_err(|_| Error::Failed("fix input snapshot is unavailable".into()))?;
            if let Some(bytes) = contents.get(&file) {
                return Ok(Arc::clone(bytes));
            }
            let bytes = read(&file)?;
            contents.insert(file, Arc::clone(&bytes));
            Ok(bytes)
        } else {
            read(&file)
        }
    }

    #[must_use]
    pub fn with_execution(mut self, execution: Execution) -> Self {
        self.execution = execution;
        self
    }

    #[must_use]
    pub fn execution(&self) -> &Execution {
        &self.execution
    }

    /// Run CPU work in the shared Rayon pool. Estimate peak working bytes allocated by
    /// `work`, including decoded buffers and scratch space. The reservation ends when
    /// `work` returns, so keep use of large intermediate buffers inside the closure.
    /// From async code, call this through a blocking task.
    ///
    /// # Errors
    /// Returns an error if the invocation is cancelled, the pool cannot be started or
    /// the caller is already on a Rayon worker.
    pub fn cpu<T: Send>(
        &self,
        estimated_bytes: u64,
        work: impl FnOnce() -> T + Send,
    ) -> Result<T, Error> {
        self.execution.check()?;
        cpu::shared()?.run(estimated_bytes, &self.execution, work)
    }

    #[must_use]
    pub fn commands(&self) -> &[Meta] {
        &self.commands
    }

    pub(crate) fn checkers(&self) -> &[Arc<dyn DynCheck>] {
        &self.checkers
    }

    /// The registry's program declarations, ordered by ID.
    #[must_use]
    pub fn programs(&self) -> &[&'static Program] {
        &self.programs
    }

    /// Find added or edited worktree lines of the given paths relative to a Git merge base.
    /// Workspace-relative untracked files contribute every line.
    ///
    /// # Errors
    /// Returns an error if Git is unavailable, the revision does not resolve, or a
    /// diff cannot be read.
    pub fn git_changed_lines<'a>(
        &self,
        reference: &str,
        paths: impl IntoIterator<Item = &'a Path>,
    ) -> Result<crate::ChangedLines, Error> {
        crate::changed::lines(self, reference, &paths.into_iter().collect())
    }

    /// Find a declared program on PATH and probe its version.
    ///
    /// # Errors
    ///
    /// Returns a missing-program error with the declaration's install hint if no
    /// executable is found, or a failure if the ID was never declared.
    pub fn program(&self, id: &str) -> Result<Found, Error> {
        let index = self
            .programs
            .binary_search_by(|program| program.id.cmp(id))
            .map_err(|_| Error::Failed(format!("undeclared external program `{id}`")))?;
        program::find(self.programs[index], self.program_path.as_deref())
    }

    /// Resolve an input path. Relative reads and all writes stay inside the workspace.
    /// A write target may have missing components.
    ///
    /// # Errors
    ///
    /// Returns a usage error with the path if it cannot be resolved with the requested access.
    pub fn resolve(&self, path: &Path, access: Access) -> Result<PathBuf, Error> {
        let absolute = if path.is_absolute() {
            path.to_owned()
        } else {
            if path.has_root() || matches!(path.components().next(), Some(Component::Prefix(_))) {
                return Err(invalid_path(
                    path,
                    "expected a relative or fully absolute path",
                ));
            }
            self.root.join(path)
        };
        let resolved = match access {
            Access::Read => dunce::canonicalize(&absolute),
            Access::Write => canonical_write_path(&absolute),
        }
        .map_err(|error| invalid_path(path, error))?;
        let check_root = match access {
            // Mutant (`mutant_ctx_write_outside_root_allowed`): omit containment for writes.
            Access::Write => !cfg!(mutant = "mutant_ctx_write_outside_root_allowed"),
            Access::Read => !path.is_absolute(),
        };
        if check_root {
            let root = self.canonical_root()?;
            if !within_root(&resolved, &root) {
                return Err(invalid_path(path, "path is outside the workspace root"));
            }
        }
        Ok(resolved)
    }

    /// Format a workspace-relative path with forward slashes. An external path on a
    /// different volume is displayed in full.
    #[must_use]
    pub fn relative(&self, path: &Path) -> String {
        if path.is_relative() {
            return display_path(path);
        }
        if let Ok(relative) = path.strip_prefix(&self.root) {
            return display_path(relative);
        }
        let root = self.canonical_root().unwrap_or_else(|_| self.root.clone());
        display_path(&relative_from(path, &root))
    }

    pub(crate) fn canonical_root(&self) -> Result<PathBuf, Error> {
        let root =
            dunce::canonicalize(&self.root).map_err(|error| invalid_path(&self.root, error))?;
        if !root.is_dir() {
            return Err(invalid_path(
                &self.root,
                "workspace root is not a directory",
            ));
        }
        Ok(root)
    }
}

fn canonical_write_path(path: &Path) -> std::io::Result<PathBuf> {
    let mut cursor = path;
    let mut missing = Vec::new();
    loop {
        match dunce::canonicalize(cursor) {
            Ok(mut resolved) => {
                if !missing.is_empty() && !resolved.is_dir() {
                    return Err(std::io::Error::new(
                        ErrorKind::NotADirectory,
                        "an ancestor is not a directory",
                    ));
                }
                resolved.extend(missing.into_iter().rev());
                return Ok(resolved);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                match fs::symlink_metadata(cursor) {
                    Err(metadata_error) if metadata_error.kind() == ErrorKind::NotFound => {}
                    Err(metadata_error) => return Err(metadata_error),
                    // An existing entry whose target cannot resolve cannot be treated as missing.
                    Ok(_) => return Err(error),
                }
                let name = cursor.file_name().ok_or(error)?;
                missing.push(name);
                cursor = cursor.parent().expect("a named path has a parent");
            }
            Err(error) => return Err(error),
        }
    }
}

fn relative_from(path: &Path, root: &Path) -> PathBuf {
    let mut path_parts = path.components().peekable();
    let mut root_parts = root.components().peekable();
    while let (Some(path_part), Some(root_part)) = (path_parts.peek(), root_parts.peek()) {
        if !component_eq(path_part, root_part) {
            break;
        }
        path_parts.next();
        root_parts.next();
    }
    if matches!(
        path_parts.peek(),
        Some(Component::Prefix(_) | Component::RootDir)
    ) {
        return path.to_owned();
    }
    std::iter::repeat_n(std::ffi::OsStr::new(".."), root_parts.count())
        .chain(path_parts.map(Component::as_os_str))
        .collect()
}

pub(crate) fn within_root(path: &Path, root: &Path) -> bool {
    if !has_path_prefix(path, root) {
        return false;
    }
    #[cfg(windows)]
    if !path.starts_with(root) {
        // On a case-sensitive Windows directory, distinct names can differ only in
        // case. Ask the filesystem where the ancestor actually resolves.
        let depth = path.components().count() - root.components().count();
        return path.ancestors().nth(depth).is_some_and(|ancestor| {
            dunce::canonicalize(ancestor).is_ok_and(|resolved| resolved == root)
        });
    }
    true
}

pub(crate) fn has_path_prefix(path: &Path, prefix: &Path) -> bool {
    let mut path_parts = path.components();
    prefix.components().all(|part| {
        path_parts
            .next()
            .is_some_and(|path_part| component_eq(&path_part, &part))
    })
}

fn component_eq(left: &Component<'_>, right: &Component<'_>) -> bool {
    if *left == *right {
        return true;
    }
    // Mutant (`mutant_ctx_case_sensitive_root`): compare Windows components case-sensitively.
    cfg!(windows)
        && !cfg!(mutant = "mutant_ctx_case_sensitive_root")
        && left.as_os_str().eq_ignore_ascii_case(right.as_os_str())
}

pub(crate) fn display_path(path: &Path) -> String {
    #[cfg(not(windows))]
    let display = path.to_string_lossy().into_owned();
    #[cfg(windows)]
    let display = path.to_string_lossy().replace('\\', "/");
    display
}

fn invalid_path(path: &Path, reason: impl std::fmt::Display) -> Error {
    Error::Usage(format!("{}: {reason}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_path_that_leaves_the_root_is_refused_for_writing() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let outside = temporary.path().join("outside.txt");
        fs::write(&outside, "outside").unwrap();
        let ctx = Ctx::new(&root, Vec::new()).unwrap();
        for path in [Path::new("../outside.txt"), &outside] {
            assert!(
                matches!(ctx.resolve(path, Access::Write), Err(Error::Usage(message))
                if message.contains(&path.display().to_string()))
            );
        }
        assert!(matches!(
            ctx.resolve(Path::new("../outside.txt"), Access::Read),
            Err(Error::Usage(_))
        ));
        assert_eq!(
            ctx.resolve(&outside, Access::Read).unwrap(),
            dunce::canonicalize(&outside).unwrap()
        );

        let link = root.join("link.txt");
        #[cfg(unix)]
        let symlink = std::os::unix::fs::symlink(&outside, &link);
        #[cfg(windows)]
        let symlink = std::os::windows::fs::symlink_file(&outside, &link);
        #[cfg(any(unix, windows))]
        if symlink.is_ok() {
            assert!(matches!(
                ctx.resolve(Path::new("link.txt"), Access::Write),
                Err(Error::Usage(_))
            ));
        }
    }

    #[cfg(windows)]
    #[test]
    fn a_root_that_differs_only_in_case_is_the_same_root() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().join("workspace");
        fs::create_dir(&root).unwrap();
        let canonical = dunce::canonicalize(&root).unwrap();
        let different_case = canonical.with_file_name("WORKSPACE").join("file.txt");
        // Supply differently spelled components explicitly because canonicalization can
        // return the same casing for both paths before the comparison.
        assert!(within_root(&different_case, &canonical));
        let ctx = Ctx::new(&root, Vec::new()).unwrap();
        assert!(ctx.resolve(&different_case, Access::Write).is_ok());
    }
}
