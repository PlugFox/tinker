use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::mpsc;
use std::thread;

use super::*;
use crate::{Cancellation, Ctx};

const WAIT: Duration = Duration::from_secs(5);
const OVERLAP: Duration = Duration::from_millis(250);

fn pool(cores: usize, bytes: u64) -> CpuPool {
    CpuPool::new(
        NonZeroUsize::new(cores).unwrap(),
        NonZeroU64::new(bytes).unwrap(),
    )
    .unwrap()
}

#[test]
fn context_runs_work_on_rayon_workers() {
    let ctx = Ctx::new(".", Vec::new()).unwrap();
    let caller = thread::current().id();
    let (worker, rayon_index) = ctx
        .cpu(1, || {
            (thread::current().id(), rayon::current_thread_index())
        })
        .unwrap();
    assert_ne!(worker, caller);
    assert!(rayon_index.is_some());
}

#[test]
fn pool_uses_only_the_requested_number_of_cores() {
    assert_eq!(
        pool(2, 8)
            .run(1, &Execution::default(), rayon::current_num_threads)
            .unwrap(),
        2
    );
}

fn overlap(first: u64, second: u64) -> bool {
    let pool = pool(2, 8);
    thread::scope(|scope| {
        let (running, has_started) = mpsc::channel();
        let (release, held) = mpsc::channel();
        let pool = &pool;
        let first_task = scope.spawn(move || {
            pool.run(first, &Execution::default(), move || {
                running.send(()).unwrap();
                held.recv_timeout(WAIT).unwrap();
            })
        });
        has_started.recv_timeout(WAIT).unwrap();
        let (finished, did_finish) = mpsc::channel();
        let (submitted, did_submit) = mpsc::channel();
        let second_task = scope.spawn(move || {
            submitted.send(()).unwrap();
            finished
                .send(pool.run(second, &Execution::default(), || ()))
                .unwrap();
        });
        did_submit.recv_timeout(WAIT).unwrap();
        let early = did_finish.recv_timeout(OVERLAP);
        release.send(()).unwrap();
        first_task.join().unwrap().unwrap();
        second_task.join().unwrap();
        if let Ok(result) = early {
            result.unwrap();
            true
        } else {
            did_finish.recv_timeout(WAIT).unwrap().unwrap();
            false
        }
    })
}

#[test]
fn tasks_wait_for_bytes_and_share_the_pool_when_they_fit() {
    assert!(!overlap(5, 4));
    assert!(overlap(5, 3));
}

#[test]
fn a_task_larger_than_the_pool_capacity_completes() {
    assert_eq!(
        pool(2, 8)
            .run(u64::MAX, &Execution::default(), || 17)
            .unwrap(),
        17
    );
}

#[test]
fn oversized_tasks_wait_and_run_without_other_reservations() {
    assert!(!overlap(7, u64::MAX));
    assert!(!overlap(u64::MAX, 0));
}

#[test]
fn cancelling_a_waiter_removes_it_while_the_budget_is_still_held() {
    let pool = pool(2, 8);
    let held = pool.budget.acquire(8, &Execution::default()).unwrap();
    let cancelled = Cancellation::default();
    let signal = cancelled.clone();
    let (checked, started) = mpsc::sync_channel(1);
    let execution = Execution::default().with_cancellation(move || {
        let _ = checked.try_send(());
        signal.is_cancelled()
    });
    thread::scope(|scope| {
        let (finished, result) = mpsc::channel();
        let pool = &pool;
        scope.spawn(move || {
            finished
                .send(pool.run::<()>(1, &execution, || panic!("a cancelled waiter ran")))
                .unwrap();
        });
        let waited = started.recv_timeout(OVERLAP);
        cancelled.cancel();
        let outcome = result.recv_timeout(OVERLAP);
        drop(held);
        waited.unwrap();
        assert!(matches!(outcome, Ok(Err(Error::Cancelled))));
    });
    assert!(pool.budget.state().queue.is_empty());
}

#[test]
fn a_panicking_task_releases_its_reservation() {
    let pool = pool(1, 8);
    assert!(
        catch_unwind(AssertUnwindSafe(|| {
            pool.run::<()>(8, &Execution::default(), || panic!("test panic"))
        }))
        .is_err()
    );
    assert_eq!(pool.budget.state().used, 0);
    assert!(pool.run(8, &Execution::default(), || ()).is_ok());
}

#[test]
fn nested_work_can_use_rayon_without_waiting_for_its_own_reservation() {
    let pool = pool(2, 8);
    let nested = pool
        .run(8, &Execution::default(), || {
            let (left, right) = rayon::join(|| 3, || 4);
            (left + right, pool.run(1, &Execution::default(), || ()))
        })
        .unwrap();
    assert_eq!(nested.0, 7);
    assert!(matches!(nested.1, Err(Error::Failed(message)) if message.contains("Rayon worker")));
}
