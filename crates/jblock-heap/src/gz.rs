//! Gzip-compressed dumps (feat-089, D17).
//!
//! S3 finding: `jcmd GC.heap_dump -gz=N` / `jmap -dump:gz=N` write a sequence of
//! independent gzip members, each holding a fixed-size block of the dump
//! (1 MiB), and the first header carries the comment `HPROF BLOCKSIZE=1048576`.
//! A plain `gzip dump.hprof` is one member for the whole file. Browsers'
//! `DecompressionStream` stops with "junk after end of compressed data" on the
//! second member, so inflation happens here, in Rust, for CLI and wasm alike.
//!
//! [`MemberReader`] inflates any number of members as one stream and records
//! where each member starts. With that table, [`GzReadAt`] gives random access
//! to block-compressed dumps by inflating only the member holding the requested
//! bytes. Single-member files stay sequential-only.

use std::io::{self, BufRead, BufReader, Read};

use flate2::bufread::GzDecoder;

use crate::source::ReadAt;
use crate::util::FastMap;

pub fn is_gzip(head: &[u8]) -> bool {
    head.len() >= 2 && head[0] == 0x1f && head[1] == 0x8b
}

/// Fields of a gzip member header that matter here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GzHeaderInfo {
    pub comment: Option<String>,
    /// `HPROF BLOCKSIZE=<n>` from HotSpot's `-gz` writer.
    pub hotspot_block_size: Option<u32>,
}

/// Parse a gzip member header (RFC 1952); `None` if `b` does not hold a complete one.
pub fn parse_gzip_header(b: &[u8]) -> Option<GzHeaderInfo> {
    if b.len() < 10 || !is_gzip(b) || b[2] != 8 {
        return None;
    }
    let flg = b[3];
    let mut p = 10usize;
    if flg & 0x04 != 0 {
        let xlen = u16::from_le_bytes([*b.get(p)?, *b.get(p + 1)?]) as usize;
        p += 2 + xlen;
    }
    let cstr = |p: &mut usize| -> Option<String> {
        let end = *p + b.get(*p..)?.iter().position(|&c| c == 0)?;
        let s = String::from_utf8_lossy(&b[*p..end]).into_owned();
        *p = end + 1;
        Some(s)
    };
    if flg & 0x08 != 0 {
        cstr(&mut p)?;
    }
    let comment = if flg & 0x10 != 0 { Some(cstr(&mut p)?) } else { None };
    let hotspot_block_size = comment
        .as_deref()
        .and_then(|c| c.strip_prefix("HPROF BLOCKSIZE="))
        .and_then(|n| n.trim().parse().ok());
    Some(GzHeaderInfo { comment, hotspot_block_size })
}

/// How a gzip-compressed dump was stored (shown in the CLI and the web page).
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct GzInfo {
    pub compressed_bytes: u64,
    pub members: u64,
    pub hotspot_block_size: Option<u32>,
}

/// Start of one gzip member.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Member {
    pub compressed_offset: u64,
    pub uncompressed_offset: u64,
}

/// `BufRead` wrapper that counts consumed bytes (= compressed offset).
struct Counting<R> {
    inner: R,
    pos: u64,
}

impl<R: BufRead> Read for Counting<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.inner.read(buf)?;
        self.pos += n as u64;
        Ok(n)
    }
}

impl<R: BufRead> BufRead for Counting<R> {
    fn fill_buf(&mut self) -> io::Result<&[u8]> {
        self.inner.fill_buf()
    }

    fn consume(&mut self, n: usize) {
        self.pos += n as u64;
        self.inner.consume(n);
    }
}

/// Inflates consecutive gzip members as one stream, recording member starts.
/// Bytes after the last member that do not start another member are ignored
/// (like `gzip -d`) and reported by [`MemberReader::trailing_garbage`].
pub struct MemberReader<R: BufRead> {
    /// `None` while a member decoder owns the source.
    src: Option<Counting<R>>,
    decoder: Option<GzDecoder<Counting<R>>>,
    members: Vec<Member>,
    out: u64,
    done: bool,
    trailing_garbage: bool,
}

impl<R: BufRead> MemberReader<R> {
    pub fn new(inner: R) -> Self {
        Self {
            src: Some(Counting { inner, pos: 0 }),
            decoder: None,
            members: Vec::new(),
            out: 0,
            done: false,
            trailing_garbage: false,
        }
    }

    pub fn members(&self) -> &[Member] {
        &self.members
    }

    /// Uncompressed bytes produced so far.
    pub fn uncompressed(&self) -> u64 {
        self.out
    }

    pub fn trailing_garbage(&self) -> bool {
        self.trailing_garbage
    }

