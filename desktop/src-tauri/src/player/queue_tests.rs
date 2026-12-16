use super::*;
use std::sync::Arc;

fn drain(q: &OrderedQueue<&'static str>) -> Vec<&'static str> {
    let n = q.jobs.lock().len();
    (0..n).map(|_| q.pop()).collect()
}

#[test]
fn jobs_keep_their_order() {
    let q = OrderedQueue::default();
    for (kind, job) in [(Kind::Barrier, "load"), (Kind::Seek, "seek"), (Kind::Neutral, "volume"), (Kind::Barrier, "stop")] {
        assert_eq!(q.push(kind, job), None);
    }
    assert_eq!(drain(&q), ["load", "seek", "volume", "stop"]);
}

#[test]
fn newest_seek_replaces_the_queued_one() {
    let q = OrderedQueue::default();
    q.push(Kind::Seek, "seek 1");
    assert_eq!(q.push(Kind::Seek, "seek 2"), Some("seek 1"));
    q.push(Kind::Neutral, "pause");
    assert_eq!(q.push(Kind::Seek, "seek 3"), Some("seek 2"));
    assert_eq!(drain(&q), ["pause", "seek 3"]);
}

#[test]
fn seeks_are_not_merged_across_a_barrier() {
    let q = OrderedQueue::default();
    q.push(Kind::Seek, "seek 1");
    q.push(Kind::Barrier, "load");
    q.push(Kind::Neutral, "volume");
    assert_eq!(q.push(Kind::Seek, "seek 2"), None);
    assert_eq!(drain(&q), ["seek 1", "load", "volume", "seek 2"]);
}

#[test]
fn only_queries_queued_means_nothing_to_replace() {
    let q = OrderedQueue::default();
    q.push(Kind::Neutral, "position");
    assert_eq!(q.push(Kind::Seek, "seek"), None);
}

#[test]
fn pop_waits_for_a_job() {
    let q = Arc::new(OrderedQueue::default());
    let other = q.clone();
    let reader = std::thread::spawn(move || other.pop());
    std::thread::sleep(std::time::Duration::from_millis(20));
    q.push(Kind::Barrier, "late");
    assert_eq!(reader.join().unwrap(), "late");
}
