use super::*;

fn t0() -> Instant {
    Instant::now()
}

#[test]
fn idle_tracker_reports_nothing() {
    let mut t = Tracker::new();
    assert_eq!(t.update(t0()), StateUpdate::default());
    assert_eq!(t.state, State::Finished);
    assert_eq!(State::Finished.name(), "finished");
    assert_eq!(State::Buffering.name(), "buffering");
    assert_eq!(State::Error.name(), "error");
    assert_eq!(State::Canceled.name(), "canceled");
    let _ = Tracker::default();
}

#[test]
fn start_buffers_then_plays_then_pauses() {
    let mut t = Tracker::new();
    t.start_file();
    let u = t.update(t0());
    assert_eq!(u.transition, Some((State::Buffering, State::Finished)));
    // entering buffering resets the 100% marker to 0 and reports it
    assert_eq!(u.buffering_percent, Some(0));
    assert_eq!(u.video_active, None);

    t.buffering_percentage = 40;
    let u = t.update(t0());
    assert_eq!(u.transition, None);
    assert_eq!(u.buffering_percent, Some(40));
    // same percentage again: nothing new
    assert_eq!(t.update(t0()).buffering_percent, None);

    t.playback_active = true;
    t.window_visible = true;
    let u = t.update(t0());
    assert_eq!(u.transition, Some((State::Playing, State::Buffering)));
    assert_eq!(u.video_active, Some(true));
    assert_eq!(u.buffering_percent, None);

    t.paused = true;
    let u = t.update(t0());
    assert_eq!(u.transition, Some((State::Paused, State::Playing)));
    assert_eq!(u.video_active, Some(false));

    t.paused = false;
    assert_eq!(t.update(t0()).transition, Some((State::Playing, State::Paused)));
}

#[test]
fn end_reasons_map_to_states() {
    let mut t = Tracker::new();
    t.start_file();
    t.playback_active = true;
    t.update(t0());

    t.end_file(EndReason::Stop);
    assert_eq!(t.update(t0()).transition, Some((State::Canceled, State::Playing)));

    // mpv reports core-idle again before the next file starts
    t.playback_active = false;
    t.start_file();
    t.update(t0());
    t.end_file(EndReason::Error);
    assert_eq!(t.update(t0()).transition, Some((State::Error, State::Buffering)));
    assert_eq!(t.playback_error, "playback error");

    t.start_file();
    t.update(t0());
    t.end_file(EndReason::Eof);
    assert_eq!(t.update(t0()).transition, Some((State::Finished, State::Buffering)));
    assert!(t.playback_error.is_empty() && !t.playback_canceled);
}

#[test]
fn mpv_end_reasons() {
    use libmpv2_sys as sys;
    assert_eq!(EndReason::from_mpv(sys::mpv_end_file_reason_MPV_END_FILE_REASON_ERROR), Some(EndReason::Error));
    assert_eq!(EndReason::from_mpv(sys::mpv_end_file_reason_MPV_END_FILE_REASON_STOP), Some(EndReason::Stop));
    assert_eq!(EndReason::from_mpv(sys::mpv_end_file_reason_MPV_END_FILE_REASON_EOF), Some(EndReason::Eof));
    assert_eq!(EndReason::from_mpv(sys::mpv_end_file_reason_MPV_END_FILE_REASON_QUIT), Some(EndReason::Eof));
    // a playlist goes on with its first entry
    assert_eq!(EndReason::from_mpv(sys::mpv_end_file_reason_MPV_END_FILE_REASON_REDIRECT), None);
}

#[test]
fn a_file_that_ends_far_from_its_end_ended_early() {
    let now = t0();
    let mut t = Tracker::new();
    t.start_file();
    assert!(!t.ended_early(None), "unknown length");
    t.duration = 3600.0;
    t.position_update(1200.0, now);
    assert!(t.ended_early(None));
    // a seek to the end can finish the file before its position is reported
    assert!(!t.ended_early(Some(3599.0)));
    assert!(t.ended_early(Some(600.0)));
    // less than 5 % left
    t.position_update(3500.0, now);
    assert!(!t.ended_early(None));
    // less than 30 seconds left
    t.duration = 60.0;
    t.position_update(35.0, now);
    assert!(!t.ended_early(None));
    // nothing carries over to the next file
    t.start_file();
    t.duration = 3600.0;
    assert!(t.ended_early(None));
}

