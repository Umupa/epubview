use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::images::DecodedImage;

pub const DEFAULT_IMAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ImageCacheStats {
    pub current_bytes: usize,
    pub max_bytes: usize,
    pub entries: usize,
    pub hits: u64,
    pub misses: u64,
}

struct CacheEntry {
    image: Arc<DecodedImage>,
    bytes: usize,
    last_used: u64,
}

struct CacheInner {
    max_bytes: usize,
    current_bytes: usize,
    tick: u64,
    hits: u64,
    misses: u64,
    map: HashMap<String, CacheEntry>,
}

pub struct ImageCache {
    inner: Mutex<CacheInner>,
}

impl ImageCache {
    pub fn new(max_bytes: usize) -> Self {
        Self {
            inner: Mutex::new(CacheInner {
                max_bytes,
                current_bytes: 0,
                tick: 0,
                hits: 0,
                misses: 0,
                map: HashMap::new(),
            }),
        }
    }

    pub fn default_64mb() -> Self {
        Self::new(DEFAULT_IMAGE_CACHE_BYTES)
    }

    pub fn get(&self, href: &str) -> Option<Arc<DecodedImage>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tick = inner.tick.wrapping_add(1);
        let tick = inner.tick;
        if let Some(entry) = inner.map.get_mut(href) {
            entry.last_used = tick;
            let img = Arc::clone(&entry.image);
            inner.hits += 1;
            Some(img)
        } else {
            inner.misses += 1;
            None
        }
    }

    pub fn peek(&self, href: &str) -> Option<Arc<DecodedImage>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.tick = inner.tick.wrapping_add(1);
        let tick = inner.tick;
        if let Some(entry) = inner.map.get_mut(href) {
            entry.last_used = tick;
            let img = Arc::clone(&entry.image);
            inner.hits += 1;
            Some(img)
        } else {
            None
        }
    }

    pub fn insert(&self, href: String, image: Arc<DecodedImage>) {
        let bytes = image.byte_len();
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if bytes > inner.max_bytes {
            return;
        }
        if let Some(old) = inner.map.remove(&href) {
            inner.current_bytes = inner.current_bytes.saturating_sub(old.bytes);
        }
        while inner.current_bytes.saturating_add(bytes) > inner.max_bytes {
            let Some(oldest_key) = inner
                .map
                .iter()
                .min_by_key(|(_, e)| e.last_used)
                .map(|(k, _)| k.clone())
            else {
                break;
            };
            if let Some(evicted) = inner.map.remove(&oldest_key) {
                inner.current_bytes = inner.current_bytes.saturating_sub(evicted.bytes);
            }
        }
        inner.tick = inner.tick.wrapping_add(1);
        let tick = inner.tick;
        inner.current_bytes = inner.current_bytes.saturating_add(bytes);
        inner.map.insert(
            href,
            CacheEntry {
                image,
                bytes,
                last_used: tick,
            },
        );
    }

    pub fn remove(&self, href: &str) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(old) = inner.map.remove(href) {
            inner.current_bytes = inner.current_bytes.saturating_sub(old.bytes);
        }
    }

    pub fn clear(&self) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.map.clear();
        inner.current_bytes = 0;
    }

    pub fn stats(&self) -> ImageCacheStats {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        ImageCacheStats {
            current_bytes: inner.current_bytes,
            max_bytes: inner.max_bytes,
            entries: inner.map.len(),
            hits: inner.hits,
            misses: inner.misses,
        }
    }
}

impl Default for ImageCache {
    fn default() -> Self {
        Self::default_64mb()
    }
}
