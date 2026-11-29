//! Content-addressed cache and workspace-relative names for proposed artifacts.

use std::fmt;
use std::fs::{self, File};
use std::io::{ErrorKind, Write};
use std::path::{Component, Path, PathBuf};

use serde::{Serialize, de::DeserializeOwned};
use tempfile::NamedTempFile;

use crate::ctx::within_root;
use crate::{Access, Ctx, Error, Meta};

/// A content-addressed cache entry for a versioned command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CacheKey(blake3::Hash);

impl fmt::Display for CacheKey {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.to_hex().fmt(out)
    }
}

impl Ctx {
    /// Use caller-selected storage directories inside the workspace.
    ///
    /// # Errors
    ///
    /// Returns a usage error if a directory resolves outside the workspace or is an existing file.
    pub fn with_storage(
        mut self,
        cache: Option<&Path>,
        artifacts: Option<&Path>,
    ) -> Result<Self, Error> {
        if let Some(path) = cache {
            self.cache_dir = directory(&self, path)?;
        }
        if let Some(path) = artifacts {
            self.artifact_dir = directory(&self, path)?;
        }
        Ok(self)
    }

    /// Hash the command path, version, canonical JSON options, and each supplied file and path
    /// in the order given. Content changes invalidate an entry regardless of timestamps.
    ///
    /// # Errors
    ///
    /// Returns an error if options cannot be serialized, a file cannot be read or work was cancelled.
    pub fn cache_key(
        &self,
        meta: Meta,
        options: &impl Serialize,
        files: &[impl AsRef<Path>],
    ) -> Result<CacheKey, Error> {
        let mut hash = blake3::Hasher::new();
        frame(&mut hash, b"tinker-cache-v1");
        frame(&mut hash, meta.path.join("/").as_bytes());
        if !cfg!(mutant = "mutant_cache_ignores_version") {
            hash.update(&meta.version.to_le_bytes());
        }
        let mut value = serde_json::to_value(options).map_err(|error| {
            Error::Failed(format!("could not serialize cache key options: {error}"))
        })?;
        value.sort_all_objects();
        if !cfg!(mutant = "mutant_cache_ignores_options") {
            frame(&mut hash, value.to_string().as_bytes());
        }
        for file in files {
            self.execution().check()?;
            let file = self.resolve(file.as_ref(), Access::Read)?;
            if !file.is_file() {
                return Err(storage_error(&file, "expected a regular cache input file"));
            }
            frame(&mut hash, self.relative(&file).as_bytes());
            if !cfg!(mutant = "mutant_cache_ignores_contents") {
                let mut content = blake3::Hasher::new();
                let reader = File::open(&file).map_err(|error| storage_error(&file, error))?;
                content
                    .update_reader(reader)
                    .map_err(|error| storage_error(&file, error))?;
                hash.update(content.finalize().as_bytes());
            }
        }
        Ok(CacheKey(hash.finalize()))
    }

    /// Read a previously stored value. Missing or incompatible entries are cache misses.
    ///
    /// # Errors
    ///
    /// Returns an error if the storage path is invalid or an existing entry cannot be read.
    pub fn cache_get<T: DeserializeOwned>(&self, key: CacheKey) -> Result<Option<T>, Error> {
        let path = child(self, &self.cache_dir, Path::new(&format!("{key}.json")))?;
        match fs::read(&path) {
            Ok(bytes) if !cfg!(mutant = "mutant_cache_never_hits") => {
                Ok(serde_json::from_slice(&bytes).ok())
            }
            Ok(_) => Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(storage_error(&path, error)),
        }
    }

    /// Store an internal cache entry atomically.
    ///
    /// # Errors
    ///
    /// Returns an error if the value cannot be serialized or the cache cannot be written.
    pub fn cache_store(&self, key: CacheKey, value: &impl Serialize) -> Result<(), Error> {
        self.execution().check()?;
        let name = format!("{key}.json");
        let name = Path::new(&name);
        let path = child(self, &self.cache_dir, name)?;
        let parent = path
            .parent()
            .ok_or_else(|| storage_error(&path, "cache entry has no parent"))?;
        fs::create_dir_all(parent).map_err(|error| storage_error(parent, error))?;
        let reject_redirect = || {
            if child(self, &self.cache_dir, name)? != path {
                return Err(storage_error(
                    &path,
                    "cache path changed while preparing the write",
                ));
            }
            Ok(())
        };
        reject_redirect()?;
        let mut temporary =
            NamedTempFile::new_in(parent).map_err(|error| storage_error(&path, error))?;
        serde_json::to_writer(&mut temporary, value)
            .map_err(|error| storage_error(&path, error))?;
        temporary
            .flush()
            .map_err(|error| storage_error(&path, error))?;
        self.execution().check()?;
        reject_redirect()?;
        temporary
            .persist(&path)
            .map_err(|error| storage_error(&path, error.error))?;
        Ok(())
    }

