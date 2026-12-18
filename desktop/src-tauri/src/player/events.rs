//! mpv event thread: observed properties, hooks and the canonical playback
//! state machine (port of `PlayerComponent::handleMpvEvent` /
//! `updatePlaybackState`). Everything the web client needs is emitted as
//! `player:<signal>` Tauri events.

use super::{MediaType, Player};
use anyhow::Result;
use libmpv2::Format;
use libmpv2_sys as sys;
use std::ffi::{c_char, c_int, CStr};
use std::sync::Arc;
use tauri::Emitter;
use tracing::{debug, info, warn};

const PROP_PAUSE: u64 = 1;
const PROP_CORE_IDLE: u64 = 2;
const PROP_BUFFERING: u64 = 3;
const PROP_PLAYBACK_TIME: u64 = 4;
const PROP_VO_CONFIGURED: u64 = 5;
const PROP_DURATION: u64 = 6;
const PROP_AUDIO_DEVICES: u64 = 7;
const PROP_VIDEO_DEC_PARAMS: u64 = 8;
const PROP_CACHE_STATE: u64 = 9;

const HOOK_ON_LOAD: u64 = 1;
const HOOK_ON_PRELOADED: u64 = 2;

use super::state::{EndReason, RangeReporter, State, StateUpdate, Tracker};

/// The value of an observed property; `None` when it is unavailable.
enum Prop<'a> {
    None,
    Flag(bool),
    Int64(i64),
    Double(f64),
    Str(&'a str),
}

/// # Safety
/// `ptr` must be null or a C string that outlives the returned value.
unsafe fn text<'a>(ptr: *const c_char) -> &'a str {
    if ptr.is_null() {
        return "";
    }
    CStr::from_ptr(ptr).to_str().unwrap_or("")
}

/// # Safety
/// `prop` must come from the current MPV_EVENT_PROPERTY_CHANGE event.
unsafe fn property_value(prop: &sys::mpv_event_property) -> Prop<'_> {
    if prop.data.is_null() {
        return Prop::None;
    }
    match prop.format {
        sys::mpv_format_MPV_FORMAT_FLAG => Prop::Flag(*(prop.data as *const c_int) != 0),
        sys::mpv_format_MPV_FORMAT_INT64 => Prop::Int64(*(prop.data as *const i64)),
        sys::mpv_format_MPV_FORMAT_DOUBLE => Prop::Double(*(prop.data as *const f64)),
        sys::mpv_format_MPV_FORMAT_STRING => Prop::Str(text(*(prop.data as *const *const c_char))),
        _ => Prop::None,
    }
}

/// Turns a state-machine result into the `player:*` events the web client expects.
fn apply_update(player: &Player, tracker: &Tracker, update: StateUpdate) {
    if let Some((new_state, old_state)) = update.transition {
        info!("Entering state: {}", new_state.name());
        match new_state {
            State::Paused => emit(player, "paused", ()),
            State::Playing => {
                if old_state == State::Buffering {
                    info!(
                        "stall ended after {:?} ({})",
                        tracker.buffering_since.elapsed(),
                        player.stall_diagnostics()
                    );
                }
                emit(player, "playing", ())
            }
            State::Buffering => info!("stall: {}", player.stall_diagnostics()),
            State::Finished => {
                emit(player, "finished", ());
                emit(player, "stopped", ());
            }
            State::Canceled => {
                emit(player, "canceled", ());
                emit(player, "stopped", ());
            }
            State::Error => emit(player, "error", (tracker.playback_error.clone(),)),
        }
        emit(player, "stateChanged", (new_state.name(), old_state.name()));
    }
    if let Some(pct) = update.buffering_percent {
        emit(player, "buffering", (pct as f64,));
    }
    if let Some(active) = update.video_active {
        emit(player, "videoPlaybackActive", (active,));
        crate::power::set_display_required(active);
    }
}

fn emit<S: serde::Serialize + Clone>(player: &Player, signal: &str, payload: S) {
    let _ = player.app.emit(&format!("player:{signal}"), payload);
}

