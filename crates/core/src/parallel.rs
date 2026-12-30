//! Bounded host worker pools for independent CPU tasks.
//!
//! The pools use scoped standard-library threads, so callers share borrowed
//! data without wrapping it. Each task owns its output range or index, and the
//! worker count is capped so a wide machine does not start one thread per core
//! for every setup step.

use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

/// The most worker threads one pool starts on a wide machine.
const MAX_WORKERS: usize = 12;

/// The default pool size on this machine.
pub fn worker_count() -> usize {
    std::thread::available_parallelism().map_or(1, |count| count.get().min(MAX_WORKERS))
}

/// Run `task` over disjoint chunks of `items` on a bounded pool.
///
/// Each worker keeps one `init()` state across its chunks, and `task` receives
/// the chunk's starting index in `items`. The chunks are handed out in any
/// order, so a task must write only its own chunk.
pub fn for_each_chunk_mut<T, S, G, F>(
    items: &mut [T],
    chunk_size: usize,
    workers: usize,
    init: G,
    task: F,
) where
    T: Send,
    S: Send,
    G: Fn() -> S + Sync,
    F: Fn(&mut S, usize, &mut [T]) + Sync,
{
    if items.is_empty() {
        return;
    }
    let chunk_size = chunk_size.max(1);
    let chunk_count = items.len().div_ceil(chunk_size);
    let workers = workers.max(1).min(chunk_count);
    if workers == 1 {
        let mut state = init();
        for (index, chunk) in items.chunks_mut(chunk_size).enumerate() {
            task(&mut state, index * chunk_size, chunk);
        }
        return;
    }
    let queue = Mutex::new(
        items
            .chunks_mut(chunk_size)
            .enumerate()
            .map(|(index, chunk)| (index * chunk_size, chunk))
            .collect::<Vec<_>>(),
    );
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut state = init();
                loop {
                    let next = queue.lock().expect("the chunk queue is free").pop();
                    let Some((start, chunk)) = next else {
                        break;
                    };
                    task(&mut state, start, chunk);
                }
            });
        }
    });
}

/// Run `task` once for every index below `count` on a bounded pool.
///
/// Each worker keeps one `init()` state across its indices. The indices are
/// handed out in any order.
pub fn for_each_index<S, G, F>(count: usize, workers: usize, init: G, task: F)
where
    S: Send,
    G: Fn() -> S + Sync,
    F: Fn(&mut S, usize) + Sync,
{
    if count == 0 {
        return;
    }
    let workers = workers.max(1).min(count);
    if workers == 1 {
        let mut state = init();
        for index in 0..count {
            task(&mut state, index);
        }
        return;
    }
    let next = AtomicUsize::new(0);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                let mut state = init();
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    if index >= count {
                        break;
                    }
                    task(&mut state, index);
                }
            });
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn the_worker_count_is_bounded_and_positive() {
        let workers = worker_count();
        assert!((1..=MAX_WORKERS).contains(&workers));
    }

    #[test]
    fn every_chunk_is_visited_once_with_stable_offsets() {
        for workers in [1, 4] {
            let mut values: Vec<usize> = vec![0; 37];
            for_each_chunk_mut(
                &mut values,
                5,
                workers,
                || 0_usize,
                |visited, start, chunk| {
                    for (offset, value) in chunk.iter_mut().enumerate() {
                        *value = start + offset;
                    }
                    *visited += chunk.len();
                },
            );
            assert_eq!(values, (0..37).collect::<Vec<_>>());
        }
    }

    #[test]
    fn every_index_is_visited_once() {
        for workers in [1, 4] {
            let hits: Vec<AtomicUsize> = (0..101).map(|_| AtomicUsize::new(0)).collect();
            let total = AtomicUsize::new(0);
            for_each_index(
                101,
                workers,
                || 0_usize,
                |count, index| {
                    hits[index].fetch_add(1, Ordering::Relaxed);
                    *count += 1;
                    total.fetch_add(1, Ordering::Relaxed);
                },
            );
            assert!(hits.iter().all(|hit| hit.load(Ordering::Relaxed) == 1));
            assert_eq!(total.load(Ordering::Relaxed), 101);
        }
    }

    #[test]
    fn a_wide_machine_gets_more_than_one_worker() {
        let threads = std::thread::available_parallelism().map_or(1, usize::from);
        assert_eq!(worker_count() > 1, threads > 1);
    }

    /// Every worker makes one state. One worker alone is the caller's thread.
    #[test]
    fn each_worker_makes_one_state_on_its_own_thread() {
        let caller = std::thread::current().id();
        for workers in [1, 4] {
            let made = Mutex::new(Vec::new());
            let init = || {
                made.lock()
                    .expect("the list")
                    .push(std::thread::current().id())
            };
            for_each_chunk_mut(&mut [0; 8], 2, workers, init, |_, _, _| {});
            for_each_index(8, workers, init, |_, _| {});
            let made = made.into_inner().expect("the list");
            assert_eq!(made.len(), 2 * workers);
            let on_caller = made.iter().filter(|thread| **thread == caller).count();
            assert_eq!(on_caller, if workers == 1 { 2 } else { 0 });
        }
    }
}
