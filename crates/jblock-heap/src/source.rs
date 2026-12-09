//! Random access to the dump (D01, U1).
//!
//! Sequential scanning is push-based ([`crate::hprof::Scanner::feed`]); later
//! phases (field reads, string values, object inspection) need random reads.
//! They are **synchronous** on purpose: the web adapter uses `FileReaderSync`
//! inside the worker and the host uses positioned file reads. Batch reads go
//! through [`ReadAt::read_batch`] so an async implementation could await at
//! batch boundaries if that ever becomes necessary.

use std::collections::HashMap;
use std::io;

pub trait ReadAt {
    /// Total size in bytes.
    fn size(&self) -> u64;

    /// Fill `buf` from `offset`; errors if the range is out of bounds.
    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()>;

    /// Read several `(offset, len)` ranges, concatenated in request order into
    /// `out` (cleared first). Reads are issued in file-offset order.
    fn read_batch(&mut self, requests: &[(u64, u32)], out: &mut Vec<u8>) -> io::Result<()> {
        let mut starts = Vec::with_capacity(requests.len());
        let mut total = 0usize;
        for &(_, len) in requests {
            starts.push(total);
            total += len as usize;
        }
        out.clear();
        out.resize(total, 0);
        let mut order: Vec<usize> = (0..requests.len()).collect();
        order.sort_unstable_by_key(|&i| requests[i].0);
        for i in order {
            let (off, len) = requests[i];
            self.read_exact_at(off, &mut out[starts[i]..starts[i] + len as usize])?;
        }
        Ok(())
    }
}

fn out_of_bounds(offset: u64, len: usize, size: u64) -> io::Error {
    io::Error::new(
        io::ErrorKind::UnexpectedEof,
        format!("read of {len} bytes at offset {offset} is beyond the end ({size} bytes)"),
    )
}

/// In-memory source (tests, small inputs).
impl ReadAt for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let end = offset.checked_add(buf.len() as u64).filter(|&e| e <= self.len() as u64);
        let Some(end) = end else {
            return Err(out_of_bounds(offset, buf.len(), self.len() as u64));
        };
        buf.copy_from_slice(&self[offset as usize..end as usize]);
        Ok(())
    }
}

/// Host file adapter (CLI).
#[cfg(not(target_family = "wasm"))]
pub struct FileSource {
    file: std::fs::File,
    size: u64,
}

#[cfg(not(target_family = "wasm"))]
impl FileSource {
    pub fn open(path: &std::path::Path) -> io::Result<Self> {
        let file = std::fs::File::open(path)?;
        let size = file.metadata()?.len();
        Ok(Self { file, size })
    }
}

#[cfg(not(target_family = "wasm"))]
impl ReadAt for FileSource {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        use std::io::{Read, Seek, SeekFrom};
        if offset.saturating_add(buf.len() as u64) > self.size {
            return Err(out_of_bounds(offset, buf.len(), self.size));
        }
        self.file.seek(SeekFrom::Start(offset))?;
        self.file.read_exact(buf)
    }
}

/// LRU cache of fixed-size blocks in front of a [`ReadAt`] (small random reads
/// such as instance fields would otherwise each cost a host call).
pub struct BlockCache<R> {
    inner: R,
    block_size: u32,
    capacity: usize,
    blocks: Vec<Block>,
    index: HashMap<u64, usize>,
    tick: u64,
    pub hits: u64,
    pub misses: u64,
}

struct Block {
    number: u64,
    data: Vec<u8>,
    last_used: u64,
}

impl<R: ReadAt> BlockCache<R> {
    /// `block_size` bytes per block, at most `capacity` blocks resident.
    pub fn new(inner: R, block_size: u32, capacity: usize) -> Self {
        assert!(block_size > 0 && capacity > 0);
        Self {
            inner,
            block_size,
            capacity,
            blocks: Vec::new(),
            index: HashMap::new(),
            tick: 0,
            hits: 0,
            misses: 0,
        }
    }

    pub fn into_inner(self) -> R {
        self.inner
    }

