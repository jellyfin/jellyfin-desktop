//! The playback state machine the web client sees (port of
//! `PlayerComponent::updatePlaybackState`), kept free of mpv and Tauri so the
//! transitions can be tested. `events.rs` feeds it mpv property changes and
//! turns the returned [`StateUpdate`] into `player:*` events.

use serde_json::{json, Value};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Finished,
    Canceled,
    Error,
    Paused,
    Playing,
    Buffering,
}

impl State {
    pub fn name(self) -> &'static str {
        match self {
            State::Finished => "finished",
            State::Canceled => "canceled",
            State::Error => "error",
            State::Paused => "paused",
            State::Playing => "playing",
            State::Buffering => "buffering",
        }
    }
}

/// Why mpv ended a file, as far as the state machine cares.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndReason {
    Eof,
    Stop,
    Error,
}

impl EndReason {
    /// `None` for a playlist that mpv replaced with its entries: it goes on
    /// with the first of those, so nothing has ended for the web client.
    pub fn from_mpv(reason: libmpv2_sys::mpv_end_file_reason) -> Option<Self> {
        match reason {
            libmpv2_sys::mpv_end_file_reason_MPV_END_FILE_REASON_REDIRECT => None,
            libmpv2_sys::mpv_end_file_reason_MPV_END_FILE_REASON_ERROR => Some(Self::Error),
            libmpv2_sys::mpv_end_file_reason_MPV_END_FILE_REASON_STOP => Some(Self::Stop),
            _ => Some(Self::Eof),
        }
    }
}

/// What changed after re-evaluating the state.
#[derive(Debug, Default, Clone, PartialEq)]
pub struct StateUpdate {
    /// (new, old) when the state changed.
    pub transition: Option<(State, State)>,
    /// Buffering progress to report (only while buffering, only when it changed).
    pub buffering_percent: Option<i64>,
    /// Whether video is now actively showing on screen, when that changed.
    pub video_active: Option<bool>,
}

/// Minimum interval between position reports; mpv reports every frame but the
/// web client only needs the ~4 Hz an HTML5 video element gives it.
pub const POSITION_INTERVAL: Duration = Duration::from_millis(200);

/// Files may end somewhat before the length their container claims, e.g. when a
/// subtitle track is longer than the film. Only more than both of these counts
/// as ending early.
const EARLY_END_SECS: f64 = 30.0;
const EARLY_END_SHARE: f64 = 0.05;

pub struct Tracker {
    pub state: State,
    pub paused: bool,
    pub playback_active: bool,
    pub in_playback: bool,
    pub playback_canceled: bool,
    pub playback_error: String,
    pub buffering_percentage: i64,
    last_buffering_percentage: i64,
    pub window_visible: bool,
    video_playback_active: bool,
    last_position: f64,
    last_position_emit: Instant,
    /// Newest position and the length of the current file, in seconds.
    position: f64,
    pub duration: f64,
    pub buffering_since: Instant,
}

impl Default for Tracker {
    fn default() -> Self {
        Self::new()
    }
}

impl Tracker {
    pub fn new() -> Self {
        Self {
            state: State::Finished,
            paused: false,
            playback_active: false,
            in_playback: false,
            playback_canceled: false,
            playback_error: String::new(),
            buffering_percentage: 100,
            last_buffering_percentage: -1,
            window_visible: false,
            video_playback_active: false,
            last_position: 0.0,
            last_position_emit: Instant::now(),
            position: 0.0,
            duration: 0.0,
            buffering_since: Instant::now(),
        }
    }

    pub fn start_file(&mut self) {
        self.in_playback = true;
        self.position = 0.0;
        self.duration = 0.0;
    }

    pub fn end_file(&mut self, reason: EndReason) {
        self.in_playback = false;
        self.playback_canceled = false;
        self.playback_error.clear();
        match reason {
            // The caller may replace this with mpv's own message.
            EndReason::Error => self.playback_error = "playback error".into(),
            EndReason::Stop => self.playback_canceled = true,
            EndReason::Eof => {}
        }
    }

    /// mpv also reports the end of the file when it lost the connection. Returns
    /// true if a file that ends now is far from its real end. `seek_target`
    /// (seconds) is the last seek, whose position may not have been reported.
    pub fn ended_early(&self, seek_target: Option<f64>) -> bool {
        let left = self.duration - self.position.max(seek_target.unwrap_or(0.0));
        left > EARLY_END_SECS && left > self.duration * EARLY_END_SHARE
    }

    /// Decides whether a position report is due: big jumps (seeks) go through
    /// at once, small advances at most every [`POSITION_INTERVAL`]. Returns the
    /// position in milliseconds to report.
    pub fn position_update(&mut self, pos: f64, now: Instant) -> Option<u64> {
        self.position = pos;
        let delta = (pos - self.last_position).abs();
        let jumped = delta > 1.0;
        let due = now.duration_since(self.last_position_emit) >= POSITION_INTERVAL;
        if delta > 0.015 && (jumped || due) {
            self.last_position = pos;
            self.last_position_emit = now;
            Some((pos * 1000.0).max(0.0) as u64)
        } else {
            None
        }
    }

