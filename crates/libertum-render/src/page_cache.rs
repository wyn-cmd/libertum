//! LRU page bitmap cache with a byte cap (PLAN §4.4).

use std::collections::HashMap;
use std::hash::{BuildHasher, Hasher};
use std::sync::Arc;

use tiny_skia::Pixmap;

/// Fast non-cryptographic hasher for internal integer-keyed caches (glyph, strip and page caches).
#[derive(Default)]
pub(crate) struct FastHasher {
    state: u64,
}

const FX_K: u64 = 0x517c_c1b7_2722_0a95;

impl FastHasher {
    #[inline]
    fn add_word(&mut self, word: u64) {
        self.state = (self.state.rotate_left(5) ^ word).wrapping_mul(FX_K);
    }
}

impl Hasher for FastHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.state
    }

    #[inline]
    fn write(&mut self, mut bytes: &[u8]) {
        while bytes.len() >= 8 {
            let word = u64::from_ne_bytes(bytes[..8].try_into().unwrap());
            self.add_word(word);
            bytes = &bytes[8..];
        }
        if bytes.len() >= 4 {
            let word = u32::from_ne_bytes(bytes[..4].try_into().unwrap()) as u64;
            self.add_word(word);
            bytes = &bytes[4..];
        }
        if bytes.len() >= 2 {
            let word = u16::from_ne_bytes(bytes[..2].try_into().unwrap()) as u64;
            self.add_word(word);
            bytes = &bytes[2..];
        }
        if let Some(&b) = bytes.first() {
            self.add_word(b as u64);
        }
    }

    #[inline]
    fn write_u8(&mut self, i: u8) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u16(&mut self, i: u16) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u32(&mut self, i: u32) {
        self.add_word(u64::from(i));
    }

    #[inline]
    fn write_u64(&mut self, i: u64) {
        self.add_word(i);
    }

    #[inline]
    fn write_usize(&mut self, i: usize) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_i8(&mut self, i: i8) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_i16(&mut self, i: i16) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_i32(&mut self, i: i32) {
        self.add_word(i as u64);
    }

    #[inline]
    fn write_i64(&mut self, i: i64) {
        self.add_word(i as u64);
    }
}

#[derive(Clone, Copy, Default)]
pub(crate) struct FastBuildHasher;

impl BuildHasher for FastBuildHasher {
    type Hasher = FastHasher;

    #[inline]
    fn build_hasher(&self) -> Self::Hasher {
        FastHasher::default()
    }
}

/// Default cap on cached page bitmaps: 64 MB.
pub const DEFAULT_PAGE_CACHE_BYTES: usize = 64 * 1024 * 1024;

/// Cache key: (page index, page content hash, scale bits). The scale is the product of zoom
/// and the window scale factor.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PageKey {
    pub page: usize,
    pub content_hash: u64,
    pub scale_bits: u32,
}

const NONE: usize = usize::MAX;

struct Node {
    key: PageKey,
    pixmap: Arc<Pixmap>,
    bytes: usize,
    prev: usize,
    next: usize,
}

/// Least-recently-used cache of rendered pages, evicting oldest-first until under the cap.
/// Backed by a flat intrusive doubly-linked list so lookups and promotions are O(1) with no
/// heap allocations.
pub struct PageCache {
    map: HashMap<PageKey, usize, FastBuildHasher>,
    nodes: Vec<Node>,
    free: Vec<usize>,
    /// Most-recently-used node.
    head: usize,
    /// Least-recently-used node.
    tail: usize,
    bytes: usize,
    cap_bytes: usize,
}

impl PageCache {
    pub fn new(cap_bytes: usize) -> Self {
        Self {
            map: HashMap::with_hasher(FastBuildHasher),
            nodes: Vec::new(),
            free: Vec::new(),
            head: NONE,
            tail: NONE,
            bytes: 0,
            cap_bytes,
        }
    }

