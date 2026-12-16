//! Windows media integration: System Media Transport Controls (media keys,
//! the volume flyout's now-playing card) via `souvlaki`, driven from a
//! dedicated thread because the controls are bound to the window.
//! Port of the SMTC half of `TaskbarComponentWin`.

use crate::input;
use crate::settings;
use serde_json::Value;
use souvlaki::{MediaControlEvent, MediaControls, MediaMetadata, MediaPlayback, MediaPosition, PlatformConfig};
use std::sync::mpsc::{channel, Sender};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter, Manager};
use tracing::{debug, info, warn};

#[derive(Debug, PartialEq)]
enum Cmd {
    Playback(MediaPlayback),
    Metadata {
        title: String,
        artist: String,
        album: String,
        duration_ms: i64,
        cover_url: Option<String>,
    },
    Position(i64),
}

/// A position this close to what the controls already show is not sent.
const POSITION_TOLERANCE: Duration = Duration::from_millis(1000);
/// Microsoft asks for a timeline update about every five seconds while playing.
const POSITION_REFRESH: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PlayState {
    Playing,
    Paused,
    Stopped,
}

/// Decides which updates are worth a round trip to the media controls. The web
/// client reports the position several times a second, while Windows advances
/// the shown position of a playing item by itself.
#[derive(Debug, Default)]
struct Timeline {
    state: Option<PlayState>,
    /// Position last sent for the current item, and when.
    shown: Option<(Duration, Instant)>,
}

impl Timeline {
    /// The position the controls show at `now`.
    fn shown_at(&self, now: Instant) -> Option<Duration> {
        let (position, sent) = self.shown?;
        match self.state {
            Some(PlayState::Playing) => Some(position + now.saturating_duration_since(sent)),
            _ => Some(position),
        }
    }

    fn send(&mut self, position: Option<Duration>, now: Instant) -> MediaPlayback {
        self.shown = position.map(|p| (p, now));
        let progress = position.map(MediaPosition);
        match self.state {
            Some(PlayState::Playing) => MediaPlayback::Playing { progress },
            Some(PlayState::Paused) => MediaPlayback::Paused { progress },
            _ => MediaPlayback::Stopped,
        }
    }

    /// Returns the update to send for a new playback state, if it is new.
    fn on_state(&mut self, playback: &MediaPlayback, now: Instant) -> Option<MediaPlayback> {
        let state = match playback {
            MediaPlayback::Playing { .. } => PlayState::Playing,
            MediaPlayback::Paused { .. } => PlayState::Paused,
            MediaPlayback::Stopped => PlayState::Stopped,
        };
        if self.state == Some(state) {
            return None;
        }
        // Carry the position over a pause or resume; the state alone would
        // put the timeline back to the start until the next position report.
        let position = self.shown_at(now).filter(|_| state != PlayState::Stopped);
        self.state = Some(state);
        Some(self.send(position, now))
    }

    /// Returns the update to send for a reported position, if it is needed.
    fn on_position(&mut self, position: Duration, now: Instant) -> Option<MediaPlayback> {
        let playing = match self.state {
            Some(PlayState::Playing) => true,
            Some(PlayState::Paused) => false,
            _ => return None,
        };
        if let (Some((_, sent)), Some(shown)) = (self.shown, self.shown_at(now)) {
            let fresh = !playing || now.saturating_duration_since(sent) < POSITION_REFRESH;
            let tolerance = if playing { POSITION_TOLERANCE } else { Duration::ZERO };
            if fresh && position.abs_diff(shown) <= tolerance {
                return None;
            }
        }
        Some(self.send(Some(position), now))
    }
}

pub struct MediaKeys {
    tx: Sender<Cmd>,
}

