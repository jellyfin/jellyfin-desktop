//! The ordered queue between the UI thread and the player worker thread.
//! Commands run strictly in the order they were issued, with one exception: a
//! newer seek replaces an older one that has not run yet.

use parking_lot::{Condvar, Mutex};
use std::collections::VecDeque;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// An absolute seek; only the newest one matters.
    Seek,
    /// Does not care about, nor affect, the seek target (volume, pause, queries).
    Neutral,
    /// Changes what is playing: seeks on either side must not be merged.
    Barrier,
}

pub struct OrderedQueue<J> {
    jobs: Mutex<VecDeque<(Kind, J)>>,
    available: Condvar,
}

impl<J> Default for OrderedQueue<J> {
    fn default() -> Self {
        Self { jobs: Mutex::new(VecDeque::new()), available: Condvar::new() }
    }
}

impl<J> OrderedQueue<J> {
    /// Appends a job. Returns the older seek it made obsolete, if any, so the
    /// caller can still answer whoever is waiting for it.
    pub fn push(&self, kind: Kind, job: J) -> Option<J> {
        let mut jobs = self.jobs.lock();
        let superseded = if kind == Kind::Seek { Self::take_obsolete_seek(&mut jobs) } else { None };
        jobs.push_back((kind, job));
        drop(jobs);
        self.available.notify_one();
        superseded
    }

    fn take_obsolete_seek(jobs: &mut VecDeque<(Kind, J)>) -> Option<J> {
        let index = jobs.iter().rposition(|(kind, _)| *kind != Kind::Neutral)?;
        if jobs[index].0 != Kind::Seek {
            return None;
        }
        jobs.remove(index).map(|(_, job)| job)
    }

    /// Waits for the next job.
    pub fn pop(&self) -> J {
        let mut jobs = self.jobs.lock();
        loop {
            if let Some((_, job)) = jobs.pop_front() {
                return job;
            }
            self.available.wait(&mut jobs);
        }
    }
}

#[cfg(test)]
#[path = "queue_tests.rs"]
mod tests;
