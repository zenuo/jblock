//! Object id → dense index (D03, D04).
//!
//! The index of an object is the rank of its id, so the sorted key array also
//! answers index → id. HotSpot ids are 8-byte aligned addresses; when every id
//! is aligned and the span is below 32 GiB, keys are stored as
//! `(id - base) >> 3` in a `u32` (`Shifted32`), else as raw `u64` (`Full64`).
//! A bucket table over the high key bits narrows each lookup to a few keys.

/// Dense object index. Explicit width (never `usize`) so the index layout is
/// the same on wasm32, wasm64 and the host.
pub type ObjIdx = u32;

/// Largest supported object count (a few values stay free for sentinels).
pub const MAX_OBJECTS: u64 = u32::MAX as u64 - 16;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Keys {
    Shifted32 { base: u64, keys: Vec<u32> },
    Full64 { keys: Vec<u64> },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdMap {
    keys: Keys,
    /// `buckets[b]` = first index whose key lies in bucket `b`; `buckets.len() = 2^k + 1`.
    buckets: Vec<u32>,
    /// Keys are bucketed by `(key - min_key) >> shift`.
    min_key: u64,
    shift: u32,
}

/// Average keys per bucket the table is sized for.
const KEYS_PER_BUCKET: usize = 8;
const MAX_BUCKET_BITS: u32 = 24;

impl IdMap {
    /// `ids` must be strictly ascending (sorted, no duplicates).
    pub fn from_sorted(ids: Vec<u64>) -> Self {
        debug_assert!(ids.windows(2).all(|w| w[0] < w[1]), "ids must be sorted and unique");
        let (first, last) = (ids.first().copied().unwrap_or(0), ids.last().copied().unwrap_or(0));
        let compact = ids.iter().all(|&id| id & 7 == 0) && (last - first) >> 3 <= u32::MAX as u64;
        let keys = if compact {
            let keys = ids.iter().map(|&id| ((id - first) >> 3) as u32).collect();
            Keys::Shifted32 { base: first, keys }
        } else {
            Keys::Full64 { keys: ids }
        };
        let mut map = IdMap { keys, buckets: Vec::new(), min_key: 0, shift: 0 };
        map.build_buckets();
        map
    }

    fn len_usize(&self) -> usize {
        match &self.keys {
            Keys::Shifted32 { keys, .. } => keys.len(),
            Keys::Full64 { keys } => keys.len(),
        }
    }

    #[inline]
    fn key_at(&self, i: usize) -> u64 {
        match &self.keys {
            Keys::Shifted32 { keys, .. } => keys[i] as u64,
            Keys::Full64 { keys } => keys[i],
        }
    }

    /// Key of `id`, or `None` if it cannot be in the map at all.
    #[inline]
    fn key_of(&self, id: u64) -> Option<u64> {
        match &self.keys {
            Keys::Shifted32 { base, .. } => {
                if id < *base || id & 7 != 0 {
                    return None;
                }
                let k = (id - base) >> 3;
                (k <= u32::MAX as u64).then_some(k)
            }
            Keys::Full64 { .. } => Some(id),
        }
    }

    fn build_buckets(&mut self) {
        let n = self.len_usize();
        if n == 0 {
            self.buckets = vec![0, 0];
            return;
        }
        let (lo, hi) = (self.key_at(0), self.key_at(n - 1));
        let bits = ((n / KEYS_PER_BUCKET).max(1).next_power_of_two().trailing_zeros()).min(MAX_BUCKET_BITS);
        let span_bits = 64 - (hi - lo).leading_zeros();
        self.min_key = lo;
        self.shift = span_bits.saturating_sub(bits);
        let count = 1usize << bits;
        let mut buckets = vec![0u32; count + 1];
        // buckets[b] = number of keys in buckets < b (prefix sum of a histogram).
        for i in 0..n {
            let b = ((self.key_at(i) - lo) >> self.shift) as usize;
            buckets[b + 1] += 1;
        }
        for b in 0..count {
            buckets[b + 1] += buckets[b];
        }
        self.buckets = buckets;
    }

    pub fn len(&self) -> u32 {
        self.len_usize() as u32
    }

    pub fn is_empty(&self) -> bool {
        self.len_usize() == 0
    }

    pub fn is_compact(&self) -> bool {
        matches!(self.keys, Keys::Shifted32 { .. })
    }

    /// Bytes held by the map (keys + bucket table).
    pub fn heap_bytes(&self) -> u64 {
        let keys = match &self.keys {
            Keys::Shifted32 { keys, .. } => keys.capacity() as u64 * 4,
            Keys::Full64 { keys } => keys.capacity() as u64 * 8,
        };
        keys + self.buckets.capacity() as u64 * 4
    }

    #[inline]
    pub fn index_of(&self, id: u64) -> Option<ObjIdx> {
        let key = self.key_of(id)?;
        if key < self.min_key {
            return None;
        }
        let b = ((key - self.min_key) >> self.shift) as usize;
        if b + 1 >= self.buckets.len() {
            return None;
        }
        let (mut lo, mut hi) = (self.buckets[b] as usize, self.buckets[b + 1] as usize);
        while lo < hi {
            let mid = (lo + hi) / 2;
            let k = self.key_at(mid);
            if k < key {
                lo = mid + 1;
            } else if k > key {
                hi = mid;
            } else {
                return Some(mid as ObjIdx);
            }
        }
        None
    }

    #[inline]
    pub fn id_of(&self, idx: ObjIdx) -> u64 {
        match &self.keys {
            Keys::Shifted32 { base, keys } => base + ((keys[idx as usize] as u64) << 3),
            Keys::Full64 { keys } => keys[idx as usize],
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(ids: Vec<u64>, compact: bool) {
        let map = IdMap::from_sorted(ids.clone());
        assert_eq!(map.is_compact(), compact);
        assert_eq!(map.len() as usize, ids.len());
        for (i, &id) in ids.iter().enumerate() {
            assert_eq!(map.index_of(id), Some(i as u32), "id {id:#x}");
            assert_eq!(map.id_of(i as u32), id);
            // Neighbours that are not in the map.
            for probe in [id.wrapping_sub(8), id + 8, id + 1, id.wrapping_sub(1)] {
                if ids.binary_search(&probe).is_err() {
                    assert_eq!(map.index_of(probe), None, "probe {probe:#x}");
                }
            }
        }
        assert_eq!(map.index_of(0), ids.binary_search(&0).ok().map(|i| i as u32));
        assert_eq!(map.index_of(u64::MAX), None);
    }

    #[test]
    fn idmap_compact_and_full_variants() {
        // HotSpot-like: aligned, clustered, small span.
        let mut ids: Vec<u64> = (0..5000u64).map(|i| 0xfc00_0000 + i * 24).collect();
        ids.extend((0..3000u64).map(|i| 0xfe00_0000 + i * 16));
        check(ids, true);
        // Misaligned ids → Full64.
        check((0..2000u64).map(|i| 0x1000 + i * 13).collect(), false);
        // Aligned but span ≥ 32 GiB → Full64.
        check(vec![0x10, 0x18, 0x8_0000_0000 + 0x40, 0x10_0000_0000], false);
        // Edge cases.
        check(vec![], true);
        check(vec![0x7f00_0000_0008], true);
        check(vec![8, 16], true);
    }

    #[test]
    fn idmap_skewed_distribution() {
        // One dense cluster plus far outliers: buckets stay correct.
        let mut ids: Vec<u64> = (0..100_000u64).map(|i| 0x1_0000_0000 + i * 8).collect();
        ids.push(0x1_0000_0000 + (27u64 << 30)); // span stays below 32 GiB
        ids.insert(0, 0x1000);
        let map = IdMap::from_sorted(ids.clone());
        assert!(map.is_compact());
        for (i, &id) in ids.iter().enumerate().step_by(997) {
            assert_eq!(map.index_of(id), Some(i as u32));
        }
        assert_eq!(map.index_of(*ids.last().unwrap()), Some(ids.len() as u32 - 1));
        assert_eq!(map.index_of(0x1000), Some(0));
        assert!(map.heap_bytes() < 100_002 * 4 + (1 << 15) * 4 + 64);
    }
}