    /// Start the next member, or mark the stream done.
    fn next_member(&mut self) -> io::Result<bool> {
        let src = self.src.as_mut().expect("source returned by the previous decoder");
        let head = src.fill_buf()?;
        if head.is_empty() {
            self.done = true;
            return Ok(false);
        }
        if !is_gzip(head) {
            if self.members.is_empty() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "not gzip data"));
            }
            self.trailing_garbage = true;
            self.done = true;
            return Ok(false);
        }
        self.members.push(Member { compressed_offset: src.pos, uncompressed_offset: self.out });
        self.decoder = Some(GzDecoder::new(self.src.take().expect("checked above")));
        Ok(true)
    }
}

impl<R: BufRead> Read for MemberReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.done {
                return Ok(0);
            }
            if let Some(dec) = self.decoder.as_mut() {
                let n = dec.read(buf)?;
                if n > 0 {
                    self.out += n as u64;
                    return Ok(n);
                }
                let dec = self.decoder.take().expect("checked above");
                self.src = Some(dec.into_inner());
            }
            if !self.next_member()? {
                return Ok(0);
            }
        }
    }
}

/// Sequential `Read` over a [`ReadAt`] starting at `pos`.
pub struct ReadAtReader<'a, R: ReadAt> {
    src: &'a mut R,
    pos: u64,
}

impl<'a, R: ReadAt> ReadAtReader<'a, R> {
    pub fn new(src: &'a mut R, pos: u64) -> Self {
        Self { src, pos }
    }
}

impl<R: ReadAt> Read for ReadAtReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (self.src.size().saturating_sub(self.pos)).min(buf.len() as u64) as usize;
        if n == 0 {
            return Ok(0);
        }
        self.src.read_exact_at(self.pos, &mut buf[..n])?;
        self.pos += n as u64;
        Ok(n)
    }
}

/// Largest member [`GzReadAt`] accepts: random access inflates whole members.
pub const MAX_MEMBER_BYTES: u64 = 64 << 20;

/// Random access into a block-compressed (multi-member) gzip dump.
pub struct GzReadAt<R: ReadAt> {
    src: R,
    members: Vec<Member>,
    size: u64,
    cache: FastMap<(Vec<u8>, u64)>,
    capacity: usize,
    tick: u64,
}

impl<R: ReadAt> GzReadAt<R> {
    /// `members` and `uncompressed_size` come from a complete [`MemberReader`]
    /// pass. Fails for files whose members are too large to inflate on demand
    /// (plain single-member `gzip` output).
    pub fn new(src: R, members: Vec<Member>, uncompressed_size: u64, capacity: usize) -> io::Result<Self> {
        let too_big = members
            .iter()
            .zip(members.iter().skip(1).map(|m| m.uncompressed_offset).chain(std::iter::once(uncompressed_size)))
            .any(|(m, end)| end - m.uncompressed_offset > MAX_MEMBER_BYTES);
        if members.is_empty() || too_big {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "gzip file is not block-compressed (jcmd/jmap -gz); random access needs a decompressed copy",
            ));
        }
        Ok(Self { src, members, size: uncompressed_size, cache: FastMap::default(), capacity: capacity.max(1), tick: 0 })
    }

    fn member_bytes(&mut self, i: usize) -> io::Result<&[u8]> {
        self.tick += 1;
        let tick = self.tick;
        let key = i as u64;
        if !self.cache.contains_key(&key) {
            if self.cache.len() >= self.capacity {
                let oldest = *self.cache.iter().min_by_key(|(_, (_, t))| *t).expect("non-empty").0;
                self.cache.remove(&oldest);
            }
            let m = self.members[i];
            let end = self.members.get(i + 1).map_or(self.size, |n| n.uncompressed_offset);
            let mut data = vec![0u8; (end - m.uncompressed_offset) as usize];
            let reader = BufReader::with_capacity(64 << 10, ReadAtReader::new(&mut self.src, m.compressed_offset));
            GzDecoder::new(reader).read_exact(&mut data)?;
            self.cache.insert(key, (data, tick));
        }
        let entry = self.cache.get_mut(&key).expect("inserted above");
        entry.1 = tick;
        Ok(&entry.0)
    }
}

