//! Bookkeeping for external tracks mpv is still downloading (`sub-add` /
//! `audio-add` run asynchronously): which download a finished command belongs
//! to, and whether its track is still the one the user wants.

use super::MediaType;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingAdd {
    request: u64,
    pub target: MediaType,
    pub id: String,
    pub url: String,
    /// Still the newest selection of its type for the current file.
    pub wanted: bool,
    /// Belongs to the file that is playing (mpv aborts the others).
    current_file: bool,
    /// An mpv hook to continue once the track is there.
    pub hook: Option<u64>,
}

#[derive(Debug, Default)]
pub struct TrackAdds {
    last_request: u64,
    pending: Vec<PendingAdd>,
}

impl TrackAdds {
    /// A newer selection of this type was made.
    pub fn supersede(&mut self, target: MediaType) {
        for p in self.pending.iter_mut().filter(|p| p.target == target) {
            p.wanted = false;
        }
    }

    /// The file changed: no pending track belongs to it.
    pub fn file_changed(&mut self) {
        for p in &mut self.pending {
            p.wanted = false;
            p.current_file = false;
        }
    }

    /// If `url` is already being downloaded for the current file, makes it the
    /// wanted track again and returns true.
    pub fn resume(&mut self, target: MediaType, id: &str, url: &str) -> bool {
        match self.pending.iter_mut().find(|p| p.current_file && p.target == target && p.url == url) {
            Some(p) => {
                p.wanted = true;
                p.id = id.to_string();
                true
            }
            None => false,
        }
    }

    /// Registers a download; returns the id for the asynchronous command.
    pub fn begin(&mut self, target: MediaType, id: &str, url: &str, hook: Option<u64>) -> u64 {
        self.last_request += 1;
        self.pending.push(PendingAdd {
            request: self.last_request,
            target,
            id: id.to_string(),
            url: url.to_string(),
            wanted: true,
            current_file: true,
            hook,
        });
        self.last_request
    }

    /// The command finished (or failed).
    pub fn finish(&mut self, request: u64) -> Option<PendingAdd> {
        let index = self.pending.iter().position(|p| p.request == request)?;
        Some(self.pending.remove(index))
    }
}

#[cfg(test)]
#[path = "tracks_tests.rs"]
mod tests;