    #[inline]
    fn unlink(&mut self, idx: usize) {
        let (prev, next) = (self.nodes[idx].prev, self.nodes[idx].next);
        if prev != NONE {
            self.nodes[prev].next = next;
        } else {
            self.head = next;
        }
        if next != NONE {
            self.nodes[next].prev = prev;
        } else {
            self.tail = prev;
        }
        self.nodes[idx].prev = NONE;
        self.nodes[idx].next = NONE;
    }

    #[inline]
    fn push_front(&mut self, idx: usize) {
        self.nodes[idx].prev = NONE;
        self.nodes[idx].next = self.head;
        if self.head != NONE {
            self.nodes[self.head].prev = idx;
        } else {
            self.tail = idx;
        }
        self.head = idx;
    }

    #[inline]
    fn move_to_front(&mut self, idx: usize) {
        if self.head != idx {
            self.unlink(idx);
            self.push_front(idx);
        }
    }

    pub fn get(&mut self, key: &PageKey) -> Option<Arc<Pixmap>> {
        let &idx = self.map.get(key)?;
        self.move_to_front(idx);
        Some(self.nodes[idx].pixmap.clone())
    }

    pub fn insert(&mut self, key: PageKey, pixmap: Arc<Pixmap>) {
        let bytes = pixmap.data().len();
        let idx = if let Some(&existing) = self.map.get(&key) {
            let old_bytes = self.nodes[existing].bytes;
            self.nodes[existing].pixmap = pixmap;
            self.nodes[existing].bytes = bytes;
            self.bytes = self.bytes - old_bytes + bytes;
            self.move_to_front(existing);
            existing
        } else {
            let node = Node {
                key,
                pixmap,
                bytes,
                prev: NONE,
                next: NONE,
            };
            let idx = if let Some(slot) = self.free.pop() {
                self.nodes[slot] = node;
                slot
            } else {
                let slot = self.nodes.len();
                self.nodes.push(node);
                slot
            };
            self.push_front(idx);
            self.map.insert(key, idx);
            self.bytes += bytes;
            idx
        };
        // Evict oldest first, but never the entry just inserted.
        while self.bytes > self.cap_bytes && self.map.len() > 1 {
            let victim = self.tail;
            if victim == NONE || victim == idx {
                break;
            }
            self.unlink(victim);
            let victim_key = self.nodes[victim].key;
            let victim_bytes = self.nodes[victim].bytes;
            self.map.remove(&victim_key);
            self.bytes -= victim_bytes;
            self.free.push(victim);
        }
    }

    /// Drops every cached page (for example on a font or theme change).
    pub fn clear(&mut self) {
        self.map.clear();
        self.nodes.clear();
        self.free.clear();
        self.head = NONE;
        self.tail = NONE;
        self.bytes = 0;
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.map.len()
    }

    pub fn is_empty(&self) -> bool {
        self.map.is_empty()
    }

    pub fn cap_bytes(&self) -> usize {
        self.cap_bytes
    }
}

impl Default for PageCache {
    fn default() -> Self {
        Self::new(DEFAULT_PAGE_CACHE_BYTES)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(i: usize) -> PageKey {
        PageKey {
            page: i,
            content_hash: 0,
            scale_bits: 1.0f32.to_bits(),
        }
    }

    #[test]
    fn evicts_least_recently_used_under_cap() {
        // Each 10x10 pixmap is 400 bytes; cap holds two.
        let mut c = PageCache::new(900);
        let px = |_: usize| Arc::new(Pixmap::new(10, 10).expect("pixmap"));
        c.insert(key(0), px(0));
        c.insert(key(1), px(1));
        assert!(c.get(&key(0)).is_some()); // 0 is now more recent than 1
        c.insert(key(2), px(2));
        assert_eq!(c.len(), 2);
        assert!(c.get(&key(1)).is_none(), "LRU entry should be evicted");
        assert!(c.get(&key(0)).is_some() && c.get(&key(2)).is_some());
        assert!(c.bytes() <= 900);
    }

    #[test]
    fn oversized_entry_is_kept_alone() {
        let mut c = PageCache::new(100);
        c.insert(key(0), Arc::new(Pixmap::new(10, 10).expect("pixmap")));
        assert_eq!(c.len(), 1);
    }
}