    fn next_state(&mut self) -> State {
        if self.in_playback {
            if self.paused {
                State::Paused
            } else if self.playback_active {
                State::Playing
            } else {
                if self.buffering_percentage == 100 {
                    self.buffering_percentage = 0;
                }
                State::Buffering
            }
        } else if !self.playback_error.is_empty() {
            State::Error
        } else if self.playback_canceled {
            State::Canceled
        } else {
            State::Finished
        }
    }

    /// Re-evaluates the state from the flags and reports what changed.
    pub fn update(&mut self, now: Instant) -> StateUpdate {
        let mut out = StateUpdate::default();
        let new_state = self.next_state();
        if new_state != self.state {
            if new_state == State::Buffering {
                self.last_buffering_percentage = -1;
                self.buffering_since = now;
            }
            out.transition = Some((new_state, self.state));
            self.state = new_state;
        }

        if self.state == State::Buffering && self.last_buffering_percentage != self.buffering_percentage {
            out.buffering_percent = Some(self.buffering_percentage);
        }
        self.last_buffering_percentage = self.buffering_percentage;

        let video_active = self.state == State::Playing && self.window_visible;
        if video_active != self.video_playback_active {
            self.video_playback_active = video_active;
            out.video_active = Some(video_active);
        }
        out
    }
}

/// Minimum interval between buffered-range reports.
pub const RANGES_INTERVAL: Duration = Duration::from_millis(750);
/// Interval for changes too small to see on the seek bar.
pub const RANGES_INTERVAL_SMALL: Duration = Duration::from_secs(3);
/// Bounds moving less than this (one second, in ticks) count as a small change.
const RANGES_SMALL_TICKS: i64 = 10_000_000;

/// Decides when the buffered ranges are reported. mpv reports its cache state
/// several times a second; unchanged ranges are dropped, changes are rate
/// limited, and the newest state is kept until it was delivered.
#[derive(Debug, Default)]
pub struct RangeReporter {
    /// Newest cache state (JSON) that was not dealt with yet.
    latest: Option<String>,
    /// When a cache state was last parsed; `poll` runs for every mpv event.
    parsed: Option<Instant>,
    reported: Option<(Instant, Vec<Value>)>,
}

impl RangeReporter {
    /// New cache state from mpv. Returns the ranges to report now, if any.
    pub fn offer(&mut self, json_text: &str, now: Instant) -> Option<Vec<Value>> {
        self.latest = Some(json_text.to_string());
        self.poll(now)
    }

    /// Call regularly: returns ranges that were held back and are due now.
    pub fn poll(&mut self, now: Instant) -> Option<Vec<Value>> {
        let latest = self.latest.as_deref()?;
        if self.parsed.is_some_and(|at| now.duration_since(at) < RANGES_INTERVAL) {
            return None;
        }
        self.parsed = Some(now);
        let ranges = cache_ranges(latest);
        if let Some((at, reported)) = &self.reported {
            if ranges == *reported {
                self.latest = None;
                return None;
            }
            if now.duration_since(*at) < RANGES_INTERVAL_SMALL && is_small_change(reported, &ranges) {
                return None;
            }
        }
        self.latest = None;
        self.reported = Some((now, ranges.clone()));
        Some(ranges)
    }

    /// Another file: forget everything, report its first ranges at once.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

fn is_small_change(old: &[Value], new: &[Value]) -> bool {
    let bound = |range: &Value, key: &str| range.get(key).and_then(Value::as_i64).unwrap_or(0);
    old.len() == new.len()
        && old.iter().zip(new).all(|(o, n)| {
            ["start", "end"].iter().all(|key| (bound(o, key) - bound(n, key)).abs() < RANGES_SMALL_TICKS)
        })
}

/// mpv's `demuxer-cache-state` seekable ranges as Jellyfin ticks (100 ns).
pub fn cache_ranges(json_text: &str) -> Vec<Value> {
    const TICKS_PER_SECOND: f64 = 10_000_000.0;
    let parsed: Value = serde_json::from_str(json_text).unwrap_or(Value::Null);
    parsed
        .get("seekable-ranges")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|r| {
                    let start = r.get("start").and_then(Value::as_f64).unwrap_or(0.0);
                    let end = r.get("end").and_then(Value::as_f64).unwrap_or(0.0);
                    json!({
                        "start": (start * TICKS_PER_SECOND) as i64,
                        "end": (end * TICKS_PER_SECOND) as i64
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
#[path = "state_tests.rs"]
mod tests;
