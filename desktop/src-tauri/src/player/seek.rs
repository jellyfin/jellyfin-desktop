//! Turns a stream of seek requests into mpv seeks. A lone seek is exact right
//! away. While one is still running, further requests become fast keyframe
//! seeks (mpv lets those cancel an exact seek in progress), and once mpv has
//! shown a frame one exact seek goes to the newest target, so playback always
//! ends up at exactly the requested position.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Precision {
    Exact,
    Keyframe,
}

impl Precision {
    /// The flags of mpv's `seek` command.
    pub fn flags(self) -> &'static str {
        match self {
            Precision::Exact => "absolute+exact",
            Precision::Keyframe => "absolute+keyframes",
        }
    }
}

#[derive(Debug, Default)]
enum Phase {
    #[default]
    Idle,
    /// A lone exact seek is running.
    Single,
    /// The last seek sent was a preview; the exact one to `target` is still due.
    Preview { target_ms: i64 },
    /// The exact seek that ends a scrub is running.
    Settling { target_ms: i64 },
}

#[derive(Debug, Default)]
pub struct SeekGate {
    phase: Phase,
    last_target: Option<i64>,
}

impl SeekGate {
    /// A new seek request; returns how to send it to mpv.
    pub fn request(&mut self, target_ms: i64) -> Precision {
        self.last_target = Some(target_ms);
        if matches!(self.phase, Phase::Idle) {
            self.phase = Phase::Single;
            Precision::Exact
        } else {
            self.phase = Phase::Preview { target_ms };
            Precision::Keyframe
        }
    }

    /// mpv resumed output after a seek. Returns the target of the exact seek
    /// that is now due, if any.
    pub fn restarted(&mut self) -> Option<i64> {
        if let Phase::Preview { target_ms } = self.phase {
            self.phase = Phase::Settling { target_ms };
            Some(target_ms)
        } else {
            self.phase = Phase::Idle;
            None
        }
    }

    /// The seek was rejected, or the file changed: nothing is due any more.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Where the last seek in the current file went (ms).
    pub fn last_target(&self) -> Option<i64> {
        self.last_target
    }

    /// The position (seconds) to report to the UI for mpv's `actual` one.
    /// Previews land on a keyframe before the target; reporting that would
    /// make the seek bar jump back and forth.
    pub fn reported_position(&self, actual: f64) -> f64 {
        match self.phase {
            Phase::Preview { target_ms } | Phase::Settling { target_ms } => target_ms as f64 / 1000.0,
            Phase::Idle | Phase::Single => actual,
        }
    }
}

#[cfg(test)]
#[path = "seek_tests.rs"]
mod tests;
