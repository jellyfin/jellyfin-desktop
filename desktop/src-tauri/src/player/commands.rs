//! Tauri commands backing `window.api.player.*`.
//!
//! mpv calls can block (while the core is busy or the network is slow), so no
//! command touches mpv on the UI thread. Each one is queued, on the UI thread
//! and therefore in the order the web client issued them, for a single worker
//! thread, and its promise settles when the worker has run it.

use super::queue::{Kind, OrderedQueue};
use super::Player;
use parking_lot::RwLock;
use serde_json::Value;
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};
use tauri::async_runtime::{channel, Receiver};
use tauri::ipc::{InvokeError, InvokeResolver, IpcResponse};
use tauri::{AppHandle, Emitter, Manager, Runtime};

/// The player is created after the window exists, so the state holds an Option.
pub type PlayerState = RwLock<Option<Arc<Player>>>;

pub fn player_from(app: &AppHandle) -> Option<Arc<Player>> {
    app.try_state::<PlayerState>().and_then(|s| s.read().clone())
}

/// How long commands wait for a player that is still being created.
const PLAYER_WAIT: Duration = Duration::from_secs(10);

/// Runs on the worker. Waits for the player during startup; the time limit
/// counts from the first command, so a player that failed to start costs the
/// wait once and later commands fail at once.
fn wait_for_player(app: &AppHandle) -> Result<Arc<Player>, String> {
    static DEADLINE: OnceLock<Instant> = OnceLock::new();
    let deadline = *DEADLINE.get_or_init(|| Instant::now() + PLAYER_WAIT);
    loop {
        if let Some(player) = player_from(app) {
            return Ok(player);
        }
        if Instant::now() >= deadline {
            return Err("player not initialized".to_string());
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

enum Fate {
    Run,
    /// A newer seek took this one's place.
    Superseded,
}
type Job = Box<dyn FnOnce(Fate) + Send>;

fn queue() -> &'static OrderedQueue<Job> {
    static QUEUE: OnceLock<&'static OrderedQueue<Job>> = OnceLock::new();
    QUEUE.get_or_init(|| {
        let queue: &'static OrderedQueue<Job> = Box::leak(Box::default());
        std::thread::Builder::new()
            .name("player-worker".into())
            .spawn(move || loop {
                queue.pop()(Fate::Run);
            })
            .expect("spawn player worker");
        queue
    })
}

/// The result of a queued command. Returned by the (synchronous) commands
/// below, it settles the promise later without holding up the UI thread. An
/// `async fn` would not do: Tauri runs its body on a thread pool, so two
/// commands could be queued in the wrong order.
pub struct Deferred<T>(Receiver<Result<T, String>>);

/// What `#[tauri::command]` asks of a return value: it calls `blocking_kind()`
/// and hands the value and the resolver to the result's `block()`.
pub struct DeferredTag;

impl<T> Deferred<T> {
    pub fn blocking_kind(&self) -> DeferredTag {
        DeferredTag
    }
}

impl DeferredTag {
    pub fn block<R: Runtime, T: IpcResponse + Send + 'static>(
        self,
        mut value: Deferred<T>,
        resolver: InvokeResolver<R>,
    ) {
        resolver.respond_async(async move {
            let result = value.0.recv().await;
            result.unwrap_or_else(|| Err("player command dropped".to_string())).map_err(InvokeError::from)
        });
    }
}

/// Queues `f` for the worker, after everything queued before it.
fn enqueue<T: Send + 'static>(
    app: &AppHandle,
    kind: Kind,
    f: impl FnOnce(&Arc<Player>) -> T + Send + 'static,
) -> Deferred<T> {
    let (tx, rx) = channel(1);
    let app = app.clone();
    let job: Job = Box::new(move |_| {
        let _ = tx.try_send(wait_for_player(&app).map(|player| f(&player)));
    });
    queue().push(kind, job);
    Deferred(rx)
}

fn enqueue_seek(app: &AppHandle, ms: i64) -> Deferred<()> {
    let (tx, rx) = channel(1);
    let app = app.clone();
    let job: Job = Box::new(move |fate| {
        let _ = tx.try_send(match fate {
            Fate::Run => wait_for_player(&app).map(|player| player.seek_to(ms)),
            Fate::Superseded => Ok(()),
        });
    });
    if let Some(older) = queue().push(Kind::Seek, job) {
        older(Fate::Superseded);
    }
    Deferred(rx)
}

