use super::*;

#[test]
fn a_lone_seek_is_exact() {
    let mut g = SeekGate::default();
    assert_eq!(g.request(5000), Precision::Exact);
    assert_eq!(g.reported_position(4.9), 4.9);
    assert_eq!(g.restarted(), None);
    // finished, so the next one is a lone seek again
    assert_eq!(g.request(9000), Precision::Exact);
}

#[test]
fn scrubbing_previews_then_ends_on_the_exact_newest_target() {
    let mut g = SeekGate::default();
    assert_eq!(g.request(1000), Precision::Exact);
    assert_eq!(g.request(2000), Precision::Keyframe);
    assert_eq!(g.request(3000), Precision::Keyframe);
    assert_eq!(g.reported_position(2.2), 3.0);
    assert_eq!(g.restarted(), Some(3000));
    // still moving: the exact seek is replaced by a preview of the new target
    assert_eq!(g.reported_position(2.2), 3.0);
    assert_eq!(g.request(4000), Precision::Keyframe);
    assert_eq!(g.restarted(), Some(4000));
    assert_eq!(g.restarted(), None);
    assert_eq!(g.reported_position(4.1), 4.1);
}

#[test]
fn the_last_target_is_kept_until_the_file_changes() {
    let mut g = SeekGate::default();
    assert_eq!(g.last_target(), None);
    g.request(5000);
    g.request(7000);
    g.restarted();
    g.restarted();
    assert_eq!(g.last_target(), Some(7000));
    g.reset();
    assert_eq!(g.last_target(), None);
}

#[test]
fn restart_without_a_seek_and_reset_leave_nothing_due() {
    let mut g = SeekGate::default();
    assert_eq!(g.restarted(), None);
    g.request(1);
    g.request(2);
    g.reset();
    assert_eq!(g.restarted(), None);
    assert_eq!(g.request(3), Precision::Exact);
}

#[test]
fn flags() {
    assert_eq!(Precision::Exact.flags(), "absolute+exact");
    assert_eq!(Precision::Keyframe.flags(), "absolute+keyframes");
}