/// Registers observers and hooks, then runs the event loop on its own thread.
pub fn start(player: Arc<Player>) -> Result<()> {
    let mpv = &player.mpv;
    mpv.observe_property("pause", Format::Flag, PROP_PAUSE)?;
    mpv.observe_property("core-idle", Format::Flag, PROP_CORE_IDLE)?;
    mpv.observe_property("cache-buffering-state", Format::Int64, PROP_BUFFERING)?;
    mpv.observe_property("playback-time", Format::Double, PROP_PLAYBACK_TIME)?;
    mpv.observe_property("vo-configured", Format::Flag, PROP_VO_CONFIGURED)?;
    mpv.observe_property("duration", Format::Double, PROP_DURATION)?;
    mpv.observe_property("audio-device-list", Format::String, PROP_AUDIO_DEVICES)?;
    mpv.observe_property("video-dec-params", Format::String, PROP_VIDEO_DEC_PARAMS)?;
    mpv.observe_property("demuxer-cache-state", Format::String, PROP_CACHE_STATE)?;

    unsafe {
        let ctx = mpv.ctx.as_ptr();
        let on_load = c"on_load";
        let on_preloaded = c"on_preloaded";
        libmpv2_sys::mpv_hook_add(ctx, HOOK_ON_LOAD, on_load.as_ptr(), 0);
        libmpv2_sys::mpv_hook_add(ctx, HOOK_ON_PRELOADED, on_preloaded.as_ptr(), 0);
    }

    std::thread::Builder::new()
        .name("mpv-events".into())
        .spawn(move || event_loop(player))?;
    Ok(())
}

fn event_loop(player: Arc<Player>) {
    let mut tracker = Tracker::new();
    let mut ranges = RangeReporter::default();
    let ctx = player.mpv.ctx.as_ptr();
    loop {
        if let Some(due) = ranges.poll(std::time::Instant::now()) {
            emit(&player, "bufferedRangesUpdated", (due,));
        }
        // Read events directly: libmpv2's wait_event drops the request id of
        // failed asynchronous commands, which is needed to finish them.
        // SAFETY: only this thread waits for events, and an event's data stays
        // valid until the next mpv_wait_event.
        let event = unsafe { *sys::mpv_wait_event(ctx, 1.0) };
        let mut state_dirty = false;
        match event.event_id {
            sys::mpv_event_id_MPV_EVENT_SHUTDOWN => {
                info!("mpv shutdown");
                break;
            }
            sys::mpv_event_id_MPV_EVENT_START_FILE => {
                ranges.reset();
                tracker.start_file();
                state_dirty = true;
            }
            sys::mpv_event_id_MPV_EVENT_END_FILE => {
                let seek_target = player.last_seek_target();
                player.file_ended();
                ranges.reset();
                let end = unsafe { *(event.data as *const sys::mpv_event_end_file) };
                let Some(mut reason) = EndReason::from_mpv(end.reason) else { continue };
                let mut error = unsafe { text(sys::mpv_error_string(end.error)) };
                // Not for music: the length of some MP3 files is only a guess.
                if reason == EndReason::Eof
                    && !player.playback.lock().is_music
                    && tracker.ended_early(seek_target)
                {
                    reason = EndReason::Error;
                    error = "connection lost";
                }
                tracker.end_file(reason);
                if reason == EndReason::Error {
                    warn!("playback failed: {error}");
                    tracker.playback_error = error.to_string();
                }
                state_dirty = true;
                let switching = player
                    .stream_switch_imminent
                    .swap(false, std::sync::atomic::Ordering::Relaxed);
                if !switching {
                    // Restore the display mode unless another file is about to play.
                    let app = player.app.clone();
                    std::thread::spawn(move || {
                        std::thread::sleep(std::time::Duration::from_millis(200));
                        if let Some(p) = crate::player::commands::player_from(&app) {
                            if p.get_bool("idle-active") {
                                crate::display::restore_previous_mode();
                                p.update_video_configuration();
                            }
                        }
                    });
                }
            }
            sys::mpv_event_id_MPV_EVENT_PLAYBACK_RESTART => player.seek_finished(),
            sys::mpv_event_id_MPV_EVENT_COMMAND_REPLY => player.track_added(event.reply_userdata, event.error),
            sys::mpv_event_id_MPV_EVENT_PROPERTY_CHANGE => {
                let value = unsafe { property_value(&*(event.data as *const sys::mpv_event_property)) };
                if event.reply_userdata == PROP_CACHE_STATE {
                    if let Prop::Str(s) = value {
                        if let Some(due) = ranges.offer(s, std::time::Instant::now()) {
                            emit(&player, "bufferedRangesUpdated", (due,));
                        }
                    }
                } else {
                    state_dirty = handle_property(&player, &mut tracker, event.reply_userdata, value);
                }
            }
            sys::mpv_event_id_MPV_EVENT_LOG_MESSAGE => {
                let (prefix, message, level) = unsafe {
                    let m = &*(event.data as *const sys::mpv_event_log_message);
                    (text(m.prefix), text(m.text), m.log_level)
                };
                let line = format!("{prefix}: {}", message.trim_end());
                if level <= sys::mpv_log_level_MPV_LOG_LEVEL_WARN {
                    warn!(target: "mpv", "{line}");
                } else {
                    debug!(target: "mpv", "{line}");
                }
            }
            sys::mpv_event_id_MPV_EVENT_HOOK => {
                let hook = unsafe { *(event.data as *const sys::mpv_event_hook) };
                handle_hook(&player, event.reply_userdata, hook.id);
            }
            _ => {}
        }

        if state_dirty {
            let update = tracker.update(std::time::Instant::now());
            apply_update(&player, &tracker, update);
        }
    }
}