/// Starts the SMTC thread. `hwnd` is the main window handle.
pub fn start(app: &AppHandle, hwnd: isize) -> Option<MediaKeys> {
    let enabled = app
        .try_state::<settings::commands::SettingsState>()
        .map(|s| s.lock().bool(settings::SECTION_MAIN, "enableWindowsMediaIntegration"))
        .unwrap_or(true);
    if !enabled {
        info!("Windows media integration disabled by settings");
        return None;
    }

    let (tx, rx) = channel::<Cmd>();
    let handle = app.clone();
    let spawned = std::thread::Builder::new().name("smtc".into()).spawn(move || {
        let config = PlatformConfig {
            dbus_name: "jellyfin-desktop",
            display_name: "Jellyfin Desktop",
            hwnd: Some(hwnd as *mut std::ffi::c_void),
        };
        let mut controls = match MediaControls::new(config) {
            Ok(c) => c,
            Err(e) => {
                warn!("SystemMediaTransportControls unavailable: {e:?}");
                return;
            }
        };
        let events_app = handle.clone();
        if let Err(e) = controls.attach(move |event| on_event(&events_app, event)) {
            warn!("SMTC attach failed: {e:?}");
            return;
        }
        info!("SystemMediaTransportControls initialized");
        let _ = controls.set_playback(MediaPlayback::Stopped);

        let mut timeline = Timeline::default();
        let mut last_metadata = None;
        while let Ok(cmd) = rx.recv() {
            match cmd {
                Cmd::Playback(p) => {
                    if let Some(p) = timeline.on_state(&p, Instant::now()) {
                        if let Err(e) = controls.set_playback(p) {
                            debug!("SMTC set_playback: {e:?}");
                            timeline.shown = None;
                        }
                    }
                }
                Cmd::Position(ms) => {
                    let position = Duration::from_millis(ms.max(0) as u64);
                    if let Some(p) = timeline.on_position(position, Instant::now()) {
                        let _ = controls.set_playback(p);
                    }
                }
                Cmd::Metadata { .. } => {
                    // A new item: whatever position is shown belongs to the old one.
                    timeline.shown = None;
                    if last_metadata.as_ref() == Some(&cmd) {
                        continue;
                    }
                    last_metadata = match set_controls_metadata(&mut controls, &cmd) {
                        Ok(()) => Some(cmd),
                        Err(e) => {
                            debug!("SMTC set_metadata: {e:?}");
                            None
                        }
                    };
                }
            }
        }
    });
    match spawned {
        Ok(_) => Some(MediaKeys { tx }),
        Err(e) => {
            warn!("could not start SMTC thread: {e}");
            None
        }
    }
}

fn set_controls_metadata(controls: &mut MediaControls, cmd: &Cmd) -> Result<(), souvlaki::Error> {
    let Cmd::Metadata { title, artist, album, duration_ms, cover_url } = cmd else { return Ok(()) };
    controls.set_metadata(MediaMetadata {
        title: Some(title.as_str()),
        // Sent even when empty: souvlaki keeps the previous item's for None.
        artist: Some(artist.as_str()),
        album: Some(album.as_str()),
        cover_url: cover_url.as_deref(),
        duration: if *duration_ms > 0 { Some(Duration::from_millis(*duration_ms as u64)) } else { None },
    })
}

fn on_event(app: &AppHandle, event: MediaControlEvent) {
    debug!("SMTC event: {event:?}");
    match event {
        MediaControlEvent::Play | MediaControlEvent::Pause | MediaControlEvent::Toggle => {
            input::send_action(app, "play_pause")
        }
        MediaControlEvent::Next => input::send_action(app, "next"),
        MediaControlEvent::Previous => input::send_action(app, "previous"),
        MediaControlEvent::Stop => input::send_action(app, "stop"),
        MediaControlEvent::Seek(souvlaki::SeekDirection::Forward) => input::send_action(app, "seek_forward"),
        MediaControlEvent::Seek(souvlaki::SeekDirection::Backward) => input::send_action(app, "seek_backward"),
        MediaControlEvent::SetPosition(MediaPosition(pos)) => {
            let _ = app.emit("input:positionSeek", (pos.as_millis() as i64,));
        }
        MediaControlEvent::SetVolume(v) => {
            let _ = app.emit("input:volumeChanged", ((v * 100.0).round() as i64,));
        }
        MediaControlEvent::Raise => crate::window::window_raise(app.clone()),
        MediaControlEvent::Quit => app.exit(0),
        _ => {}
    }
}

fn keys(app: &AppHandle) -> Option<Sender<Cmd>> {
    app.try_state::<MediaKeysState>()
        .and_then(|s| s.lock().as_ref().map(|k| k.tx.clone()))
}

pub type MediaKeysState = parking_lot::Mutex<Option<MediaKeys>>;

/// `state` is the web client's PlaybackState name: Playing, Paused, Stopped.
pub fn on_playback_state(app: &AppHandle, state: &str) {
    let Some(tx) = keys(app) else { return };
    let playback = match state {
        "Playing" => MediaPlayback::Playing { progress: None },
        "Paused" => MediaPlayback::Paused { progress: None },
        _ => MediaPlayback::Stopped,
    };
    let _ = tx.send(Cmd::Playback(playback));
}

pub fn on_position(app: &AppHandle, position_ms: i64) {
    if let Some(tx) = keys(app) {
        let _ = tx.send(Cmd::Position(position_ms));
    }
}

