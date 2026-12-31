//! Bounded stack growth for recursion whose depth comes from untrusted input.
//!
//! [`guarded`] measures how much stack the current segment has consumed by
//! comparing the address of a local variable with the segment base. When the
//! budget is spent, the remaining work continues on one scoped worker thread
//! with a fresh [`SEGMENT_BYTES`] stack and the caller blocks until it
//! finishes. Segments are chained only when a whole segment is consumed, so
//! the thread count is `input stack / SEGMENT_BYTES` rather than one per
//! recursion level, and nothing is spawned for ordinary shallow input.
//!
//! The first guard on a thread budgets only [`INLINE_BYTES`] of the caller's
//! stack because the caller's stack size and current use are unknown.

use std::cell::Cell;
use std::sync::atomic::{AtomicUsize, Ordering};

/// Stack the first guard on a thread allows before moving to a segment.
pub const INLINE_BYTES: usize = 128 * 1024;
/// Reserved size of each worker stack. Pages are committed only when touched.
pub const SEGMENT_BYTES: usize = 32 * 1024 * 1024;
/// Stack kept free in each segment for the work between two guards.
pub const SEGMENT_HEADROOM_BYTES: usize = 2 * 1024 * 1024;

static SEGMENTS_SPAWNED: AtomicUsize = AtomicUsize::new(0);

#[derive(Clone, Copy)]
struct Segment {
    base: usize,
    budget: usize,
}

thread_local! {
    static CURRENT: Cell<Option<Segment>> = const { Cell::new(None) };
}

/// A worker stack segment could not be allocated.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StackExhausted;

impl std::fmt::Display for StackExhausted {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("cannot allocate a stack segment for deeply nested input")
    }
}

impl std::error::Error for StackExhausted {}

/// Total worker stack segments spawned by this process, for diagnostics.
#[must_use]
pub fn segments_spawned() -> usize {
    SEGMENTS_SPAWNED.load(Ordering::Relaxed)
}

struct Restore(Option<Segment>);

impl Drop for Restore {
    fn drop(&mut self) {
        CURRENT.with(|current| current.set(self.0));
    }
}

fn marker() -> usize {
    let local = 0_u8;
    std::ptr::from_ref(&local) as usize
}

fn run_in<R>(segment: Segment, work: impl FnOnce() -> R) -> R {
    let _restore = Restore(CURRENT.with(|current| current.replace(Some(segment))));
    work()
}

/// Runs `work`, continuing on a fresh stack segment when the current one is
/// nearly consumed.
///
/// Call this at each step of a recursion whose depth is not bounded by the
/// caller. Cost without a switch is one thread-local read and a subtraction.
///
/// # Errors
///
/// Returns [`StackExhausted`] when a worker thread cannot be spawned.
pub fn try_guarded<R: Send>(work: impl FnOnce() -> R + Send) -> Result<R, StackExhausted> {
    let here = marker();
    match CURRENT.with(Cell::get) {
        None => Ok(run_in(
            Segment {
                base: here,
                budget: INLINE_BYTES,
            },
            work,
        )),
        Some(segment) if segment.base.abs_diff(here) < segment.budget => Ok(work()),
        Some(_) => std::thread::scope(|scope| {
            let worker = std::thread::Builder::new()
                .name("tsql-stack-segment".to_owned())
                .stack_size(SEGMENT_BYTES)
                .spawn_scoped(scope, move || {
                    run_in(
                        Segment {
                            base: marker(),
                            budget: SEGMENT_BYTES - SEGMENT_HEADROOM_BYTES,
                        },
                        work,
                    )
                })
                .map_err(|_| StackExhausted)?;
            SEGMENTS_SPAWNED.fetch_add(1, Ordering::Relaxed);
            Ok(worker
                .join()
                .unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
        }),
    }
}

/// Like [`try_guarded`] for callers that cannot report an error.
///
/// # Panics
///
/// Panics, as `std::thread::spawn` does, when a worker thread cannot be
/// spawned. Panics from `work` propagate to the caller.
pub fn guarded<R: Send>(work: impl FnOnce() -> R + Send) -> R {
    try_guarded(work).unwrap_or_else(|error| panic!("{error}"))
}

#[cfg(test)]
#[allow(clippy::large_stack_arrays, clippy::semicolon_if_nothing_returned)]
mod tests {
    use super::{guarded, segments_spawned, try_guarded};

    fn recurse(depth: usize) -> usize {
        if depth == 0 {
            return 0;
        }
        let padding = [1_u8; 512];
        guarded(|| recurse(depth - 1) + usize::from(std::hint::black_box(padding)[0] > 0))
    }

    #[test]
    fn deep_recursion_continues_on_segments_on_a_small_stack() {
        let depth = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| recurse(200_000))
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(depth, 200_000);
        assert!(segments_spawned() > 0);
    }

    #[test]
    fn shallow_work_spawns_nothing() {
        let id = std::thread::current().id();
        assert_eq!(
            try_guarded(|| (recurse(8), std::thread::current().id())),
            Ok((8, id))
        );
    }

    #[test]
    fn panics_propagate_and_the_guard_recovers() {
        let result = std::thread::Builder::new()
            .stack_size(256 * 1024)
            .spawn(|| {
                let caught = std::panic::catch_unwind(|| {
                    guarded(|| {
                        let padding = [1_u8; 200 * 1024];
                        std::hint::black_box(&padding);
                        guarded(|| panic!("boom"))
                    })
                });
                (caught.is_err(), recurse(10))
            })
            .unwrap()
            .join()
            .unwrap();
        assert_eq!(result, (true, 10));
    }
}