/// `hook` is our id from `mpv_hook_add`, `id` the one mpv wants back.
fn handle_hook(player: &Player, hook: u64, id: u64) {
    match hook {
        HOOK_ON_LOAD => {
            // Switch the display to the media's frame rate before loading, then
            // give the monitor time to settle (mode changes can break hwdec init).
            if player.switch_display_frame_rate() {
                let delay = player
                    .settings
                    .lock()
                    .i64(crate::settings::SECTION_VIDEO, "refreshrate.delay")
                    .max(0) as u64;
                info!("waiting {delay}s after rate switch before loading");
                std::thread::sleep(std::time::Duration::from_secs(delay));
                player.update_video_configuration();
            }
        }
        HOOK_ON_PRELOADED => {
            player.prepare_video();
            let (sub, audio) = {
                let pb = player.playback.lock();
                (pb.current_subtitle_stream.clone(), pb.current_audio_stream.clone())
            };
            // External subtitles arrive while the file already plays. Playback
            // must not start without sound though, so an external audio track
            // keeps the hook until it is there (see `track_added`).
            player.reselect_stream(&sub, MediaType::Subtitle, None);
            if player.reselect_stream(&audio, MediaType::Audio, Some(id)) {
                return;
            }
        }
        _ => {}
    }
    player.continue_hook(id);
}

/// Returns true when the playback state machine should be re-evaluated.
fn handle_property(player: &Player, t: &mut Tracker, id: u64, data: Prop<'_>) -> bool {
    match id {
        PROP_PAUSE => {
            if let Prop::Flag(v) = data {
                t.paused = v;
            }
            true
        }
        PROP_CORE_IDLE => {
            if let Prop::Flag(v) = data {
                t.playback_active = !v;
            }
            true
        }
        PROP_BUFFERING => {
            t.buffering_percentage = match data {
                Prop::Int64(v) => v,
                _ => 100,
            };
            true
        }
        PROP_PLAYBACK_TIME => {
            if let Prop::Double(pos) = data {
                let pos = player.reported_position(pos);
                if let Some(ms) = t.position_update(pos, std::time::Instant::now()) {
                    emit(player, "positionUpdate", (ms,));
                }
                player.log_health();
                player.check_blending();
            }
            false
        }
        PROP_VO_CONFIGURED => {
            t.window_visible = matches!(data, Prop::Flag(true));
            emit(player, "windowVisible", (t.window_visible,));
            true
        }
        PROP_DURATION => {
            if let Prop::Double(d) = data {
                t.duration = d;
                emit(player, "updateDuration", ((d * 1000.0) as i64,));
            }
            false
        }
        PROP_AUDIO_DEVICES => {
            player.update_audio_device_list();
            false
        }
        PROP_VIDEO_DEC_PARAMS => {
            player.update_video_aspect_settings();
            false
        }
        _ => false,
    }
}
