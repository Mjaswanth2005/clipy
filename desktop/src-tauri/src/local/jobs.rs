//! Takes being recorded or processed.
//!
//! Processing is one take at a time, in the order they were made, but a new
//! take does not wait for that: it records, and pastes the words it heard
//! live, while the one before it finishes. Until 2026-12-28 the talk key did
//! nothing for the 4 to 5 seconds a Show take took to finish.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use parking_lot::{Mutex, MutexGuard};

struct Job {
    dir: PathBuf,
    cancel: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Jobs {
    /// Oldest first.
    jobs: Mutex<Vec<Job>>,
    /// Held by the take that is being processed.
    turn: Mutex<()>,
    /// The take whose audio the live engines hold (`live_stt`, `model_ahead`).
    /// They have room for one.
    live: Mutex<Option<PathBuf>>,
}

impl Jobs {
    /// Adds the take in `dir`. A new take is refused only while another one
    /// still records; a retry waits until nothing else is there.
    pub(super) fn add(&self, dir: &Path, new_take: bool, sealed: impl Fn(&Path) -> bool) -> Option<Arc<AtomicBool>> {
        let mut jobs = self.jobs.lock();
        let free = if new_take {
            jobs.iter().all(|job| job.dir != dir && (sealed(&job.dir) || job.cancel.load(Ordering::SeqCst)))
        } else {
            jobs.is_empty()
        };
        if !free {
            return None;
        }
        let cancel = Arc::new(AtomicBool::new(false));
        jobs.push(Job { dir: dir.to_path_buf(), cancel: cancel.clone() });
        Some(cancel)
    }

    pub(super) fn remove(&self, dir: &Path) {
        self.jobs.lock().retain(|job| job.dir != dir);
    }

    /// Whether any take is recorded or processed.
    pub(super) fn busy(&self) -> bool {
        !self.jobs.lock().is_empty()
    }

    pub(super) fn has(&self, dir: &Path) -> bool {
        self.jobs.lock().iter().any(|job| job.dir == dir)
    }

    /// The take that was started last.
    pub(super) fn newest(&self) -> Option<PathBuf> {
        self.jobs.lock().last().map(|job| job.dir.clone())
    }

    /// Marks the take in `dir` as cancelled; false when it is not here.
    pub(super) fn cancel(&self, dir: &Path) -> bool {
        let jobs = self.jobs.lock();
        let job = jobs.iter().find(|job| job.dir == dir);
        if let Some(job) = job {
            job.cancel.store(true, Ordering::SeqCst);
        }
        job.is_some()
    }

    /// Waits for the takes before this one. `None` once it was cancelled.
    /// `waiting` runs between tries.
    pub(super) fn turn(&self, dir: &Path, cancel: &AtomicBool, mut waiting: impl FnMut()) -> Option<MutexGuard<'_, ()>> {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return None;
            }
            let first = self.jobs.lock().first().is_none_or(|job| job.dir == dir);
            if first {
                if let Some(turn) = self.turn.try_lock() {
                    return Some(turn);
                }
            }
            waiting();
            std::thread::sleep(std::time::Duration::from_millis(25));
        }
    }

    /// Gives the live engines to the take in `dir`; false while an earlier
    /// take still needs them.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn take_live(&self, dir: &Path) -> bool {
        let mut live = self.live.lock();
        if live.is_some() {
            return false;
        }
        *live = Some(dir.to_path_buf());
        true
    }

    /// Whether what the live engines heard is this take's.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn owns_live(&self, dir: &Path) -> bool {
        self.live.lock().as_deref() == Some(dir)
    }

    /// This take no longer needs the live engines. `stop` runs before another
    /// take can have them, and only when they were this one's.
    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    pub(super) fn release_live(&self, dir: &Path, stop: impl FnOnce()) {
        let mut live = self.live.lock();
        if live.as_deref() == Some(dir) {
            stop();
            *live = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "/a";
    const B: &str = "/b";

    #[test]
    fn a_new_take_starts_while_the_last_one_is_processed() {
        let jobs = Jobs::default();
        let (a, b) = (Path::new(A), Path::new(B));
        assert!(jobs.add(a, true, |_| false).is_some());
        assert!(jobs.add(b, true, |_| false).is_none(), "the first still records");
        assert!(jobs.add(b, false, |_| true).is_none(), "a retry waits for everything");
        assert!(jobs.add(b, true, |_| true).is_some());
        assert_eq!(jobs.newest().as_deref(), Some(b));
        jobs.remove(a);
        assert!(jobs.busy() && jobs.has(b) && !jobs.has(a));
        jobs.remove(b);
        assert!(!jobs.busy());
        assert!(jobs.add(a, false, |_| true).is_some());
    }

    #[test]
    fn cancelling_one_take_leaves_the_other_alone() {
        let jobs = Jobs::default();
        let first = jobs.add(Path::new(A), true, |_| true).unwrap();
        let second = jobs.add(Path::new(B), true, |_| true).unwrap();
        assert!(jobs.cancel(Path::new(B)));
        assert!(second.load(Ordering::SeqCst) && !first.load(Ordering::SeqCst));
        assert!(jobs.turn(Path::new(B), &second, || ()).is_none(), "it does not wait for its turn");
        assert!(!jobs.cancel(Path::new("/c")));
    }

    #[test]
    fn takes_are_processed_one_at_a_time_in_order() {
        let jobs = Arc::new(Jobs::default());
        let first = jobs.add(Path::new(A), true, |_| true).unwrap();
        let second = jobs.add(Path::new(B), true, |_| true).unwrap();
        // The second asks before the first has begun.
        let order = Arc::new(Mutex::new(Vec::new()));
        let (their_jobs, their_order) = (jobs.clone(), order.clone());
        let later = std::thread::spawn(move || {
            let _turn = their_jobs.turn(Path::new(B), &second, || ()).unwrap();
            their_order.lock().push(B);
        });
        std::thread::sleep(std::time::Duration::from_millis(60));
        {
            let _turn = jobs.turn(Path::new(A), &first, || ()).unwrap();
            order.lock().push(A);
        }
        jobs.remove(Path::new(A));
        later.join().unwrap();
        assert_eq!(*order.lock(), [A, B]);
    }

    #[test]
    fn a_take_that_ends_never_stops_the_next_ones_live_words() {
        let jobs = Jobs::default();
        let (a, b) = (Path::new(A), Path::new(B));
        assert!(jobs.take_live(a));
        assert!(!jobs.take_live(b), "still the first one's");
        let mut stopped = 0;
        jobs.release_live(b, || stopped += 1);
        jobs.release_live(a, || stopped += 1);
        assert_eq!(stopped, 1);
        assert!(jobs.take_live(b) && jobs.owns_live(b));
        jobs.release_live(a, || stopped += 1);
        assert_eq!(stopped, 1, "the first one's end leaves it running");
        assert!(jobs.owns_live(b));
    }
}