#[test]
fn video_active_needs_a_visible_window() {
    let mut t = Tracker::new();
    t.start_file();
    t.playback_active = true;
    let u = t.update(t0());
    assert_eq!(u.transition, Some((State::Playing, State::Finished)));
    assert_eq!(u.video_active, None);
    t.window_visible = true;
    assert_eq!(t.update(t0()).video_active, Some(true));
    t.window_visible = false;
    assert_eq!(t.update(t0()).video_active, Some(false));
}

#[test]
fn position_reports_are_rate_limited_but_seeks_pass() {
    let mut t = Tracker::new();
    let start = Instant::now();
    // first report after the interval
    assert_eq!(t.position_update(0.5, start + POSITION_INTERVAL), Some(500));
    // tiny advance right after: suppressed
    assert_eq!(t.position_update(0.52, start + POSITION_INTERVAL + Duration::from_millis(10)), None);
    // below the 15 ms jitter threshold even when due
    assert_eq!(t.position_update(0.51, start + 2 * POSITION_INTERVAL), None);
    // a seek goes through immediately
    assert_eq!(t.position_update(42.0, start + POSITION_INTERVAL + Duration::from_millis(20)), Some(42000));
    // due again after the interval
    assert_eq!(t.position_update(42.3, start + 3 * POSITION_INTERVAL), Some(42300));
    // negative positions clamp to 0
    assert_eq!(t.position_update(-5.0, start + 10 * POSITION_INTERVAL), Some(0));
}

#[test]
fn cache_ranges_convert_to_ticks() {
    let ranges = cache_ranges(r#"{"seekable-ranges":[{"start":0.5,"end":12.25},{"start":100,"end":101}]}"#);
    assert_eq!(ranges, vec![json!({"start": 5_000_000, "end": 122_500_000}), json!({"start": 1_000_000_000, "end": 1_010_000_000})]);
    assert!(cache_ranges("{}").is_empty());
    assert!(cache_ranges("not json").is_empty());
    assert_eq!(cache_ranges(r#"{"seekable-ranges":[{}]}"#), vec![json!({"start": 0, "end": 0})]);
}

fn cache_json(end: f64) -> String {
    format!(r#"{{"seekable-ranges":[{{"start":0,"end":{end}}}]}}"#)
}

fn reported_end(ranges: Option<Vec<Value>>) -> Option<i64> {
    ranges.map(|r| r[0]["end"].as_i64().unwrap() / 10_000_000)
}

#[test]
fn ranges_are_rate_limited_and_the_newest_is_delivered() {
    let mut r = RangeReporter::default();
    let t = t0();
    assert_eq!(r.poll(t), None);
    assert_eq!(reported_end(r.offer(&cache_json(10.0), t)), Some(10));
    assert_eq!(r.offer(&cache_json(20.0), t + Duration::from_millis(150)), None);
    assert_eq!(r.offer(&cache_json(30.0), t + Duration::from_millis(300)), None);
    // no further change from mpv: the held-back state still goes out, once
    assert_eq!(reported_end(r.poll(t + RANGES_INTERVAL)), Some(30));
    assert_eq!(r.poll(t + RANGES_INTERVAL * 10), None);
}

#[test]
fn unchanged_ranges_are_not_reported_again() {
    let mut r = RangeReporter::default();
    let t = t0();
    r.offer(&cache_json(10.0), t);
    assert_eq!(r.offer(&cache_json(10.0), t + RANGES_INTERVAL * 10), None);
    r.reset();
    assert_eq!(reported_end(r.offer(&cache_json(10.0), t)), Some(10));
}

#[test]
fn small_changes_wait_longer_but_structural_ones_do_not() {
    let mut r = RangeReporter::default();
    let t = t0();
    r.offer(&cache_json(10.0), t);
    assert_eq!(r.offer(&cache_json(10.5), t + RANGES_INTERVAL), None);
    assert!(r.poll(t + RANGES_INTERVAL_SMALL).is_some());
    let two = r#"{"seekable-ranges":[{"start":0,"end":10.5},{"start":60,"end":61}]}"#;
    assert_eq!(r.offer(two, t + RANGES_INTERVAL_SMALL + RANGES_INTERVAL).map(|v| v.len()), Some(2));
}
