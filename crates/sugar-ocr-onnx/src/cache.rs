use std::collections::VecDeque;

use sugar_vision::{OcrResult, OcrSite, Rect};

const CAPACITY: usize = 96;
type Key = (OcrSite, Rect, [u8; 32]);

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct OcrCacheStats {
    pub hits: u64,
    pub misses: u64,
    pub entries: usize,
}

#[derive(Default)]
pub(crate) struct OcrCache {
    entries: VecDeque<(Key, Option<OcrResult>)>,
    stats: OcrCacheStats,
}

impl OcrCache {
    pub(crate) fn lookup(&mut self, key: Key) -> Option<Option<OcrResult>> {
        let Some(index) = self.entries.iter().position(|entry| entry.0 == key) else {
            self.stats.misses = self.stats.misses.saturating_add(1);
            return None;
        };
        let entry = self.entries.remove(index).expect("index from this cache");
        let value = entry.1.clone();
        self.entries.push_back(entry);
        self.stats.hits = self.stats.hits.saturating_add(1);
        Some(value)
    }

    pub(crate) fn insert(&mut self, key: Key, value: Option<OcrResult>) {
        if self.entries.len() == CAPACITY {
            self.entries.pop_front();
        }
        self.entries.push_back((key, value));
    }

    pub(crate) fn clear(&mut self) {
        self.entries.clear();
    }

    pub(crate) fn stats(&self) -> OcrCacheStats {
        OcrCacheStats {
            entries: self.entries.len(),
            ..self.stats
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lru_distinguishes_missing_and_cached_empty_and_evicts_the_oldest_hit() {
        let rect = Rect {
            x: 10,
            y: 20,
            w: 30,
            h: 40,
        };
        let key = |byte| (OcrSite::CrystalDialog, rect, [byte; 32]);
        let mut cache = OcrCache::default();
        for n in 0..CAPACITY as u8 {
            assert!(cache.lookup(key(n)).is_none());
            cache.insert(key(n), None);
        }
        assert_eq!(cache.lookup(key(0)), Some(None));
        cache.insert(key(CAPACITY as u8), Some(OcrResult::Number(7)));
        assert!(cache.lookup(key(1)).is_none());
        assert!(
            cache
                .lookup((OcrSite::ShopCredits, rect, [0; 32]))
                .is_none()
        );
        assert!(
            cache
                .lookup((OcrSite::CrystalDialog, Rect { x: 11, ..rect }, [0; 32]))
                .is_none()
        );
        assert_eq!(cache.stats().entries, CAPACITY);
        cache.clear();
        assert!(cache.lookup(key(0)).is_none());
    }
}
