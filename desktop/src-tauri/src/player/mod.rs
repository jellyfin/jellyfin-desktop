//! libmpv player: initialization, settings mapping and stream selection.
//! Port of the Qt `PlayerComponent`.

pub mod commands;
pub mod config;
pub mod events;
pub mod logic;
pub mod queue;
pub mod seek;
pub mod state;
pub mod tracks;

use crate::settings::{self, Settings};
use anyhow::{anyhow, Result};
use config::{Batch, PropValue, SentConfig};
use libmpv2::Mpv;
use parking_lot::Mutex;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::Arc;
use tauri::{AppHandle, Emitter};
use tracing::{debug, info, warn};
use windows_sys::Win32::Foundation::HWND;

pub const AUDIO_CODECS_ALL: [&str; 5] = ["ac3", "dts", "eac3", "dts-hd", "truehd"];
pub const AUDIO_CODECS_SPDIF: [&str; 2] = ["ac3", "dts"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaType {
    Audio,
    Subtitle,
}

/// Mutable playback bookkeeping mirrored from the Qt component.
#[derive(Debug, Default)]
pub struct Playback {
    pub current_audio_stream: Value,
    pub current_subtitle_stream: Value,
    pub media_frame_rate: f64,
    pub is_music: bool,
    /// What the page says the video is; unknown counts as HDR.
    pub is_hdr: bool,
    pub web_playlist: Value,
    pub current_web_playlist_item_id: String,
    pub passthrough_codecs: Vec<String>,
    pub do_ac3_transcoding: bool,
    pub audio_devices: HashSet<String>,
}

pub struct Player {
    pub mpv: Arc<Mpv>,
    pub app: AppHandle,
    pub settings: Arc<Mutex<Settings>>,
    pub playback: Mutex<Playback>,
    pub stream_switch_imminent: AtomicBool,
    pub audio_delay_ms: AtomicI64,
    pub audio_reload_pending: AtomicBool,
    seek: Mutex<seek::SeekGate>,
    /// Also held while a track is selected, so that a finished download cannot
    /// override a newer selection.
    track_adds: Mutex<tracks::TrackAdds>,
    sent_config: Mutex<SentConfig>,
    /// The scaler options before any setting was applied, and whether an
    /// mpv.conf of the user's had a say in them.
    default_scaling: Vec<(&'static str, String)>,
    has_mpv_conf: bool,
    /// Efficient scaling and HDR in use: no frame blending on top of it.
    light: AtomicBool,
    last_health: Mutex<std::time::Instant>,
    /// Frame blending is on for the current file, and how it is going.
    blending: AtomicBool,
    /// Since blending started, last check, frames lost so far.
    blend_watch: Mutex<(std::time::Instant, std::time::Instant, logic::BlendWatch)>,
    /// Top-level window handle (for display lookups).
    pub window_hwnd: std::sync::atomic::AtomicIsize,
}

impl Player {
    /// Creates the mpv instance rendering into `wid` and applies the user's
    /// settings. May run on any thread.
    pub fn new(app: AppHandle, settings: Arc<Mutex<Settings>>, wid: HWND, window: HWND) -> Result<Arc<Self>> {
        let verbose = std::env::var_os("JF_MPV_VERBOSE").is_some();
        let data_dir = settings.lock().conf_path().parent().map(|p| p.to_path_buf());
        let mpv_conf = data_dir.as_ref().map(|p| p.join("mpv.conf"));
        let mpv = Mpv::with_initializer(|init| {
            // These two are required for embedding; everything else is best effort
            // (options come and go between mpv releases).
            init.set_option("wid", wid as i64)?;
            let weak_gpu = crate::gpu::primary().is_some_and(|a| logic::weak_gpu(a.dedicated_mb, a.software));
            let scaling = settings.lock().string(settings::SECTION_VIDEO, "scaling");
            init.set_option("vo", logic::video_output(weak_gpu, &scaling))?;
            let opt = |name: &str, value: &str| {
                if let Err(e) = init.set_option(name, value) {
                    warn!("mpv option {name}={value} rejected: {e}");
                }
            };
            opt("gpu-context", "d3d11");
            opt("force-window", "yes");
            opt("idle", "yes");
            opt("keep-open", "no");
            opt("input-default-bindings", "no");
            opt("input-vo-keyboard", "no");
            opt("input-cursor", "no");
            opt("osc", "no");
            opt("osd-level", "0");
            opt("msg-level", if verbose { "all=v" } else { "all=warn" });
            opt("audio-client-name", "Jellyfin Desktop");
            opt("title", "Jellyfin Desktop");
            opt("target-colorspace-hint", "auto");
            // Jellyfin needs unrebased timestamps for mkv transcodes.
            opt("demuxer-mkv-probe-start-time", "no");
            // Probe only formats that need it (TS, HLS). MP4 headers are complete;
            // probing them costs an extra request before the first frame when
            // resuming a file whose index is at its end.
            opt("demuxer-lavf-probe-info", "auto");
            opt("audio-fallback-to-null", "yes");
            opt("ad-lavc-downmix", "no");
            opt("ytdl", "no");
            // mpv keeps compiled shaders in its own config folder, which an
            // embedded mpv does not have; without this it compiles them again
            // for the first video after every launch.
            if let Some(dir) = data_dir.as_ref().map(|p| p.join("mpv-shader-cache")) {
                if let Some(dir) = dir.to_str() {
                    opt("gpu-shader-cache-dir", dir);
                }
            }
            // Windows: no system CA bundle for mpv's TLS; use the built-in defaults.
            opt("tls-ca-file", "");
            if let Some(conf) = &mpv_conf {
                if conf.exists() {
                    if let Some(path) = conf.to_str() {
                        info!("loading user mpv.conf from {path}");
                        let _ = init.load_config(path);
                    }
                }
            }
            Ok(())
        })
        .map_err(|e| anyhow!("mpv init failed: {e}"))?;

        if settings.lock().bool(settings::SECTION_MAIN, "ignoreSSLErrors") {
            let _ = mpv.set_property("tls-verify", "no");
        }

        let default_scaling = logic::EFFICIENT_SCALING
            .iter()
            .filter_map(|(name, _)| Some((*name, mpv.get_property::<String>(name).ok()?)))
            .collect();

        let player = Arc::new(Self {
            mpv: Arc::new(mpv),
            app,
            settings,
            playback: Mutex::new(Playback::default()),
            stream_switch_imminent: AtomicBool::new(false),
            audio_delay_ms: AtomicI64::new(0),
            audio_reload_pending: AtomicBool::new(false),
            seek: Mutex::default(),
            track_adds: Mutex::default(),
            sent_config: Mutex::default(),
            default_scaling,
            has_mpv_conf: mpv_conf.is_some_and(|p| p.exists()),
            light: AtomicBool::new(false),
            last_health: Mutex::new(std::time::Instant::now()),
            blending: AtomicBool::new(false),
            blend_watch: Mutex::new((std::time::Instant::now(), std::time::Instant::now(), logic::BlendWatch::default())),
            window_hwnd: std::sync::atomic::AtomicIsize::new(window as isize),
        });

        events::start(player.clone())?;

        player.update_audio_device_list();
        player.set_audio_configuration();
        player.set_subtitle_configuration();
        player.update_video_configuration();
        Ok(player)
    }

    /// Sets one option right away.
    fn set(&self, name: &str, value: impl Into<PropValue>) {
        let value = value.into();
        // Held until mpv has the value, so a batch cannot get in between.
        let mut sent = self.sent_config.lock();
        sent.changed_elsewhere(name, &value);
        self.send(name, &value);
    }

    fn send(&self, name: &str, value: &PropValue) {
        let result = match value {
            PropValue::Str(v) => self.mpv.set_property(name, v.as_str()),
            PropValue::Int(v) => self.mpv.set_property(name, *v),
            PropValue::Float(v) => self.mpv.set_property(name, *v),
            PropValue::Bool(v) => self.mpv.set_property(name, *v),
        };
        match result {
            Err(e) if config::is_unknown_name(&e) => warn!("mpv has no setting {name}; {value:?} was not applied"),
            Err(e) => debug!("mpv set {name}={value:?} failed: {e}"),
            Ok(()) => {}
        }
    }

    pub fn command(&self, name: &str, args: &[&str]) {
        if let Err(e) = self.mpv.command(name, args) {
            warn!("mpv command {name} {args:?} failed: {e}");
        }
    }

    /// Starts a command without waiting for it; its reply event carries `request`.
    fn command_async(&self, request: u64, name: &str, args: &[&str]) -> bool {
        let words: Result<Vec<_>, _> = std::iter::once(&name).chain(args).map(|w| std::ffi::CString::new(*w)).collect();
        let Ok(words) = words else { return false };
        let mut ptrs: Vec<_> = words.iter().map(|w| w.as_ptr()).chain(std::iter::once(std::ptr::null())).collect();
        // SAFETY: a NULL-terminated list of C strings; mpv copies them before returning.
        let rc = unsafe { libmpv2_sys::mpv_command_async(self.mpv.ctx.as_ptr(), request, ptrs.as_mut_ptr()) };
        if rc < 0 {
            warn!("mpv command {name} {args:?} failed: {rc}");
        }
        rc >= 0
    }

    pub fn get_string(&self, name: &str) -> Option<String> {
        self.mpv.get_property::<String>(name).ok()
    }
    pub fn get_json(&self, name: &str) -> Value {
        self.get_string(name)
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or(Value::Null)
    }
    pub fn get_f64(&self, name: &str) -> Option<f64> {
        self.mpv.get_property::<f64>(name).ok()
    }
    pub fn get_bool(&self, name: &str) -> bool {
        self.mpv.get_property::<bool>(name).unwrap_or(false)
    }

    fn emit<S: serde::Serialize + Clone>(&self, signal: &str, payload: S) {
        let _ = self.app.emit(&format!("player:{signal}"), payload);
    }

    // ---- playback -----------------------------------------------------------

    /// Nothing that was asked of the playing file applies any more.
    fn file_ended(&self) {
        self.seek.lock().reset();
        self.track_adds.lock().file_changed();
    }

    pub fn load(&self, url: &str, options: &Value, metadata: &Value, audio: Value, subtitle: Value) {
        self.stop();
        self.queue_media(url, options, metadata, audio, subtitle);
    }

    pub fn queue_media(&self, url: &str, options: &Value, metadata: &Value, audio: Value, subtitle: Value) {
        {
            let mut pb = self.playback.lock();
            pb.media_frame_rate = metadata.get("frameRate").and_then(Value::as_f64).unwrap_or(0.0);
            pb.is_music = metadata.get("type").and_then(Value::as_str) == Some("music");
            pb.is_hdr = metadata.get("hdr").and_then(Value::as_bool).unwrap_or(true);
            pb.current_audio_stream = audio;
            pb.current_subtitle_stream = subtitle;
        }
        self.update_video_configuration();
        self.update_frame_blending(false);

        let extra = logic::loadfile_options(options, metadata);

        self.command("loadfile", &[url, "append-play", "-1", &extra]);

        let jf_meta = metadata.get("metadata").cloned().unwrap_or(Value::Null);
        let base_url = crate::urls::base_url_of(url);
        self.emit("onMetaData", (jf_meta.clone(), base_url.clone()));
        if jf_meta.is_object() {
            crate::artwork::request(self.app.clone(), jf_meta, url.to_string(), base_url);
        }
    }

    /// Smooth motion for video whose frame rate doesn't fit the screen's
    /// (see `logic::blend_frames`). A user's own mpv.conf decides instead.
    /// `reduced`: the light-mode filters of `prepare_video` are in place, which
    /// leaves weak graphics enough room to blend.
    pub fn update_frame_blending(&self, reduced: bool) {
        // A sync mode chosen in the settings, or an mpv.conf, decides instead.
        let chosen_sync = self.settings.lock().string(settings::SECTION_VIDEO, "sync_mode") != "audio";
        if self.has_mpv_conf || chosen_sync {
            return;
        }
        let fps = self.playback.lock().media_frame_rate;
        let screen_hz = self.mpv.get_property::<f64>("display-fps").unwrap_or(0.0);
        let blend = logic::blend_frames(fps, screen_hz) && (reduced || !self.light.load(Ordering::Relaxed));
        debug!("frame blending {blend} for {fps} fps on a {screen_hz} Hz screen");
        self.blending.store(blend, Ordering::Relaxed);
        *self.blend_watch.lock() = (std::time::Instant::now(), std::time::Instant::now(), logic::BlendWatch::default());
        self.set("video-sync", if blend { "display-resample" } else { "audio" });
        self.set("interpolation", blend);
        if blend {
            self.set("tscale", "oversample");
        }
    }

    pub fn play(&self) {
        self.set("pause", false);
    }
    pub fn pause(&self) {
        self.set("pause", true);
    }
    pub fn stop(&self) {
        self.file_ended();
        self.command("stop", &[]);
    }
    pub fn clear_queue(&self) {
        self.command("playlist-clear", &[]);
    }
    pub fn seek_to(&self, ms: i64) {
        // The lock also covers sending, to keep the seeks in the gate's order.
        // A jump loses a few frames while mpv refills; it says nothing about
        // whether blending fits, so the blend watch starts over.
        *self.blend_watch.lock() = (std::time::Instant::now(), std::time::Instant::now(), logic::BlendWatch::default());
        let mut gate = self.seek.lock();
        let precision = gate.request(ms);
        if !self.send_seek(ms, precision) {
            gate.reset();
        }
    }
    /// mpv shows the position of the last seek; sends the exact one if it is due.
    fn seek_finished(&self) {
        let mut gate = self.seek.lock();
        if let Some(ms) = gate.restarted() {
            if !self.send_seek(ms, seek::Precision::Exact) {
                gate.reset();
            }
        }
    }
    fn send_seek(&self, ms: i64, precision: seek::Precision) -> bool {
        let secs = (ms as f64 / 1000.0).to_string();
        let result = self.mpv.command("seek", &[&secs, precision.flags()]);
        if let Err(e) = &result {
            warn!("mpv seek to {secs} failed: {e}");
        }
        result.is_ok()
    }
    /// Seconds.
    fn last_seek_target(&self) -> Option<f64> {
        self.seek.lock().last_target().map(|ms| ms as f64 / 1000.0)
    }
    fn reported_position(&self, actual: f64) -> f64 {
        self.seek.lock().reported_position(actual)
    }
    pub fn set_volume(&self, volume: i64) {
        self.set("volume", volume as f64);
    }
    pub fn volume(&self) -> i64 {
        self.get_f64("volume").unwrap_or(0.0) as i64
    }
    pub fn set_muted(&self, muted: bool) {
        self.set("mute", muted);
    }
    pub fn muted(&self) -> bool {
        self.get_bool("mute")
    }
    pub fn set_playback_rate(&self, rate_thousandths: i64) {
        let speed = rate_thousandths as f64 / 1000.0;
        self.set("speed", speed);
        self.emit("playbackRateChanged", (speed,));
    }
    pub fn position_ms(&self) -> i64 {
        (self.get_f64("playback-time").unwrap_or(0.0) * 1000.0) as i64
    }
    pub fn duration_ms(&self) -> i64 {
        (self.get_f64("duration").unwrap_or(0.0) * 1000.0) as i64
    }
    pub fn set_subtitle_delay(&self, ms: i64) {
        self.set("sub-delay", ms as f64 / 1000.0);
    }
    /// Queues an mpv command line behind the player commands already issued.
    pub fn user_command(&self, command: &str) {
        commands::enqueue_user_command(&self.app, command.to_string());
    }
    fn run_user_command(&self, command: &str) {
        if let Ok(c) = std::ffi::CString::new(command) {
            unsafe {
                libmpv2_sys::mpv_command_string(self.mpv.ctx.as_ptr(), c.as_ptr());
            }
        }
        // It may have changed any option.
        self.sent_config.lock().invalidate();
    }

    // ---- stream selection --------------------------------------------------

    pub fn set_audio_stream(&self, stream: Value) {
        self.playback.lock().current_audio_stream = stream.clone();
        self.reselect_stream(&stream, MediaType::Audio, None);
    }
    pub fn set_subtitle_stream(&self, stream: Value) {
        self.playback.lock().current_subtitle_stream = stream.clone();
        self.reselect_stream(&stream, MediaType::Subtitle, None);
    }

    fn find_streams_for_url(&self, url: &str) -> Vec<Value> {
        let tracks = self.get_json("track-list").as_array().cloned().unwrap_or_default();
        logic::tracks_for_url(&tracks, url).into_iter().cloned().collect()
    }

    /// Selects a track from either a Jellyfin relative index (integer, already
    /// 1-based for mpv; negative disables) or the legacy "#id" / "#,url" string.
    /// An external track that mpv does not have yet is downloaded in the
    /// background and selected when it is there. Returns true if it took over
    /// `hook` and will continue it then.
    fn reselect_stream(&self, selection: &Value, target: MediaType, hook: Option<u64>) -> bool {
        let mut adds = self.track_adds.lock();
        adds.supersede(target);
        let id_prop = match target {
            MediaType::Subtitle => "sid",
            MediaType::Audio => "aid",
        };
        match logic::parse_stream_selection(selection) {
            logic::StreamSelection::Disable => self.set(id_prop, "no"),
            logic::StreamSelection::Index(index) => self.set(id_prop, index),
            logic::StreamSelection::External { id, name } => {
                if !name.is_empty() && self.find_streams_for_url(&name).is_empty() {
                    if adds.resume(target, &id, &name) {
                        return false;
                    }
                    let command = match target {
                        MediaType::Subtitle => "sub-add",
                        MediaType::Audio => "audio-add",
                    };
                    let request = adds.begin(target, &id, &name, hook);
                    // "auto": add it without selecting it.
                    if self.command_async(request, command, &[&name, "auto"]) {
                        return hook.is_some();
                    }
                    adds.finish(request);
                }
                self.select_external(target, &id, &name);
            }
        }
        false
    }

    fn select_external(&self, target: MediaType, id: &str, name: &str) {
        let (type_name, id_prop) = match target {
            MediaType::Subtitle => ("sub", "sid"),
            MediaType::Audio => ("audio", "aid"),
        };
        let tracks = self.get_json("track-list").as_array().cloned().unwrap_or_default();
        let chosen = logic::choose_track(&tracks, type_name, id, name, target == MediaType::Audio);
        self.set(id_prop, chosen.as_str());
    }

    /// The `sub-add` / `audio-add` started as `request` is done.
    fn track_added(&self, request: u64, error: i32) {
        let hook = {
            let mut adds = self.track_adds.lock();
            let Some(added) = adds.finish(request) else { return };
            if added.wanted {
                if error < 0 {
                    warn!("adding external {:?} track failed: {error}", added.target);
                }
                self.select_external(added.target, &added.id, &added.url);
            }
            added.hook
        };
        if let Some(id) = hook {
            self.continue_hook(id);
        }
    }

    fn continue_hook(&self, id: u64) {
        unsafe {
            libmpv2_sys::mpv_hook_continue(self.mpv.ctx.as_ptr(), id);
        }
    }

    // ---- configuration ---------------------------------------------------

    pub fn update_audio_configuration(&self) {
        self.set_audio_configuration();
        self.set_other_configuration();
    }
    /// Runs on every load; sends nothing when mpv already has all of it.
    pub fn update_video_configuration(&self) {
        let mut sent = self.sent_config.lock();
        let mut batch = Batch::default();
        self.video_configuration(&mut batch);
        for (key, value) in self.other_configuration() {
            batch.set(&key, value);
        }
        if sent.update(&batch) {
            debug!("sending video configuration");
            for (name, value) in &batch.0 {
                self.send(name, value);
            }
        }
    }
    pub fn update_subtitle_configuration(&self) {
        self.set_subtitle_configuration();
        self.set_other_configuration();
    }
    pub fn update_configuration(&self) {
        self.set_audio_configuration();
        self.set_subtitle_configuration();
        self.update_video_configuration();
    }

    pub fn set_audio_configuration(&self) {
        // Read everything first: the UI thread needs the settings lock too and
        // must not wait for mpv.
        let sec = settings::SECTION_AUDIO;
        let (exclusive, normalize, passthrough, layout, do_ac3, device) = {
            let s = self.settings.lock();
            let device_type = s.string(sec, "devicetype");
            (
                s.bool(sec, "exclusive"),
                s.bool(sec, "normalize"),
                logic::passthrough_codecs(&device_type, |codec| s.bool(sec, &format!("passthrough.{codec}"))),
                logic::channel_layout(&device_type, &s.string(sec, "channels")),
                logic::ac3_transcoding(&device_type, s.bool(sec, "passthrough.ac3")),
                s.string(sec, "device"),
            )
        };
        self.set("audio-exclusive", exclusive);
        self.update_audio_device();
        self.set("audio-normalize-downmix", if normalize { "yes" } else { "no" });
        self.set("audio-swresample-o", "surround_mix_level=1");
        let passthrough_str = passthrough.join(",");
        self.set("audio-spdif", passthrough_str.as_str());
        self.set("audio-channels", layout.as_str());

        let was_ac3 = {
            let mut pb = self.playback.lock();
            let was = pb.do_ac3_transcoding;
            pb.do_ac3_transcoding = do_ac3;
            pb.passthrough_codecs = passthrough.clone();
            was
        };
        if do_ac3 && !was_ac3 {
            self.command("af", &["add", "@ac3:lavcac3enc"]);
        } else if !do_ac3 && was_ac3 {
            self.command("af", &["remove", "@ac3"]);
        }

        info!(
            "Audio config - device: {device}, channel layout: {layout}, passthrough codecs: {}, ac3 transcoding: {}",
            if passthrough_str.is_empty() { "none" } else { &passthrough_str },
            if do_ac3 { "yes" } else { "no" }
        );
    }

    fn video_configuration(&self, batch: &mut Batch) {
        let s = self.settings.lock();
        let sync_mode = s.string(settings::SECTION_VIDEO, "sync_mode");
        batch.set("video-sync", sync_mode.as_str());

        let (hwdec, image_format) = logic::hwdec_options(&s.string(settings::SECTION_VIDEO, "hardwareDecoding"));
        batch.set("hwdec", hwdec);
        batch.set("hwdec-image-format", image_format);

        let deinterlace = s.bool(settings::SECTION_VIDEO, "deinterlace");
        batch.set("deinterlace", if deinterlace { "yes" } else { "no" });

        let scaling = s.string(settings::SECTION_VIDEO, "scaling");
        let weak_gpu = crate::gpu::primary().is_some_and(|a| logic::weak_gpu(a.dedicated_mb, a.software));
        let light = logic::efficient_scaling(&scaling, crate::power::has_battery(), weak_gpu, self.has_mpv_conf);
        self.light.store(light, Ordering::Relaxed);
        if light {
            for (name, value) in logic::EFFICIENT_SCALING {
                batch.set(name, value);
            }
        } else {
            for (name, value) in &self.default_scaling {
                batch.set(name, value.as_str());
            }
        }

        let cache_mb = s.i64(settings::SECTION_VIDEO, "cache");
        let cache_on_disk = s.bool(settings::SECTION_VIDEO, "cache_on_disk");
        let cache_dir = s.conf_path().parent().map(|p| p.join("mpv-cache"));
        drop(s);
        // Disk-backed cache: keep (almost) the whole file ahead and a long tail
        // behind so skips in both directions stay local. The budget is capped by
        // the free space on the drive, with a reserve left untouched; when there
        // is not enough room for a useful cache, fall back to the memory cache.
        let disk_budget = if cache_on_disk {
            cache_dir.as_ref().and_then(|dir| {
                // The folder is there except on the first run.
                let free = free_disk_space(dir).or_else(|| {
                    std::fs::create_dir_all(dir).ok()?;
                    free_disk_space(dir)
                })?;
                match logic::disk_cache_budget(free) {
                    Some(budget) => Some((dir.clone(), budget)),
                    None => {
                        warn!("disk cache disabled: only {} MB free on {}", free / (1024 * 1024), dir.display());
                        None
                    }
                }
            })
        } else {
            None
        };
        match disk_budget {
            Some((dir, budget)) => {
                if let Some(d) = dir.to_str() {
                    // The old name, `cache-dir`, is ignored by current mpv, which
                    // then keeps the whole budget in memory.
                    batch.set("demuxer-cache-dir", d);
                }
                batch.set("cache-on-disk", "yes");
                let (max, back) = logic::disk_cache_bytes(budget);
                batch.set("demuxer-max-bytes", max);
                batch.set("demuxer-max-back-bytes", back);
                info!("disk cache enabled, budget {} MB", budget / (1024 * 1024));
            }
            None => {
                batch.set("cache-on-disk", "no");
                let (max, back) = logic::memory_cache_bytes(cache_mb);
                batch.set("demuxer-max-bytes", max);
                batch.set("demuxer-max-back-bytes", back);
            }
        }

        let display_fps = crate::display::current_refresh_rate(self.window_hwnd());
        if display_fps > 0.0 {
            batch.set("display-fps-override", display_fps);
        }

        batch.set("audio-delay", self.audio_delay_secs(display_fps));
        self.aspect_configuration(batch);
    }

    pub fn update_video_aspect_settings(&self) {
        let mut batch = Batch::default();
        self.aspect_configuration(&mut batch);
        for (name, value) in batch.0 {
            self.set(&name, value);
        }
    }

    fn aspect_configuration(&self, batch: &mut Batch) {
        let mode = self.settings.lock().string(settings::SECTION_VIDEO, "aspect");
        let video_aspect = self
            .get_json("video-dec-params")
            .get("aspect")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let Some(a) = logic::aspect_settings(&mode, video_aspect) else { return };
        batch.set("video-unscaled", a.unscaled);
        batch.set("video-aspect-override", a.force_aspect.as_str());
        batch.set("keepaspect", a.keep_aspect);
        batch.set("panscan", a.panscan);
    }

    pub fn set_subtitle_configuration(&self) {
        let mut batch = Batch::default();
        let s = self.settings.lock();
        let sec = settings::SECTION_SUBTITLES;
        let scale_border = s.bool(sec, "ass_scale_border_and_shadow");
        batch.set(
            "sub-ass-style-overrides",
            if scale_border { "ScaledBorderAndShadow=yes" } else { "ScaledBorderAndShadow=no" },
        );
        let override_mode = s.string(sec, "ass_style_override");
        if !override_mode.is_empty() {
            batch.set("sub-ass-override", override_mode.as_str());
        }
        if let Some(scale) = logic::subtitle_scale(s.i64(sec, "size")) {
            batch.set("sub-scale", scale);
        }
        let font = s.string(sec, "font");
        if !font.is_empty() {
            batch.set("sub-font", font.as_str());
        }
        let color = s.string(sec, "color");
        if !color.is_empty() {
            batch.set("sub-color", color.as_str());
        }
        let border_color = s.string(sec, "border_color");
        if !border_color.is_empty() {
            batch.set("sub-border-color", border_color.as_str());
        }
        let border_size = s.i64(sec, "border_size");
        if border_size != -1 {
            batch.set("sub-border-size", border_size);
        }
        if let Some(color) =
            logic::subtitle_back_color(&s.string(sec, "background_color"), &s.string(sec, "background_transparency"))
        {
            batch.set("sub-back-color", color.as_str());
        }
        if let Some((align, pos)) = logic::subtitle_placement(&s.string(sec, "placement")) {
            batch.set("sub-align-x", align.as_str());
            batch.set("sub-pos", pos);
        }
        drop(s);
        for (name, value) in batch.0 {
            self.set(&name, value);
        }
    }

    fn other_configuration(&self) -> Vec<(String, String)> {
        logic::parse_other_conf(&self.settings.lock().string(settings::SECTION_OTHER, "other_conf"))
    }

    pub fn set_other_configuration(&self) {
        for (key, value) in self.other_configuration() {
            self.set(key.as_str(), value);
        }
    }

    pub fn set_audio_delay(&self, ms: i64) {
        self.audio_delay_ms.store(ms, Ordering::Relaxed);
        let display_fps = crate::display::current_refresh_rate(self.window_hwnd());
        self.set("audio-delay", self.audio_delay_secs(display_fps));
    }

    /// The requested delay plus the configured one for the refresh rate.
    fn audio_delay_secs(&self, display_fps: f64) -> f64 {
        let key = logic::audio_delay_key(display_fps);
        let fixed = self.settings.lock().f64(settings::SECTION_VIDEO, key);
        (fixed + self.audio_delay_ms.load(Ordering::Relaxed) as f64) / 1000.0
    }

    fn window_hwnd(&self) -> HWND {
        self.window_hwnd.load(Ordering::Relaxed) as HWND
    }

    /// Port of `PlayerComponent::switchDisplayFrameRate`.
    pub fn switch_display_frame_rate(&self) -> bool {
        let (auto_switch, avoid, fullscreen) = {
            let s = self.settings.lock();
            (
                s.bool(settings::SECTION_VIDEO, "refreshrate.auto_switch"),
                s.bool(settings::SECTION_VIDEO, "refreshrate.avoid_25hz_30hz"),
                s.bool(settings::SECTION_MAIN, "fullscreen"),
            )
        };
        let fps = self.playback.lock().media_frame_rate;
        debug!("Video framerate: {fps} fps");
        if !auto_switch {
            return false;
        }
        if !fullscreen && !crate::window::is_fullscreen(&self.app) {
            debug!("Not switching refresh-rate (not in fullscreen mode).");
            return false;
        }
        if fps < 1.0 {
            debug!("Not switching refresh-rate (no known video framerate).");
            return false;
        }
        crate::display::switch_to_best_mode(self.window_hwnd(), fps as f32, avoid)
    }

    // ---- audio devices -----------------------------------------------------

    pub fn audio_device_list(&self) -> Value {
        self.get_json("audio-device-list")
    }

    pub fn update_audio_device_list(&self) {
        let user_device = self.settings.lock().string(settings::SECTION_AUDIO, "device");
        let (options, devices, _found) = logic::audio_device_options(&self.audio_device_list(), &user_device);
        let updates = self
            .settings
            .lock()
            .update_possible_values(settings::SECTION_AUDIO, "device", options);
        settings::commands::emit_updates(&self.app, &updates);

        let old = std::mem::replace(&mut self.playback.lock().audio_devices, devices.clone());
        if !user_device.is_empty() {
            let changed = old.contains(&user_device) != devices.contains(&user_device);
            if changed && !self.audio_reload_pending.swap(true, Ordering::SeqCst) {
                // Debounce: the device may need a moment before it can be opened.
                let app = self.app.clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if let Some(p) = commands::player_from(&app) {
                        p.audio_reload_pending.store(false, Ordering::SeqCst);
                        p.update_audio_device();
                    }
                });
            }
        }
    }

    pub fn update_audio_device(&self) {
        let configured = self.settings.lock().string(settings::SECTION_AUDIO, "device");
        let device = logic::effective_audio_device(&configured, &self.playback.lock().audio_devices);
        if device == "auto" && configured != "auto" && !configured.is_empty() {
            warn!("Not using audio device {configured} because it's not present.");
        }
        self.set("audio-device", device.as_str());
    }

    pub fn set_audio_device(&self, name: &str) {
        self.set("audio-device", name);
    }

    // ---- debug info --------------------------------------------------------

    /// Once the file is open and its size known: the light-mode filters for
    /// 4K, and frame blending if they make room for it.
    pub fn prepare_video(&self) {
        if self.has_mpv_conf {
            return;
        }
        let count = self.get_string("track-list/count").and_then(|c| c.parse::<i64>().ok()).unwrap_or(0);
        let track = |i: i64, key: &str| self.get_string(&format!("track-list/{i}/{key}"));
        // The film, not a cover picture stored as a video track; the default one if marked.
        let films: Vec<i64> = (0..count)
            .filter(|&i| track(i, "type").as_deref() == Some("video") && track(i, "albumart").as_deref() != Some("yes"))
            .collect();
        let width = films
            .iter()
            .find(|&&i| track(i, "default").as_deref() == Some("yes"))
            .or(films.first())
            .and_then(|&i| track(i, "demux-w"))
            .and_then(|w| w.parse::<i64>().ok())
            .unwrap_or(0);
        // The decoder is chosen from the same setting before any frame exists.
        let hwdec = self.get_string("hwdec").unwrap_or_default();
        let d3d11_frames = hwdec.contains("auto") && !hwdec.contains("copy") || hwdec.contains("d3d11va") && !hwdec.contains("copy");
        let light = self.light.load(Ordering::Relaxed);
        let hdr = self.playback.lock().is_hdr;
        let filters = logic::light_video_filters(light, width, hdr, d3d11_frames);
        self.set("vf", filters);
        if !filters.is_empty() {
            info!("light mode for {width} px video: {filters}");
        }
        // Reduced HDR work or no HDR at all leaves weak graphics room to blend;
        // the blend watch still turns it off if frames get lost.
        if light && (!filters.is_empty() || !hdr) {
            self.update_frame_blending(true);
        }
    }

    /// Every 30 s of playback, one log line on how smoothly frames are shown,
    /// so a run on a real device says why it stutters. Counts are since the
    /// file started.
    /// Turns blending off for the rest of the file once the GPU can't keep up
    /// with it (see `logic::BlendWatch`). Checked about once a second.
    pub fn check_blending(&self) {
        if !self.blending.load(Ordering::Relaxed) {
            return;
        }
        let lost = {
            let n = |name: &str| self.get_string(name).and_then(|v| v.parse::<u64>().ok()).unwrap_or(0);
            let mut watch = self.blend_watch.lock();
            // Starting always loses a few frames while shaders and buffers warm up.
            if watch.0.elapsed() < std::time::Duration::from_secs(8) || watch.1.elapsed() < std::time::Duration::from_secs(1) {
                return;
            }
            watch.1 = std::time::Instant::now();
            let lost = n("frame-drop-count") + n("vo-delayed-frame-count");
            let secs = watch.0.elapsed().as_secs_f64();
            if !watch.2.too_many_lost(secs, lost) {
                return;
            }
            lost
        };
        info!("frame blending off: the GPU lost {lost} frames with it");
        self.blending.store(false, Ordering::Relaxed);
        self.set("interpolation", false);
        self.set("video-sync", "audio");
    }

    pub fn log_health(&self) {
        let mut last = self.last_health.lock();
        if last.elapsed() < std::time::Duration::from_secs(30) {
            return;
        }
        *last = std::time::Instant::now();
        drop(last);
        let p = |name: &str| self.get_string(name).unwrap_or_else(|| "-".into());
        info!(
            "playback health: dropped={} late={} mistimed={} decoder-dropped={} fps={} screen={}Hz hwdec={} light={} blending={} gpu={}",
            p("frame-drop-count"),
            p("vo-delayed-frame-count"),
            p("mistimed-frame-count"),
            p("decoder-frame-drop-count"),
            p("estimated-vf-fps"),
            p("display-fps"),
            p("hwdec-current"),
            self.light.load(Ordering::Relaxed),
            p("interpolation"),
            crate::gpu::primary().map_or("-".into(), |a| format!("{} ({} MB)", a.name, a.dedicated_mb)),
        );
    }

    /// One-line snapshot of why playback may be stalling.
    pub fn stall_diagnostics(&self) -> String {
        let p = |name: &str| self.get_string(name).unwrap_or_else(|| "-".into());
        format!(
            "seeking={} paused-for-cache={} cache-speed={}B/s cache-duration={}s buffering={}% hwdec={} vo-dropped={} decoder-dropped={} fps={} pos={}",
            p("seeking"),
            p("paused-for-cache"),
            p("cache-speed"),
            p("demuxer-cache-duration"),
            p("cache-buffering-state"),
            p("hwdec-current"),
            p("frame-drop-count"),
            p("decoder-frame-drop-count"),
            p("estimated-vf-fps"),
            p("playback-time"),
        )
    }

    pub fn video_information(&self) -> String {
        if self.get_bool("idle-active") {
            return String::new();
        }
        let p = |name: &str| self.get_string(name).unwrap_or_else(|| "-".into());
        format!(
            "File:\nURL: {}\nContainer: {}\n\nVideo:\nCodec: {}\nSize: {}x{}\nFPS: {}\nHardware Decoding: {} ({})\n\nAudio:\nCodec: {}\nOutput driver: {}\n\nPerformance:\nA/V: {}\nDropped frames: {}\n\nCache:\nSeconds: {}\nBuffering: {}\nSpeed: {}\n",
            p("path"),
            p("file-format"),
            p("video-codec"),
            p("video-params/dw"),
            p("video-params/dh"),
            p("container-fps"),
            p("hwdec-current"),
            p("hwdec-interop"),
            p("audio-codec"),
            p("current-ao"),
            p("avsync"),
            p("vo-drop-frame-count"),
            p("demuxer-cache-duration"),
            p("cache-buffering-state"),
            p("cache-speed"),
        )
    }
}

/// Free bytes available to the current user on the volume holding `path`.
fn free_disk_space(path: &std::path::Path) -> Option<i64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
    let mut free_to_caller: u64 = 0;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut free_to_caller,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        warn!("GetDiskFreeSpaceExW failed for {}", path.display());
        return None;
    }
    Some(free_to_caller.min(i64::MAX as u64) as i64)
}
