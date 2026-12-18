use super::*;

fn batch() -> Batch {
    let mut b = Batch::default();
    b.set("hwdec", "no");
    b.set("demuxer-max-bytes", 1024_i64);
    b.set("panscan", 0.5);
    b.set("keepaspect", true);
    b.set("hwdec", String::from("auto"));
    b
}

#[test]
fn an_unchanged_batch_is_sent_once() {
    let mut sent = SentConfig::default();
    assert!(sent.update(&batch()));
    assert!(!sent.update(&batch()));
    let mut other = batch();
    other.set("deinterlace", "yes");
    assert!(sent.update(&other));
    assert!(sent.update(&batch()));
}

#[test]
fn setting_an_option_elsewhere_forces_a_resend_only_when_it_differs() {
    let mut sent = SentConfig::default();
    sent.changed_elsewhere("hwdec", &"no".into());
    sent.update(&batch());
    sent.changed_elsewhere("volume", &50.0.into());
    // the later of the two hwdec entries is what mpv has
    sent.changed_elsewhere("hwdec", &"auto".into());
    assert!(!sent.update(&batch()));
    sent.changed_elsewhere("hwdec", &"no".into());
    assert!(sent.update(&batch()));
}

#[test]
fn invalidate_forces_a_resend() {
    let mut sent = SentConfig::default();
    sent.update(&batch());
    sent.invalidate();
    assert!(sent.update(&batch()));
}

#[test]
fn only_unknown_names_count_as_unknown() {
    use libmpv2::Error;
    use libmpv2_sys as sys;
    assert!(is_unknown_name(&Error::Raw(sys::mpv_error_MPV_ERROR_PROPERTY_NOT_FOUND)));
    assert!(is_unknown_name(&Error::Raw(sys::mpv_error_MPV_ERROR_OPTION_NOT_FOUND)));
    assert!(!is_unknown_name(&Error::Raw(sys::mpv_error_MPV_ERROR_PROPERTY_UNAVAILABLE)));
    assert!(!is_unknown_name(&Error::Raw(sys::mpv_error_MPV_ERROR_INVALID_PARAMETER)));
}
