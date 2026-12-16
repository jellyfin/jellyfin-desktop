use super::*;
use MediaType::{Audio, Subtitle};

#[test]
fn a_finished_download_is_wanted_unless_superseded() {
    let mut t = TrackAdds::default();
    let a = t.begin(Subtitle, "", "http://s/a.srt", None);
    let done = t.finish(a).unwrap();
    assert!(done.wanted);
    assert_eq!((done.target, done.url.as_str(), done.hook), (Subtitle, "http://s/a.srt", None));
    assert_eq!(t.finish(a), None);

    let a = t.begin(Subtitle, "", "a", None);
    t.supersede(Subtitle);
    let b = t.begin(Subtitle, "", "b", None);
    // replies may come in any order
    assert!(t.finish(b).unwrap().wanted);
    assert!(!t.finish(a).unwrap().wanted);
}

#[test]
fn audio_and_subtitle_selections_are_independent() {
    let mut t = TrackAdds::default();
    let audio = t.begin(Audio, "2", "a.mka", Some(7));
    t.supersede(Subtitle);
    let done = t.finish(audio).unwrap();
    assert!(done.wanted);
    assert_eq!((done.id.as_str(), done.hook), ("2", Some(7)));
}

#[test]
fn reselecting_a_running_download_does_not_start_it_again() {
    let mut t = TrackAdds::default();
    let a = t.begin(Subtitle, "", "a", None);
    t.supersede(Subtitle);
    assert!(!t.resume(Subtitle, "", "b"));
    assert!(!t.resume(Audio, "", "a"));
    assert!(t.resume(Subtitle, "3", "a"));
    let done = t.finish(a).unwrap();
    assert!(done.wanted);
    assert_eq!(done.id, "3");
}

#[test]
fn a_new_file_drops_downloads_but_keeps_their_hooks() {
    let mut t = TrackAdds::default();
    let a = t.begin(Audio, "", "a", Some(4));
    t.file_changed();
    assert!(!t.resume(Audio, "", "a"), "the old file's download is being aborted");
    let done = t.finish(a).unwrap();
    assert!(!done.wanted);
    assert_eq!(done.hook, Some(4));
}
