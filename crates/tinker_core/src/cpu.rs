//! CPU work is admitted by estimated peak memory before it gets a Rayon worker.

use std::collections::VecDeque;
use std::num::{NonZeroU64, NonZeroUsize};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use rayon::{ThreadPool, ThreadPoolBuilder};

use crate::{Error, Execution};

const DEFAULT_BYTES: NonZeroU64 = NonZeroU64::new(256 * 1024 * 1024).unwrap();

pub(crate) fn shared() -> Result<&'static CpuPool, Error> {
    static SHARED: OnceLock<Result<CpuPool, String>> = OnceLock::new();
    SHARED
        .get_or_init(|| {
            let cores = std::thread::available_parallelism().unwrap_or(NonZeroUsize::MIN);
            CpuPool::new(cores, DEFAULT_BYTES).map_err(|error| error.to_string())
        })
        .as_ref()
        .map_err(|error| Error::Failed(error.clone()))
}

/// A Rayon pool with FIFO admission by memory estimate. An oversized reservation
/// takes the entire budget and therefore runs alone.
#[derive(Debug)]
pub struct CpuPool {
    workers: ThreadPool,
    budget: Budget,
}

impl CpuPool {
    /// Start `cores` workers and bound their combined reservations by `bytes`.
    ///
    /// # Errors
    /// Returns an error if the worker threads cannot be started.
    pub fn new(cores: NonZeroUsize, bytes: NonZeroU64) -> Result<Self, Error> {
        // Mutant (`mutant_cpu_exceeds_core_limit`): start one extra worker.
        let limit = cores.get() + usize::from(cfg!(mutant = "mutant_cpu_exceeds_core_limit"));
        let workers = ThreadPoolBuilder::new()
            .num_threads(limit)
            .thread_name(|index| format!("tinker-cpu-{index}"))
            .build()
            .map_err(|error| Error::Failed(format!("could not start the CPU pool: {error}")))?;
        Ok(Self {
            workers,
            budget: Budget {
                bytes: bytes.get(),
                state: Mutex::default(),
                changed: Condvar::new(),
            },
        })
    }

    /// Reserve the estimate and run the closure on a worker. A nested operation can
    /// use Rayon's `join` or parallel iterators under its enclosing reservation.
    ///
    /// # Errors
    /// Returns an error on cancellation or when called from a Rayon worker, which
    /// could deadlock by waiting for a reservation held by its caller.
    ///
    /// # Panics
    /// Propagates a panic from `work` after releasing its reservation.
    pub fn run<T: Send>(
        &self,
        estimated_bytes: u64,
        execution: &Execution,
        work: impl FnOnce() -> T + Send,
    ) -> Result<T, Error> {
        if rayon::current_thread_index().is_some() {
            return Err(Error::Failed(
                "cannot reserve CPU capacity from a Rayon worker".into(),
            ));
        }
        let _reservation = self.budget.acquire(estimated_bytes, execution)?;
        execution.check()?;
        // Mutant (`mutant_cpu_runs_inline`): execute on the caller's thread.
        Ok(if cfg!(mutant = "mutant_cpu_runs_inline") {
            work()
        } else {
            self.workers.install(work)
        })
    }
}

#[derive(Default, Debug)]
struct State {
    used: u64,
    queue: VecDeque<Arc<()>>,
}

#[derive(Debug)]
struct Budget {
    bytes: u64,
    state: Mutex<State>,
    changed: Condvar,
}

impl Budget {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn acquire(&self, estimate: u64, execution: &Execution) -> Result<Reservation<'_>, Error> {
        // Mutant (`mutant_cpu_rejects_oversized`): reject work over the budget.
        if cfg!(mutant = "mutant_cpu_rejects_oversized") && estimate > self.bytes {
            return Err(Error::Failed("CPU estimate is too large".into()));
        }
        // Mutant (`mutant_cpu_admits_oversized_together`): give oversized work one byte.
        let bytes =
            if cfg!(mutant = "mutant_cpu_admits_oversized_together") && estimate > self.bytes {
                1
            } else {
                estimate.clamp(1, self.bytes)
            };
        let ticket = Arc::new(());
        self.state().queue.push_back(Arc::clone(&ticket));
        let mut reservation = Reservation {
            budget: self,
            ticket,
            bytes,
            granted: false,
        };
        loop {
            // Mutant (`mutant_cpu_wait_ignores_cancellation`): keep cancelled waiters queued.
            if !cfg!(mutant = "mutant_cpu_wait_ignores_cancellation") {
                execution.check()?;
            }
            let mut state = self.state();
            let first = state
                .queue
                .front()
                .is_some_and(|first| Arc::ptr_eq(first, &reservation.ticket));
            // Mutant (`mutant_cpu_ignores_byte_limit`): admit work before budget is free.
            if first
                && (cfg!(mutant = "mutant_cpu_ignores_byte_limit")
                    || bytes <= self.bytes - state.used)
            {
                state.used += bytes;
                state.queue.pop_front();
                reservation.granted = true;
                self.changed.notify_all();
                return Ok(reservation);
            }
            // Cancellation is cooperative and has no condition variable of its own.
            drop(
                self.changed
                    .wait_timeout(state, Duration::from_millis(25))
                    .unwrap_or_else(PoisonError::into_inner),
            );
        }
    }
}

struct Reservation<'a> {
    budget: &'a Budget,
    ticket: Arc<()>,
    bytes: u64,
    granted: bool,
}

impl Drop for Reservation<'_> {
    fn drop(&mut self) {
        let mut state = self.budget.state();
        if self.granted {
            state.used -= self.bytes;
        } else {
            state
                .queue
                .retain(|ticket| !Arc::ptr_eq(ticket, &self.ticket));
        }
        self.budget.changed.notify_all();
    }
}

#[cfg(test)]
mod tests;
