use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::Arc;

#[derive(Default)]
pub struct SearchRequest {
    generation: u64,
    query: Option<String>,
    pending: Option<Arc<AtomicBool>>,
}

impl SearchRequest {
    pub fn invalidate(&mut self) {
        if let Some(pending) = self.pending.take() {
            pending.store(true, Relaxed);
        }
        self.generation += 1;
        self.query = None;
    }

    pub fn begin(&mut self, query: Option<&str>, auto: bool) -> Option<(u64, Arc<AtomicBool>)> {
        if query.is_some() && self.query.as_deref() == query && (auto || self.busy()) {
            return None;
        }
        self.invalidate();
        self.query = query.map(str::to_owned);
        let cancel = Arc::new(AtomicBool::new(false));
        self.pending = Some(cancel.clone());
        Some((self.generation, cancel))
    }

    pub fn finish(&mut self, generation: u64) -> bool {
        generation == self.generation && self.pending.take().is_some()
    }

    pub fn is_pending(&self, generation: u64) -> bool {
        generation == self.generation && self.busy()
    }

    pub fn busy(&self) -> bool {
        self.pending.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_current_pending_query_can_publish_partial_results() {
        let mut search = SearchRequest::default();
        let (old, _) = search.begin(Some("old"), false).unwrap();
        let (current, _) = search.begin(Some("new"), false).unwrap();
        assert!(!search.is_pending(old));
        assert!(search.is_pending(current));
        assert!(search.finish(current));
        assert!(!search.is_pending(current));
    }

    #[test]
    fn manual_submit_reuses_pending_auto_search() {
        let mut search = SearchRequest::default();
        let (generation, cancel) = search.begin(Some("кино"), true).unwrap();
        assert!(search.begin(Some("кино"), false).is_none());
        assert!(!cancel.load(Relaxed));
        assert!(search.finish(generation));
        assert!(search.begin(Some("кино"), true).is_none());
        assert!(search.begin(Some("кино"), false).is_some());
    }

    #[test]
    fn editing_query_cancels_pending_search_and_rejects_its_result() {
        let mut search = SearchRequest::default();
        let (old, cancel) = search.begin(Some("old"), false).unwrap();
        search.invalidate();
        assert!(cancel.load(Relaxed));
        assert!(!search.busy());
        let (new, _) = search.begin(Some("new"), true).unwrap();
        assert!(!search.finish(old));
        assert!(search.busy());
        assert!(search.finish(new));
        assert!(!search.finish(new));
    }
}
