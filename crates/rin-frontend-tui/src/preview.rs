//! Local cache state for remote attachment previews.
//!
//! Requests are keyed by application-level identifiers so stale replies and
//! duplicate requests are rejected before bytes reach the local cache.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;

/// Cached preview paths, in-flight requests and permanently failed paths.
#[derive(Debug, Default)]
pub struct PreviewCache {
    paths: HashMap<String, PathBuf>,
    pending: HashMap<u32, String>,
    failed: HashSet<String>,
    open_when_ready: Option<String>,
}

impl PreviewCache {
    /// Returns the local cached path for a backend attachment path.
    #[must_use]
    pub fn local_path(&self, backend_path: &str) -> Option<&PathBuf> {
        self.paths.get(backend_path)
    }

    /// Returns whether a preview request for this path is in flight.
    #[must_use]
    pub fn is_pending(&self, backend_path: &str) -> bool {
        self.pending.values().any(|path| path == backend_path)
    }

    /// Returns whether a preview request failed for this path.
    #[must_use]
    pub fn is_failed(&self, backend_path: &str) -> bool {
        self.failed.contains(backend_path)
    }

    /// Returns whether a missing preview should be requested.
    #[must_use]
    pub fn wants(&self, backend_path: &str) -> bool {
        !self.paths.contains_key(backend_path)
            && !self.failed.contains(backend_path)
            && !self.is_pending(backend_path)
    }

    /// Records one in-flight question.
    pub fn start_request(&mut self, request: u32, backend_path: &str) {
        self.pending.insert(request, backend_path.to_string());
    }

    /// Drops one in-flight request without marking the path failed.
    pub fn cancel_request(&mut self, request: u32) {
        self.pending.remove(&request);
    }

    /// Returns whether a reply matches the pending request and path.
    #[must_use]
    pub fn matches_request(&self, request: u32, backend_path: &str) -> bool {
        self.pending
            .get(&request)
            .is_some_and(|path| path == backend_path)
    }

    /// Stores a successful local cache path and clears failure state for it.
    pub fn finish_ok(&mut self, request: u32, backend_path: &str, local: PathBuf) {
        self.pending.remove(&request);
        self.failed.remove(backend_path);
        self.paths.insert(backend_path.to_string(), local);
    }

    /// Marks a request path failed once and forgets any pending open request.
    pub fn finish_failed(&mut self, request: u32, backend_path: &str) {
        self.pending.remove(&request);
        self.failed.insert(backend_path.to_string());
        if self.open_when_ready.as_deref() == Some(backend_path) {
            self.open_when_ready = None;
        }
    }

    /// Remembers a path to open automatically after its preview arrives.
    pub fn request_open(&mut self, backend_path: &str) {
        self.open_when_ready = Some(backend_path.to_string());
    }

    /// Consumes the pending open request when it names this path.
    pub fn take_open_ready(&mut self, backend_path: &str) -> bool {
        if self.open_when_ready.as_deref() == Some(backend_path) {
            self.open_when_ready = None;
            true
        } else {
            false
        }
    }

    /// Clears in-flight requests after reconnecting while keeping cached paths.
    pub fn clear_pending(&mut self) {
        self.pending.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::PreviewCache;
    use std::path::PathBuf;

    #[test]
    fn requests_missing_paths_once_until_they_finish() {
        let mut cache = PreviewCache::default();
        assert!(cache.wants("cas/a.png"));
        cache.start_request(1, "cas/a.png");
        assert!(!cache.wants("cas/a.png"));
        assert!(cache.matches_request(1, "cas/a.png"));
        assert!(!cache.matches_request(2, "cas/a.png"));
        cache.finish_ok(1, "cas/a.png", PathBuf::from("/cache/a.png"));
        assert_eq!(
            cache.local_path("cas/a.png"),
            Some(&PathBuf::from("/cache/a.png"))
        );
        assert!(!cache.wants("cas/a.png"));
    }

    #[test]
    fn failures_are_recorded_once_and_clear_open_request() {
        let mut cache = PreviewCache::default();
        cache.start_request(4, "cas/b.png");
        cache.request_open("cas/b.png");
        cache.finish_failed(4, "cas/b.png");
        assert!(cache.is_failed("cas/b.png"));
        assert!(!cache.wants("cas/b.png"));
        assert!(!cache.take_open_ready("cas/b.png"));
        assert!(!cache.matches_request(4, "cas/b.png"));
    }

    #[test]
    fn opening_waits_for_the_matching_preview() {
        let mut cache = PreviewCache::default();
        cache.start_request(7, "cas/c.png");
        cache.request_open("cas/c.png");
        cache.finish_ok(7, "cas/c.png", PathBuf::from("/cache/c.png"));
        assert!(cache.take_open_ready("cas/c.png"));
        assert!(!cache.take_open_ready("cas/c.png"));
    }

    #[test]
    fn reconnect_clears_in_flight_requests_but_keeps_paths() {
        let mut cache = PreviewCache::default();
        cache.finish_ok(1, "cas/a.png", PathBuf::from("/cache/a.png"));
        cache.start_request(2, "cas/b.png");
        cache.clear_pending();
        assert!(!cache.is_pending("cas/b.png"));
        assert!(cache.wants("cas/b.png"));
        assert!(cache.local_path("cas/a.png").is_some());
    }
}
