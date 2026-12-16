//! Background writer for the two settings files, so that changing a setting
//! does not cost the UI thread a synchronous file write.
//!
//! Callers queue complete snapshots; only the newest one per file is kept, so
//! a burst of changes ends up as one or two writes. A lone change is written
//! right away (there is no debounce delay before it), which keeps the window
//! in which a crash could lose it down to the write itself.
//!
//! Every write happens under `Shared::io`, whoever does it. `flush` therefore
//! waits for a write in progress and then writes what is left on the calling
//! thread; it works at process exit whatever state the worker is in.

use anyhow::{Context, Result};
use parking_lot::{Condvar, Mutex};
use serde_json::Value;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use tracing::warn;

/// Minimum time between two background writes; changes in between coalesce.
const MIN_INTERVAL: Duration = Duration::from_millis(100);

/// Which of the two files a snapshot belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Target {
    Conf,
    Storage,
}

const TARGETS: [Target; 2] = [Target::Conf, Target::Storage];

#[derive(Default)]
struct Queue {
    snapshots: [Option<Value>; 2],
    /// A snapshot was queued since the worker last looked. A snapshot whose
    /// write failed stays queued without this, so the worker does not spin on
    /// it; the next change or flush retries it.
    wanted: bool,
    closed: bool,
}

struct Shared {
    paths: [PathBuf; 2],
    io: Mutex<()>,
    queue: Mutex<Queue>,
    wake: Condvar,
}

impl Shared {
    /// Writes everything queued, in the calling thread.
    fn drain(&self) {
        let _io = self.io.lock();
        for target in TARGETS {
            let i = target as usize;
            let Some(snapshot) = self.queue.lock().snapshots[i].take() else { continue };
            if let Err(e) = write_json(&self.paths[i], &snapshot, target) {
                warn!("saving settings failed: {e:#}");
                // Keep it for the next attempt unless a newer one arrived.
                self.queue.lock().snapshots[i].get_or_insert(snapshot);
            }
        }
    }

    fn run(&self) {
        loop {
            {
                let mut q = self.queue.lock();
                while !q.wanted && !q.closed {
                    self.wake.wait(&mut q);
                }
                if q.closed {
                    return;
                }
                q.wanted = false;
            }
            self.drain();
            let next = Instant::now() + MIN_INTERVAL;
            let mut q = self.queue.lock();
            while !q.closed && !self.wake.wait_until(&mut q, next).timed_out() {}
        }
    }
}

/// Handle that writes pending changes without holding the settings lock.
#[derive(Clone)]
pub struct Flusher(Arc<Shared>);

impl Flusher {
    /// Returns once everything queued before the call is on disk (or its
    /// write has failed and was logged).
    pub fn flush(&self) {
        self.0.drain();
    }
}

pub struct Writer {
    shared: Arc<Shared>,
    worker: Option<JoinHandle<()>>,
}

impl Writer {
    pub fn new(conf_path: PathBuf, storage_path: PathBuf) -> Self {
        Self {
            shared: Arc::new(Shared {
                paths: [conf_path, storage_path],
                io: Mutex::new(()),
                queue: Mutex::new(Queue::default()),
                wake: Condvar::new(),
            }),
            worker: None,
        }
    }

    pub fn path(&self, target: Target) -> &Path {
        &self.shared.paths[target as usize]
    }

    pub fn flusher(&self) -> Flusher {
        Flusher(self.shared.clone())
    }

    /// Writes `snapshot` before returning.
    pub fn write_now(&self, target: Target, snapshot: &Value) -> Result<()> {
        let _io = self.shared.io.lock();
        // Anything queued earlier is older than this snapshot.
        self.shared.queue.lock().snapshots[target as usize] = None;
        write_json(self.path(target), snapshot, target)
    }

    /// Hands `snapshot` to the worker thread, replacing an unwritten older one.
    pub fn queue(&mut self, target: Target, snapshot: Value) {
        let replaced = {
            let mut q = self.shared.queue.lock();
            q.wanted = true;
            q.snapshots[target as usize].replace(snapshot)
        };
        drop(replaced);
        if self.worker.is_none() {
            let shared = self.shared.clone();
            match std::thread::Builder::new().name("settings-writer".into()).spawn(move || shared.run()) {
                Ok(handle) => self.worker = Some(handle),
                Err(e) => {
                    warn!("could not start the settings writer: {e}");
                    self.shared.drain();
                }
            }
        }
        self.shared.wake.notify_one();
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.shared.queue.lock().closed = true;
        self.shared.wake.notify_one();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
        self.shared.drain();
    }
}

/// Replaces `path` atomically: readers see the old or the new file, never a
/// partial one. The conf is pretty-printed because people edit it by hand.
fn write_json(path: &Path, value: &Value, target: Target) -> Result<()> {
    let text = match target {
        Target::Conf => serde_json::to_string_pretty(value)?,
        Target::Storage => serde_json::to_string(value)?,
    };
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, text).with_context(|| format!("write {}", tmp.display()))?;
    fs::rename(&tmp, path).with_context(|| format!("rename to {}", path.display()))?;
    Ok(())
}