/// Queues an mpv command line given by the user, in order with the rest.
pub fn enqueue_user_command(app: &AppHandle, command: String) -> Deferred<()> {
    enqueue(app, Kind::Barrier, move |p| p.run_user_command(&command))
}

#[tauri::command]
pub fn player_load(
    app: AppHandle,
    url: String,
    options: Option<Value>,
    metadata: Option<Value>,
    audio_stream: Option<Value>,
    subtitle_stream: Option<Value>,
) -> Deferred<bool> {
    enqueue(&app, Kind::Barrier, move |p| {
        p.load(
            &url,
            &options.unwrap_or(Value::Null),
            &metadata.unwrap_or(Value::Null),
            audio_stream.unwrap_or(Value::Null),
            subtitle_stream.unwrap_or(Value::Null),
        );
        true
    })
}

#[tauri::command]
pub fn player_queue_media(
    app: AppHandle,
    url: String,
    options: Option<Value>,
    metadata: Option<Value>,
    audio_stream: Option<Value>,
    subtitle_stream: Option<Value>,
) -> Deferred<()> {
    enqueue(&app, Kind::Barrier, move |p| {
        p.queue_media(
            &url,
            &options.unwrap_or(Value::Null),
            &metadata.unwrap_or(Value::Null),
            audio_stream.unwrap_or(Value::Null),
            subtitle_stream.unwrap_or(Value::Null),
        )
    })
}

#[tauri::command]
pub fn player_clear_queue(app: AppHandle) -> Deferred<()> {
    enqueue(&app, Kind::Barrier, move |p| p.clear_queue())
}

#[tauri::command]
pub fn player_play(app: AppHandle) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.play())
}

#[tauri::command]
pub fn player_pause(app: AppHandle) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.pause())
}

#[tauri::command]
pub fn player_stop(app: AppHandle) -> Deferred<()> {
    enqueue(&app, Kind::Barrier, move |p| p.stop())
}

#[tauri::command]
pub fn player_seek_to(app: AppHandle, ms: i64) -> Deferred<()> {
    enqueue_seek(&app, ms)
}

#[tauri::command]
pub fn player_stream_switch(app: AppHandle) -> Deferred<()> {
    enqueue(&app, Kind::Barrier, |p| {
        p.stream_switch_imminent.store(true, std::sync::atomic::Ordering::Relaxed)
    })
}

#[tauri::command]
pub fn player_get_position(app: AppHandle) -> Deferred<i64> {
    enqueue(&app, Kind::Neutral, move |p| p.position_ms())
}

#[tauri::command]
pub fn player_get_duration(app: AppHandle) -> Deferred<i64> {
    enqueue(&app, Kind::Neutral, move |p| p.duration_ms())
}

#[tauri::command]
pub fn player_set_volume(app: AppHandle, volume: f64) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.set_volume(volume.round() as i64))
}

#[tauri::command]
pub fn player_volume(app: AppHandle) -> Deferred<i64> {
    enqueue(&app, Kind::Neutral, move |p| p.volume())
}

#[tauri::command]
pub fn player_set_muted(app: AppHandle, muted: bool) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.set_muted(muted))
}

#[tauri::command]
pub fn player_muted(app: AppHandle) -> Deferred<bool> {
    enqueue(&app, Kind::Neutral, move |p| p.muted())
}

#[tauri::command]
pub fn player_set_playback_rate(app: AppHandle, rate: f64) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.set_playback_rate(rate.round() as i64))
}

#[tauri::command]
pub fn player_set_audio_stream(app: AppHandle, audio_stream: Value) -> Deferred<()> {
    enqueue(&app, Kind::Barrier, move |p| p.set_audio_stream(audio_stream))
}

#[tauri::command]
pub fn player_set_subtitle_stream(app: AppHandle, subtitle_stream: Value) -> Deferred<()> {
    enqueue(&app, Kind::Barrier, move |p| p.set_subtitle_stream(subtitle_stream))
}

#[tauri::command]
pub fn player_set_audio_delay(app: AppHandle, milliseconds: i64) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.set_audio_delay(milliseconds))
}

#[tauri::command]
pub fn player_set_subtitle_delay(app: AppHandle, milliseconds: i64) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.set_subtitle_delay(milliseconds))
}

#[tauri::command]
pub fn player_set_video_rectangle(app: AppHandle, x: i32, y: i32, w: i32, h: i32) {
    // The video always fills the window; the web client toggles its own
    // transparency. Kept so the plugin's calls keep working.
    let _ = app.emit("player:onVideoRecangleChanged", (x, y, w, h));
}