impl<R: ReadAt> ReadAt for GzReadAt<R> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_exact_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<()> {
        if offset.saturating_add(buf.len() as u64) > self.size {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "read beyond the end of the dump"));
        }
        let mut done = 0usize;
        while done < buf.len() {
            let at = offset + done as u64;
            let i = self.members.partition_point(|m| m.uncompressed_offset <= at) - 1;
            let start = self.members[i].uncompressed_offset;
            let block = self.member_bytes(i)?;
            let within = (at - start) as usize;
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
    use crate::testutil::fixture;

    fn raw(name: &str) -> Vec<u8> {
        std::fs::read(crate::testutil::fixture_path(name)).unwrap()
    }

    #[test]
    fn gz_hotspot_block_layout() {
        let gz = raw("jdk21-hotspot-gz.hprof.gz");
        let info = parse_gzip_header(&gz).unwrap();
        assert_eq!(info.hotspot_block_size, Some(1 << 20));
        let mut r = MemberReader::new(&gz[..]);
        let mut out = Vec::new();
        r.read_to_end(&mut out).unwrap();
        assert_eq!(out, fixture("jdk21-hotspot-gz.hprof.gz"));
        // BLOCKSIZE is a maximum: HotSpot also ends a block early (e.g. at segment ends).
        let members = r.members();
        assert!(members.len() >= out.len().div_ceil(1 << 20));
        assert_eq!(members[0], Member { compressed_offset: 0, uncompressed_offset: 0 });
        for w in members.windows(2) {
            let len = w[1].uncompressed_offset - w[0].uncompressed_offset;
            assert!(len > 0 && len <= 1 << 20, "block of {len} bytes");
            assert!(is_gzip(&gz[w[1].compressed_offset as usize..]));
        }
        assert!(!r.trailing_garbage());
        // Plain `gzip -9n` output: one member, no BLOCKSIZE comment.
        let plain = raw("jdk21-live.hprof.gz");
        assert_eq!(parse_gzip_header(&plain).unwrap().hotspot_block_size, None);
        let mut r = MemberReader::new(&plain[..]);
        std::io::copy(&mut r, &mut std::io::sink()).unwrap();
        assert_eq!(r.members().len(), 1);
    }

    #[test]
    fn gz_scan_matches_reference() {
        let gz = raw("jdk21-hotspot-gz.hprof.gz");
        let reference = crate::testutil::reference_counts("jdk21-hotspot-gz");
        let mut b = crate::summary::SummaryBuilder::new(Default::default());
        let out = crate::hprof::scan_read(MemberReader::new(&gz[..]), 1 << 16, &mut b).unwrap();
        assert!(out.complete);
        assert_eq!(out.bytes, reference["file_bytes"].as_u64().unwrap());
        let s = b.finish(&out);
        assert_eq!(s.totals.gc_roots, reference["sub_records"]["root"].as_u64().unwrap());
        // Same result as scanning the decompressed bytes directly.
        let plain = crate::summary::tests::summarize(&fixture("jdk21-hotspot-gz.hprof.gz"));
        assert_eq!(s.totals, plain.totals);
        assert_eq!(s.histogram, plain.histogram);
        assert_eq!(s.threads, plain.threads);
    }

    #[test]
    fn gz_random_access_on_block_compressed_dump() {
        let gz = raw("jdk21-hotspot-gz.hprof.gz");
        let plain = fixture("jdk21-hotspot-gz.hprof.gz");
        let mut r = MemberReader::new(&gz[..]);
        std::io::copy(&mut r, &mut std::io::sink()).unwrap();
        let members = r.members().to_vec();
        let mut ra = GzReadAt::new(&gz[..], members, plain.len() as u64, 2).unwrap();
        assert_eq!(ra.size(), plain.len() as u64);
        for &(off, len) in &[(0u64, 19usize), ((1 << 20) - 5, 10), (3_500_000, 2_000_000), (plain.len() as u64 - 7, 7)] {
            let mut buf = vec![0u8; len];
            ra.read_exact_at(off, &mut buf).unwrap();
            assert_eq!(&buf[..], &plain[off as usize..off as usize + len], "offset {off}");
        }
        assert!(ra.read_exact_at(plain.len() as u64 - 2, &mut [0u8; 4]).is_err());
        // A small single-member file is fine (one 7 MB member, inflated once) …
        let single = raw("jdk21-live.hprof.gz");
        let mut r = MemberReader::new(&single[..]);
        let n = std::io::copy(&mut r, &mut std::io::sink()).unwrap();
        let mut one = GzReadAt::new(&single[..], r.members().to_vec(), n, 1).unwrap();
        let mut head = [0u8; 18];
        one.read_exact_at(0, &mut head).unwrap();
        assert_eq!(&head, b"JAVA PROFILE 1.0.2");
        // … but a member larger than MAX_MEMBER_BYTES (plain `gzip` of a big dump) is refused.
        let whole = vec![Member { compressed_offset: 0, uncompressed_offset: 0 }];
        assert!(GzReadAt::new(&single[..], whole, MAX_MEMBER_BYTES + 1, 1).is_err());
    }

    #[test]
    fn gz_trailing_garbage_and_non_gzip() {
        let mut gz = raw("jdk21-hotspot-gz.hprof.gz");
        gz.extend_from_slice(b"\0\0garbage");
        let mut r = MemberReader::new(&gz[..]);
        let n = std::io::copy(&mut r, &mut std::io::sink()).unwrap();
        assert_eq!(n, fixture("jdk21-hotspot-gz.hprof.gz").len() as u64);
        assert!(r.trailing_garbage());
        let mut r = MemberReader::new(&b"JAVA PROFILE 1.0.2\0"[..]);
        assert!(r.read(&mut [0u8; 8]).is_err());
    }
}
