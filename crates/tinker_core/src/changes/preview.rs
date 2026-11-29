//! Validated, in-memory change previews for frontends that publish proposals.

use super::{Changes, prepare};
use crate::{Ctx, Error};

#[derive(Debug)]
pub struct Preview {
    pub path: String,
    pub before: Option<Vec<u8>>,
    pub after: Vec<u8>,
}

impl Changes {
    /// Prepare the proposed bytes and workspace-relative paths without applying changes.
    ///
    /// # Errors
    ///
    /// Returns an error if any proposed change is invalid or cannot be prepared.
    pub fn preview(&self, ctx: &Ctx) -> Result<Vec<Preview>, Error> {
        Ok(prepare(self, ctx)?
            .into_iter()
            .filter(|change| change.previous.as_deref() != Some(change.bytes.as_slice()))
            .map(|change| Preview {
                path: ctx.relative(&change.target),
                before: change.previous,
                after: change.bytes,
            })
            .collect())
    }
}