    fn block(&mut self, number: u64) -> io::Result<&[u8]> {
        self.tick += 1;
        if let Some(&slot) = self.index.get(&number) {
            self.hits += 1;
            self.blocks[slot].last_used = self.tick;
            return Ok(&self.blocks[slot].data);
        }
        self.misses += 1;
        let start = number * self.block_size as u64;
        let len = (self.inner.size() - start).min(self.block_size as u64) as usize;
        let slot = if self.blocks.len() < self.capacity {
            self.blocks.push(Block { number, data: Vec::new(), last_used: 0 });
            self.blocks.len() - 1
        } else {
            let (slot, _) = self.blocks.iter().enumerate().min_by_key(|(_, b)| b.last_used).expect("capacity > 0");
            self.index.remove(&self.blocks[slot].number);
            slot
        };
        let block = &mut self.blocks[slot];
        block.number = number;
        block.last_used = self.tick;
        block.data.resize(len, 0);
        if let Err(e) = self.inner.read_exact_at(start, &mut block.data) {
            self.blocks.swap_remove(slot);
            if slot < self.blocks.len() {
                self.index.insert(self.blocks[slot].number, slot);
            }
            return Err(e);
        }
        self.index.insert(number, slot);
        Ok(&self.blocks[slot].data)
    }
}

impl<R: ReadAt> ReadAt for BlockCache<R> {
    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        let size = self.inner.size();
        if offset.saturating_add(buf.len() as u64) > size {
            return Err(out_of_bounds(offset, buf.len(), size));
        }
        let bs = self.block_size as u64;
        let mut done = 0usize;
        while done < buf.len() {
            let at = offset + done as u64;
            let block = self.block(at / bs)?;
            let within = (at % bs) as usize;
            let n = (block.len() - within).min(buf.len() - done);
            buf[done..done + n].copy_from_slice(&block[within..within + n]);
            done += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Counting<'a> {
        data: &'a [u8],
        reads: u32,
    }

    impl ReadAt for Counting<'_> {
        fn size(&self) -> u64 {
            self.data.len() as u64
        }
        fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
            self.reads += 1;
            let mut d = self.data;
            d.read_exact_at(offset, buf)
        }
    }

    #[test]
    fn block_cache_reads_across_blocks_and_evicts_lru() {
        let data: Vec<u8> = (0..1000u32).map(|i| (i * 7) as u8).collect();
        let mut cache = BlockCache::new(Counting { data: &data, reads: 0 }, 64, 3);
        let mut buf = [0u8; 150];
        cache.read_exact_at(10, &mut buf).unwrap();
        assert_eq!(&buf[..], &data[10..160]);
        assert_eq!(cache.misses, 3);
        cache.read_exact_at(70, &mut buf[..20]).unwrap();
        assert_eq!(cache.hits, 1);
        // Block 3 evicts block 0 (least recently used); the tail block is short.
        let mut tail = [0u8; 8];
        cache.read_exact_at(992, &mut tail).unwrap();
        assert_eq!(&tail[..], &data[992..]);
        cache.read_exact_at(0, &mut buf[..4]).unwrap();
        assert_eq!(cache.misses, 5);
        assert!(cache.read_exact_at(995, &mut [0u8; 8]).is_err());
        assert_eq!(cache.into_inner().reads, 5);
    }

    #[test]
    fn read_batch_returns_request_order() {
        let data: Vec<u8> = (0..=255u8).collect();
        let mut src: &[u8] = &data;
        let mut out = Vec::new();
        src.read_batch(&[(200, 3), (5, 2), (100, 1)], &mut out).unwrap();
        assert_eq!(out, vec![200, 201, 202, 5, 6, 100]);
    }

    #[test]
    fn file_source_reads_and_bounds() {
        let path = std::env::temp_dir().join(format!("jblock-heap-src-{}", std::process::id()));
        std::fs::write(&path, b"0123456789").unwrap();
        let mut f = FileSource::open(&path).unwrap();
        let mut buf = [0u8; 3];
        f.read_exact_at(4, &mut buf).unwrap();
        assert_eq!(&buf, b"456");
        assert!(f.read_exact_at(8, &mut buf).is_err());
        std::fs::remove_file(path).unwrap();
    }
}
