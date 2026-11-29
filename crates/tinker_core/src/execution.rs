//! Progress and cooperative cancellation without a frontend runtime.

use std::fmt;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Error;

/// Cancellation shared by an executing command and its caller.
#[derive(Clone, Debug, Default)]
pub struct Cancellation(Arc<AtomicBool>);

impl Cancellation {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    #[must_use]
    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

/// A completed-unit count within one command, and any message for the caller.
#[derive(Clone, Copy, Debug)]
pub struct Progress<'a> {
    pub completed: u64,
    pub total: Option<u64>,
    pub message: &'a str,
}

type Reporter = dyn Fn(Progress<'_>) + Send + Sync;
type CheckCancellation = dyn Fn() -> bool + Send + Sync;

/// Per-invocation signals. A frontend can adapt its own progress and cancellation APIs.
#[derive(Clone, Default)]
pub struct Execution {
    cancelled: Option<Arc<CheckCancellation>>,
    reporter: Option<Arc<Reporter>>,
}

impl fmt::Debug for Execution {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        out.debug_struct("Execution")
            .field("cancellable", &self.cancelled.is_some())
            .field("reports_progress", &self.reporter.is_some())
            .finish()
    }
}

impl Execution {
    #[must_use]
    pub fn with_cancellation(
        mut self,
        cancelled: impl Fn() -> bool + Send + Sync + 'static,
    ) -> Self {
        self.cancelled = Some(Arc::new(cancelled));
        self
    }

    #[must_use]
    pub fn with_progress(
        mut self,
        reporter: impl Fn(Progress<'_>) + Send + Sync + 'static,
    ) -> Self {
        self.reporter = Some(Arc::new(reporter));
        self
    }

    /// # Errors
    ///
    /// Returns an error when the caller cancelled this invocation.
    pub fn check(&self) -> Result<(), Error> {
        if !cfg!(mutant = "mutant_execution_ignores_cancellation")
            && self.cancelled.as_ref().is_some_and(|cancelled| cancelled())
        {
            return Err(Error::Cancelled);
        }
        Ok(())
    }

    pub fn report(&self, progress: Progress<'_>) {
        if let Some(reporter) = &self.reporter
            && !cfg!(mutant = "mutant_execution_drops_progress")
        {
            reporter(progress);
        }
    }
}