#[tauri::command]
pub fn player_set_video_only_mode(_enable: bool) {}

#[tauri::command]
pub fn player_get_audio_device_list(app: AppHandle) -> Deferred<Value> {
    enqueue(&app, Kind::Neutral, move |p| p.audio_device_list())
}

#[tauri::command]
pub fn player_set_audio_device(app: AppHandle, name: String) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| p.set_audio_device(&name))
}

/// Debug helper: read any mpv property as a string (JSON for node properties).
#[tauri::command]
pub fn player_get_property(app: AppHandle, name: String) -> Deferred<Option<String>> {
    enqueue(&app, Kind::Neutral, move |p| p.get_string(&name))
}

#[tauri::command]
pub fn player_user_command(app: AppHandle, command: String) -> Deferred<()> {
    enqueue_user_command(&app, command)
}

#[tauri::command]
pub fn player_set_web_playlist(app: AppHandle, playlist: Value, current_item_id: String) -> Deferred<()> {
    enqueue(&app, Kind::Neutral, move |p| {
        {
            let mut pb = p.playback.lock();
            pb.web_playlist = playlist.clone();
            pb.current_web_playlist_item_id = current_item_id.clone();
        }
        let _ = p.app.emit("player:webPlaylistChanged", (playlist, current_item_id));
    })
}

#[tauri::command]
pub fn player_get_web_playlist(app: AppHandle) -> Deferred<Value> {
    enqueue(&app, Kind::Neutral, move |p| p.playback.lock().web_playlist.clone())
}

#[tauri::command]
pub fn player_get_current_web_playlist_item_id(app: AppHandle) -> Deferred<String> {
    enqueue(&app, Kind::Neutral, move |p| p.playback.lock().current_web_playlist_item_id.clone())
}

// ---- notify*: the web client reports its own state for OS media integration.

#[tauri::command]
pub fn player_notify_shuffle_change(app: AppHandle, enabled: bool) {
    let _ = app.emit("player:shuffleChanged", (enabled,));
}
#[tauri::command]
pub fn player_notify_repeat_change(app: AppHandle, mode: String) {
    let _ = app.emit("player:repeatChanged", (mode,));
}
#[tauri::command]
pub fn player_notify_fullscreen_change(app: AppHandle, is_fullscreen: bool) {
    let _ = app.emit("player:fullscreenChanged", (is_fullscreen,));
}
#[tauri::command]
pub fn player_notify_rate_change(app: AppHandle, rate: f64) {
    let _ = app.emit("player:rateChanged", (rate,));
}
#[tauri::command]
pub fn player_notify_queue_change(app: AppHandle, can_next: bool, can_previous: bool) {
    let _ = app.emit("player:queueChanged", (can_next, can_previous));
}
#[tauri::command]
pub fn player_notify_playback_stop(app: AppHandle, is_navigating: bool) {
    if !is_navigating {
        crate::media_keys::on_playback_state(&app, "Stopped");
    }
    let _ = app.emit("player:playbackStopped", (is_navigating,));
}
#[tauri::command]
pub fn player_notify_duration_change(app: AppHandle, duration_ms: i64) {
    let _ = app.emit("player:durationChanged", (duration_ms,));
}
#[tauri::command]
pub fn player_notify_playback_state(app: AppHandle, state: String) {
    crate::media_keys::on_playback_state(&app, &state);
    let _ = app.emit("player:playbackStateChanged", (state,));
}
#[tauri::command]
pub fn player_notify_position(app: AppHandle, position_ms: i64) {
    crate::media_keys::on_position(&app, position_ms);
    let _ = app.emit("player:positionChanged", (position_ms,));
}
#[tauri::command]
pub fn player_notify_seek(app: AppHandle, position_ms: i64) {
    let _ = app.emit("player:seekPerformed", (position_ms,));
}
#[tauri::command]
pub fn player_notify_metadata(app: AppHandle, metadata: Value) {
    // Artwork and metadata are set from queue_media (which knows the server
    // URL); this notification only carries the item, so re-send text only
    // when no load went through the player (e.g. the HTML5 player path).
    if player_from(&app).is_none() {
        crate::media_keys::on_metadata(&app, &metadata);
    }
    let _ = app.emit("player:metadataChanged", (metadata,));
}
#[tauri::command]
pub fn player_notify_volume_change(app: AppHandle, volume: f64) {
    let _ = app.emit("player:volumeChanged", (volume,));
}