    /// Return a workspace-relative path for an artifact. Pass it to a proposed change to write it.
    ///
    /// # Errors
    ///
    /// Returns an error if the name escapes the artifact directory or is empty.
    pub fn artifact_path(&self, name: impl AsRef<Path>) -> Result<String, Error> {
        let path = child(self, &self.artifact_dir, name.as_ref())?;
        Ok(self.relative(&path))
    }
}

fn child(ctx: &Ctx, dir: &Path, path: &Path) -> Result<PathBuf, Error> {
    if !cfg!(mutant = "mutant_storage_child_escapes")
        && (path.as_os_str().is_empty()
            || !path
                .components()
                .all(|part| matches!(part, Component::Normal(_))))
    {
        return Err(storage_error(
            path,
            "expected a path inside the storage directory",
        ));
    }
    let dir = directory(ctx, dir)?;
    let resolved = ctx.resolve(&dir.join(path), Access::Write)?;
    if !cfg!(mutant = "mutant_storage_child_escapes")
        && (resolved == dir || !within_root(&resolved, &dir))
    {
        return Err(storage_error(path, "path is outside the storage directory"));
    }
    Ok(resolved)
}

fn directory(ctx: &Ctx, path: &Path) -> Result<PathBuf, Error> {
    let path = ctx.resolve(path, Access::Write)?;
    if path.exists() && !path.is_dir() {
        return Err(storage_error(&path, "expected a directory"));
    }
    Ok(path)
}

fn frame(hash: &mut blake3::Hasher, value: &[u8]) {
    hash.update(&(value.len() as u64).to_le_bytes());
    hash.update(value);
}

fn storage_error(path: &Path, error: impl fmt::Display) -> Error {
    Error::Failed(format!("{}: {error}", path.display()))
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::Effect;

    const META: Meta = Meta {
        path: &["fixture", "cache"],
        summary: "Compute a synthetic cache entry",
        toolset: None,
        effect: Effect::ReadOnly,
        idempotent: true,
        programs: &[],
        version: 1,
        examples: &[],
    };

    #[test]
    fn identical_inputs_find_persisted_values() {
        let root = tempfile::tempdir().unwrap();
        fs::write(root.path().join("source.txt"), "one").unwrap();
        let cache = Path::new("project-state/cache");
        let ctx = Ctx::new(root.path(), Vec::new())
            .unwrap()
            .with_storage(Some(cache), None)
            .unwrap();
        let first = ctx
            .cache_key(META, &json!({"b": true, "a": 1}), &["source.txt"])
            .unwrap();
        assert_eq!(ctx.cache_get::<String>(first).unwrap(), None);
        ctx.cache_store(first, &"computed").unwrap();
        let fresh = Ctx::new(root.path(), Vec::new())
            .unwrap()
            .with_storage(Some(cache), None)
            .unwrap();
        let second = fresh
            .cache_key(META, &json!({"a": 1, "b": true}), &["source.txt"])
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(
            fresh.cache_get(second).unwrap(),
            Some(String::from("computed"))
        );
        assert!(
            root.path()
                .join(cache)
                .join(format!("{first}.json"))
                .is_file()
        );
    }

    #[test]
    fn changed_contents_options_and_versions_all_miss() {
        let root = tempfile::tempdir().unwrap();
        let source = root.path().join("source.txt");
        fs::write(&source, "one").unwrap();
        let ctx = Ctx::new(root.path(), Vec::new()).unwrap();
        let files = ["source.txt"];
        let options = json!({"scale": 1});
        let original = ctx.cache_key(META, &options, &files).unwrap();
        ctx.cache_store(original, &true).unwrap();

        let new_options = ctx.cache_key(META, &json!({"scale": 2}), &files).unwrap();
        assert_eq!(ctx.cache_get::<bool>(new_options).unwrap(), None);
        let new_version = ctx
            .cache_key(Meta { version: 2, ..META }, &options, &files)
            .unwrap();
        assert_eq!(ctx.cache_get::<bool>(new_version).unwrap(), None);
        fs::write(&source, "two").unwrap();
        let new_contents = ctx.cache_key(META, &options, &files).unwrap();
        assert_eq!(ctx.cache_get::<bool>(new_contents).unwrap(), None);
    }

    #[test]
    fn artifact_names_are_workspace_relative_and_cannot_escape() {
        let root = tempfile::tempdir().unwrap();
        let ctx = Ctx::new(root.path(), Vec::new()).unwrap();
        assert_eq!(
            ctx.artifact_path("shaders/main.bin").unwrap(),
            ".tinker/out/shaders/main.bin"
        );
        assert!(!root.path().join(".tinker").exists());
        fs::create_dir_all(root.path().join(".tinker/out")).unwrap();
        assert!(ctx.artifact_path("../escape.bin").is_err());
        let custom = ctx
            .with_storage(None, Some(Path::new("other-output")))
            .unwrap();
        assert_eq!(
            custom.artifact_path("main.bin").unwrap(),
            "other-output/main.bin"
        );
    }
}
