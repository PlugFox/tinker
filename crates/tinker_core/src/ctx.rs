//! The workspace root and registered command metadata available to a running command.

use std::path::{Path, PathBuf};

use crate::{Error, Meta};

#[derive(Debug)]
pub struct Ctx {
    root: PathBuf,
    commands: Vec<Meta>,
}

impl Ctx {
    /// Resolve the workspace root to an absolute path without requiring it to exist.
    ///
    /// # Errors
    ///
    /// Returns an error if the root cannot be made absolute.
    pub fn new(root: impl AsRef<Path>, commands: Vec<Meta>) -> Result<Self, Error> {
        let root = std::path::absolute(root)
            .map_err(|error| Error::Failed(format!("could not resolve workspace root: {error}")))?;
        Ok(Self { root, commands })
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    #[must_use]
    pub fn commands(&self) -> &[Meta] {
        &self.commands
    }
}