fn join_strings(v: Option<&Value>) -> String {
    v.and_then(Value::as_array)
        .map(|a| a.iter().filter_map(Value::as_str).collect::<Vec<_>>().join(", "))
        .unwrap_or_default()
}

/// `item` is a Jellyfin BaseItemDto (NowPlayingItem); `cover_url` an optional
/// local `file://` URL prepared by the player.
pub fn on_metadata(app: &AppHandle, item: &Value) {
    set_metadata(app, item, None);
}

pub fn set_metadata(app: &AppHandle, item: &Value, cover_url: Option<String>) {
    let Some(tx) = keys(app) else { return };
    let s = |k: &str| item.get(k).and_then(Value::as_str).unwrap_or("").to_string();
    let mut title = s("Name");
    let mut artist = join_strings(item.get("Artists"));
    if artist.is_empty() {
        artist = s("AlbumArtist");
    }
    let mut album = s("Album");
    if s("Type") == "Episode" {
        let series = s("SeriesName");
        if !series.is_empty() {
            let season = item.get("ParentIndexNumber").and_then(Value::as_i64);
            let episode = item.get("IndexNumber").and_then(Value::as_i64);
            let code = match (season, episode) {
                (Some(se), Some(ep)) => format!("S{se}:E{ep} - "),
                _ => String::new(),
            };
            title = format!("{code}{title}");
            if artist.is_empty() {
                artist = series.clone();
            }
            if album.is_empty() {
                album = series;
            }
        }
    }
    let duration_ms = item.get("RunTimeTicks").and_then(Value::as_i64).unwrap_or(0) / 10_000;
    let _ = tx.send(Cmd::Metadata { title, artist, album, duration_ms, cover_url });
}

#[cfg(test)]
mod tests {
    use super::*;

    const PLAYING: MediaPlayback = MediaPlayback::Playing { progress: None };
    const PAUSED: MediaPlayback = MediaPlayback::Paused { progress: None };

    fn ms(v: u64) -> Duration {
        Duration::from_millis(v)
    }
    fn at(v: u64) -> Option<MediaPosition> {
        Some(MediaPosition(ms(v)))
    }

    #[test]
    fn positions_windows_extrapolates_itself_are_not_sent() {
        let t0 = Instant::now();
        let mut t = Timeline::default();
        assert_eq!(t.on_position(ms(5), t0), None, "nothing is playing");
        assert_eq!(t.on_state(&PLAYING, t0), Some(PLAYING));
        assert_eq!(t.on_position(ms(10_000), t0), Some(MediaPlayback::Playing { progress: at(10_000) }));
        for i in 1..10 {
            assert_eq!(t.on_position(ms(10_000 + i * 500), t0 + ms(i * 500)), None, "{i}");
        }
        // refreshed after five seconds
        assert!(t.on_position(ms(15_000), t0 + ms(5000)).is_some());
        // seeks in both directions go out at once
        assert!(t.on_position(ms(60_000), t0 + ms(5100)).is_some());
        assert!(t.on_position(ms(20_000), t0 + ms(5200)).is_some());
        // stalled playback (buffering) falls behind the extrapolation
        assert_eq!(t.on_position(ms(20_000), t0 + ms(6000)), None);
        assert!(t.on_position(ms(20_000), t0 + ms(6300)).is_some());
    }

    #[test]
    fn repeated_states_are_dropped_and_pausing_keeps_the_position() {
        let t0 = Instant::now();
        let mut t = Timeline::default();
        t.on_state(&PLAYING, t0);
        assert_eq!(t.on_state(&PLAYING, t0), None);
        t.on_position(ms(1000), t0);
        assert_eq!(t.on_state(&PAUSED, t0 + ms(300)), Some(MediaPlayback::Paused { progress: at(1300) }));
        assert_eq!(t.on_state(&PAUSED, t0 + ms(400)), None);
        // paused: the same position is never repeated, any other is shown
        assert_eq!(t.on_position(ms(1300), t0 + ms(60_000)), None);
        assert_eq!(t.on_position(ms(1250), t0 + ms(60_000)), Some(MediaPlayback::Paused { progress: at(1250) }));
        assert_eq!(t.on_state(&PLAYING, t0 + ms(90_000)), Some(MediaPlayback::Playing { progress: at(1250) }));
        assert_eq!(t.on_state(&MediaPlayback::Stopped, t0 + ms(91_000)), Some(MediaPlayback::Stopped));
        assert_eq!(t.on_state(&PLAYING, t0 + ms(92_000)), Some(PLAYING), "a new start has no position yet");
    }
}
