//! Push scanner: a state machine fed arbitrary chunks (D01, D02).
//!
//! The caller owns I/O and calls [`Scanner::feed`] with consecutive slices of
//! the file, then [`Scanner::finish`]. Events go to a [`Visitor`]. Records that
//! straddle a chunk boundary are reassembled in a small carry buffer; large
//! payloads are never buffered: primitive array contents are skipped (D20) and
//! object array elements are streamed in pieces.
//!
//! Truncated input (common for dumps written while the JVM was dying) is not an
//! error: `finish` reports where the last complete record ended (D22).

use super::*;

/// Top-level records that are parsed (not skipped) are buffered whole; anything
/// larger than this is skipped as implausible.
const MAX_BUFFERED_RECORD: u32 = 64 << 20;

/// Fatal format problems. Scanning stops; everything before `offset` was
/// already delivered to the visitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanError {
    NotHprof,
    UnsupportedVersion(String),
    BadIdSize(u32),
    /// Sub-records carry no length, so an unknown tag cannot be skipped.
    UnknownSubRecord { tag: u8, offset: u64 },
    BadBasicType { ty: u8, offset: u64 },
    SubRecordOverrunsSegment { offset: u64 },
}

impl std::fmt::Display for ScanError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotHprof => write!(f, "not an HPROF heap dump (missing \"JAVA PROFILE\" header)"),
            Self::UnsupportedVersion(v) => write!(f, "unsupported HPROF version {v:?}"),
            Self::BadIdSize(n) => write!(f, "unsupported identifier size {n} (expected 4 or 8)"),
            Self::UnknownSubRecord { tag, offset } => {
                write!(f, "unknown heap dump sub-record 0x{tag:02x} at offset {offset}")
            }
            Self::BadBasicType { ty, offset } => write!(f, "invalid basic type {ty} at offset {offset}"),
            Self::SubRecordOverrunsSegment { offset } => {
                write!(f, "heap dump sub-record at offset {offset} overruns its segment")
            }
        }
    }
}

impl std::error::Error for ScanError {}

/// Where an incomplete file stopped.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Truncation {
    /// Offset of the first byte that is not part of a complete record.
    pub offset: u64,
    /// What was being read, e.g. `"primitive array data"`.
    pub context: &'static str,
}

/// Result of a scan (from [`Scanner::finish`]).
#[derive(Debug, Clone, Default)]
pub struct ScanOutcome {
    pub header: Option<Header>,
    /// Bytes fed to the scanner.
    pub bytes: u64,
    /// The file ended on a record boundary without errors.
    pub complete: bool,
    pub truncated: Option<Truncation>,
    pub error: Option<ScanError>,
    /// Top-level records with tags this scanner does not know (skipped by length).
    pub unknown_records: u64,
    /// Known top-level records that carry nothing we use (CPU samples, …).
    pub skipped_records: u64,
    pub heap_dump_records: u64,
    pub heap_dump_end_seen: bool,
}

#[derive(Debug, Clone, Copy)]
enum State {
    Header,
    RecordHeader,
    RecordBody { tag: u8, len: u32 },
    SkipRecord { remaining: u64 },
    HeapSub,
    SkipSub { remaining: u64 },
    ObjElems { remaining: u64 },
    Failed,
}

pub struct Scanner {
    state: State,
    header: Option<Header>,
    id_size: u32,
    /// Absolute offset of the first byte not yet consumed (start of `pending`).
    pos: u64,
    /// Bytes fed so far.
    fed: u64,
    /// Start of a unit that straddles `feed` calls.
    pending: Vec<u8>,
    /// Body bytes left in the current heap dump record.
    seg_remaining: u64,
    error: Option<ScanError>,
    unknown_records: u64,
    skipped_records: u64,
    heap_dump_records: u64,
    heap_dump_end_seen: bool,
}

impl Default for Scanner {
    fn default() -> Self {
        Self::new()
    }
}

macro_rules! need {
    ($buf:expr, $n:expr) => {
        if ($buf.len() as u64) < ($n as u64) {
            return Ok(None);
        }
    };
}

impl Scanner {
    pub fn new() -> Self {
        Self {
            state: State::Header,
            header: None,
            id_size: 0,
            pos: 0,
            fed: 0,
            pending: Vec::new(),
            seg_remaining: 0,
            error: None,
            unknown_records: 0,
            skipped_records: 0,
            heap_dump_records: 0,
            heap_dump_end_seen: false,
        }
    }

    pub fn header(&self) -> Option<&Header> {
        self.header.as_ref()
    }

    /// Bytes consumed so far (for progress reporting).
    pub fn position(&self) -> u64 {
        self.fed
    }

    /// Feed the next consecutive slice of the file.
    pub fn feed<V: Visitor + ?Sized>(&mut self, data: &[u8], v: &mut V) -> Result<(), ScanError> {
        if let Some(e) = &self.error {
            return Err(e.clone());
        }
        self.fed += data.len() as u64;
        let r = self.feed_inner(data, v);
        if let Err(e) = &r {
            self.error = Some(e.clone());
            self.state = State::Failed;
        }
        r
    }

    fn feed_inner<V: Visitor + ?Sized>(&mut self, mut data: &[u8], v: &mut V) -> Result<(), ScanError> {
        if !self.pending.is_empty() {
            data = self.complete_pending(data, v)?;
        }
        while !data.is_empty() {
            match self.state {
                State::SkipRecord { remaining } => {
                    let n = remaining.min(data.len() as u64);
                    data = &data[n as usize..];
                    self.pos += n;
                    self.state = if n == remaining {
                        State::RecordHeader
                    } else {
                        State::SkipRecord { remaining: remaining - n }
                    };
                }
                State::SkipSub { remaining } => {
                    let n = remaining.min(data.len() as u64);
                    data = &data[n as usize..];
                    self.pos += n;
                    self.seg_remaining -= n;
                    self.state = if n == remaining {
                        State::HeapSub
                    } else {
                        State::SkipSub { remaining: remaining - n }
                    };
                }
                State::ObjElems { remaining } if data.len() >= self.id_size as usize => {
                    let ids = remaining.min((data.len() / self.id_size as usize) as u64);
                    let bytes = (ids * self.id_size as u64) as usize;
                    v.obj_array_elements(IdSlice::new(&data[..bytes], self.id_size));
                    data = &data[bytes..];
                    self.pos += bytes as u64;
                    self.seg_remaining -= bytes as u64;
                    self.after_elements(remaining - ids, v);
                }
                State::HeapSub if self.seg_remaining == 0 => self.end_heap_dump(v),
                _ => match self.parse_unit(data, v)? {
                    Some(n) => {
                        data = &data[n..];
                        self.pos += n as u64;
                    }
                    None => {
                        self.pending.extend_from_slice(data);
                        data = &[];
                    }
                },
            }
        }
        Ok(())
    }

    /// Grow the carry buffer from `data` until the pending unit parses; returns
    /// the unconsumed rest of `data`.
    fn complete_pending<'d, V: Visitor + ?Sized>(
        &mut self,
        data: &'d [u8],
        v: &mut V,
    ) -> Result<&'d [u8], ScanError> {
        let start_len = self.pending.len();
        let mut taken = 0usize;
        let mut step = start_len.max(64);
        loop {
            let k = step.min(data.len() - taken);
            self.pending.extend_from_slice(&data[taken..taken + k]);
            taken += k;
            let buf = std::mem::take(&mut self.pending);
            let r = self.parse_unit(&buf, v);
            self.pending = buf;
            match r? {
                Some(n) => {
                    debug_assert!(n > start_len);
                    self.pending.clear();
                    self.pos += n as u64;
                    return Ok(&data[n - start_len..]);
                }
                None if taken == data.len() => return Ok(&[]),
                None => step *= 2,
            }
        }
    }

    fn after_elements<V: Visitor + ?Sized>(&mut self, remaining: u64, v: &mut V) {
        if remaining == 0 {
            v.obj_array_end();
            self.state = State::HeapSub;
        } else {
            self.state = State::ObjElems { remaining };
        }
    }

    fn end_heap_dump<V: Visitor + ?Sized>(&mut self, v: &mut V) {
        v.heap_dump_end(self.pos);
        self.state = State::RecordHeader;
    }

    /// Parse one unit at the start of `buf` (which begins at `self.pos`).
    /// `Ok(None)` = need more bytes; no events are emitted in that case.
    fn parse_unit<V: Visitor + ?Sized>(&mut self, buf: &[u8], v: &mut V) -> Result<Option<usize>, ScanError> {
        match self.state {
            State::Header => self.parse_header(buf, v),
            State::RecordHeader => self.parse_record_header(buf, v),
            State::RecordBody { tag, len } => {
                need!(buf, len);
                self.parse_record_body(tag, &buf[..len as usize], v);
                self.state = State::RecordHeader;
                Ok(Some(len as usize))
            }
            State::HeapSub => self.parse_sub_record(buf, v),
            State::ObjElems { remaining } => {
                let id = self.id_size as usize;
                need!(buf, id);
                v.obj_array_elements(IdSlice::new(&buf[..id], self.id_size));
                self.seg_remaining -= id as u64;
                self.after_elements(remaining - 1, v);
                Ok(Some(id))
            }
            State::SkipRecord { .. } | State::SkipSub { .. } => unreachable!("skips consume data directly"),
            State::Failed => Err(self.error.clone().unwrap_or(ScanError::NotHprof)),
        }
    }

    fn parse_header<V: Visitor + ?Sized>(&mut self, buf: &[u8], v: &mut V) -> Result<Option<usize>, ScanError> {
        const MAGIC: &[u8] = b"JAVA PROFILE ";
        let k = buf.len().min(MAGIC.len());
        if buf[..k] != MAGIC[..k] {
            return Err(ScanError::NotHprof);
        }
        let Some(nul) = buf.iter().take(64).position(|&b| b == 0) else {
            if buf.len() >= 64 {
                return Err(ScanError::NotHprof);
            }
            return Ok(None);
        };
        need!(buf, nul + 13);
        let text = String::from_utf8_lossy(&buf[..nul]).into_owned();
        let version = match text.as_str() {
            "JAVA PROFILE 1.0.1" => Version::V101,
            "JAVA PROFILE 1.0.2" => Version::V102,
            "JAVA PROFILE 1.0.3" => Version::V103,
            _ => return Err(ScanError::UnsupportedVersion(text)),
        };
        let id_size = read_u32(&buf[nul + 1..]);
        if id_size != 4 && id_size != 8 {
            return Err(ScanError::BadIdSize(id_size));
        }
        let header = Header {
            version,
            id_size,
            timestamp_ms: read_u64(&buf[nul + 5..]),
            len: (nul + 13) as u32,
        };
        self.id_size = id_size;
        self.header = Some(header);
        v.header(&header);
        self.state = State::RecordHeader;
        Ok(Some(nul + 13))
    }

    fn parse_record_header<V: Visitor + ?Sized>(&mut self, buf: &[u8], v: &mut V) -> Result<Option<usize>, ScanError> {
        need!(buf, 9);
        let tag = buf[0];
        let len = read_u32(&buf[5..]);
        let skip = |len: u32| if len == 0 { State::RecordHeader } else { State::SkipRecord { remaining: len as u64 } };
        self.state = match tag {
            tag::UTF8 | tag::LOAD_CLASS | tag::UNLOAD_CLASS | tag::STACK_FRAME | tag::STACK_TRACE => {
                if len > MAX_BUFFERED_RECORD {
                    self.skipped_records += 1;
                    skip(len)
                } else if len == 0 {
                    State::RecordHeader
                } else {
                    State::RecordBody { tag, len }
                }
            }
            tag::HEAP_DUMP | tag::HEAP_DUMP_SEGMENT => {
                self.heap_dump_records += 1;
                v.heap_dump_start(self.pos, len as u64);
                self.seg_remaining = len as u64;
                State::HeapSub
            }
            tag::HEAP_DUMP_END => {
                self.heap_dump_end_seen = true;
                skip(len)
            }
            // ALLOC SITES, HEAP SUMMARY, START/END THREAD, CPU SAMPLES, CONTROL SETTINGS.
            0x06 | 0x07 | 0x0A | 0x0B | 0x0D | 0x0E => {
                self.skipped_records += 1;
                skip(len)
            }
            _ => {
                self.unknown_records += 1;
                skip(len)
            }
        };
        Ok(Some(9))
    }

    fn parse_record_body<V: Visitor + ?Sized>(&mut self, tag: u8, b: &[u8], v: &mut V) {
        let id = self.id_size as usize;
        // Malformed (too short) bodies are ignored rather than fatal: the length
        // prefix keeps the scanner in sync either way.
        match tag {
            tag::UTF8 if b.len() >= id => v.utf8(read_id(b, self.id_size), &b[id..]),
            tag::LOAD_CLASS if b.len() >= 8 + 2 * id => v.load_class(
                read_u32(b),
                read_id(&b[4..], self.id_size),
                read_u32(&b[4 + id..]),
                read_id(&b[8 + id..], self.id_size),
            ),
            tag::UNLOAD_CLASS if b.len() >= 4 => v.unload_class(read_u32(b)),
            tag::STACK_FRAME if b.len() >= 4 * id + 8 => v.stack_frame(&StackFrame {
                frame_id: read_id(b, self.id_size),
                method_name_id: read_id(&b[id..], self.id_size),
                method_signature_id: read_id(&b[2 * id..], self.id_size),
                source_file_id: read_id(&b[3 * id..], self.id_size),
                class_serial: read_u32(&b[4 * id..]),
                line: read_u32(&b[4 * id + 4..]) as i32,
            }),
            tag::STACK_TRACE if b.len() >= 12 => {
                let n = read_u32(&b[8..]) as usize;
                let frames = &b[12..];
                if frames.len() >= n * id {
                    v.stack_trace(read_u32(b), read_u32(&b[4..]), IdSlice::new(&frames[..n * id], self.id_size));
                }
            }
            _ => {}
        }
    }

    fn basic_type(&self, ty: u8, at: usize) -> Result<BasicType, ScanError> {
        BasicType::from_u8(ty).ok_or(ScanError::BadBasicType { ty, offset: self.pos + at as u64 })
    }

    /// Consume a complete, fully-buffered sub-record of `n` bytes.
    fn take_sub(&mut self, n: usize) -> Result<Option<usize>, ScanError> {
        if n as u64 > self.seg_remaining {
            return Err(ScanError::SubRecordOverrunsSegment { offset: self.pos });
        }
        self.seg_remaining -= n as u64;
        Ok(Some(n))
    }

    fn parse_sub_record<V: Visitor + ?Sized>(&mut self, buf: &[u8], v: &mut V) -> Result<Option<usize>, ScanError> {
        need!(buf, 1);
        let idn = self.id_size;
        let id = idn as usize;
        let tag = buf[0];
        let root = |kind, thread_serial, extra| GcRoot { kind, object_id: read_id(&buf[1..], idn), thread_serial, extra };
        match tag {
            sub::INSTANCE_DUMP => {
                need!(buf, 2 * id + 9);
                let nbytes = read_u32(&buf[2 * id + 5..]) as usize;
                let total = 2 * id + 9 + nbytes;
                if total as u64 > self.seg_remaining {
                    return Err(ScanError::SubRecordOverrunsSegment { offset: self.pos });
                }
                need!(buf, total);
                v.instance(&Instance {
                    id: read_id(&buf[1..], idn),
                    stack_serial: read_u32(&buf[1 + id..]),
                    class_id: read_id(&buf[5 + id..], idn),
                    offset: self.pos,
                    fields: &buf[2 * id + 9..total],
                });
                self.take_sub(total)
            }
            sub::OBJ_ARRAY_DUMP => {
                let head = 2 * id + 9;
                need!(buf, head);
                let array = ObjArray {
                    id: read_id(&buf[1..], idn),
                    stack_serial: read_u32(&buf[1 + id..]),
                    len: read_u32(&buf[5 + id..]),
                    class_id: read_id(&buf[9 + id..], idn),
                    offset: self.pos,
                };
                if head as u64 + array.len as u64 * idn as u64 > self.seg_remaining {
                    return Err(ScanError::SubRecordOverrunsSegment { offset: self.pos });
                }
                v.obj_array_start(&array);
                self.seg_remaining -= head as u64;
                self.after_elements(array.len as u64, v);
                Ok(Some(head))
            }
            sub::PRIM_ARRAY_DUMP | sub::PRIM_ARRAY_NODATA => {
                let head = id + 10;
                need!(buf, head);
                let elem = self.basic_type(buf[id + 9], id + 9)?;
                let len = read_u32(&buf[5 + id..]);
                let has_data = tag == sub::PRIM_ARRAY_DUMP;
                let data = if has_data { len as u64 * elem.size(idn) as u64 } else { 0 };
                if head as u64 + data > self.seg_remaining {
                    return Err(ScanError::SubRecordOverrunsSegment { offset: self.pos });
                }
                v.prim_array(&PrimArray {
                    id: read_id(&buf[1..], idn),
                    stack_serial: read_u32(&buf[1 + id..]),
                    len,
                    elem,
                    offset: self.pos,
                    data_offset: has_data.then_some(self.pos + head as u64),
                });
                self.seg_remaining -= head as u64;
                if data > 0 {
                    self.state = State::SkipSub { remaining: data };
                }
                Ok(Some(head))
            }
            sub::CLASS_DUMP => self.parse_class_dump(buf, v),
            sub::ROOT_UNKNOWN => {
                need!(buf, 1 + id);
                v.gc_root(&root(RootKind::Unknown, 0, 0));
                self.take_sub(1 + id)
            }
            sub::ROOT_JNI_GLOBAL => {
                need!(buf, 1 + 2 * id);
                v.gc_root(&root(RootKind::JniGlobal, 0, 0));
                self.take_sub(1 + 2 * id)
            }
            sub::ROOT_JNI_LOCAL | sub::ROOT_JAVA_FRAME | sub::ROOT_THREAD_OBJECT | sub::ROOT_JNI_MONITOR => {
                need!(buf, 9 + id);
                let kind = match tag {
                    sub::ROOT_JNI_LOCAL => RootKind::JniLocal,
                    sub::ROOT_JAVA_FRAME => RootKind::JavaFrame,
                    sub::ROOT_THREAD_OBJECT => RootKind::ThreadObject,
                    _ => RootKind::JniMonitor,
                };
                v.gc_root(&root(kind, read_u32(&buf[1 + id..]), read_u32(&buf[5 + id..])));
                self.take_sub(9 + id)
            }
            sub::ROOT_NATIVE_STACK | sub::ROOT_THREAD_BLOCK => {
                need!(buf, 5 + id);
                let kind = if tag == sub::ROOT_NATIVE_STACK { RootKind::NativeStack } else { RootKind::ThreadBlock };
                v.gc_root(&root(kind, read_u32(&buf[1 + id..]), 0));
                self.take_sub(5 + id)
            }
            sub::ROOT_STICKY_CLASS
            | sub::ROOT_MONITOR_USED
            | sub::ROOT_INTERNED_STRING
            | sub::ROOT_FINALIZING
            | sub::ROOT_DEBUGGER
            | sub::ROOT_REFERENCE_CLEANUP
            | sub::ROOT_VM_INTERNAL
            | sub::ROOT_UNREACHABLE => {
                need!(buf, 1 + id);
                let kind = match tag {
                    sub::ROOT_STICKY_CLASS => RootKind::StickyClass,
                    sub::ROOT_MONITOR_USED => RootKind::MonitorUsed,
                    sub::ROOT_INTERNED_STRING => RootKind::InternedString,
                    sub::ROOT_FINALIZING => RootKind::Finalizing,
                    sub::ROOT_DEBUGGER => RootKind::Debugger,
                    sub::ROOT_REFERENCE_CLEANUP => RootKind::ReferenceCleanup,
                    sub::ROOT_VM_INTERNAL => RootKind::VmInternal,
                    _ => RootKind::Unreachable,
                };
                v.gc_root(&root(kind, 0, 0));
                self.take_sub(1 + id)
            }
            sub::HEAP_DUMP_INFO => {
                need!(buf, 5 + id);
                v.heap_dump_info(read_u32(&buf[1..]), read_id(&buf[5..], idn));
                self.take_sub(5 + id)
            }
            _ => Err(ScanError::UnknownSubRecord { tag, offset: self.pos }),
        }
    }

    fn parse_class_dump<V: Visitor + ?Sized>(&mut self, buf: &[u8], v: &mut V) -> Result<Option<usize>, ScanError> {
        let idn = self.id_size;
        let id = idn as usize;
        // tag, class, stack serial, super, loader, signers, protection domain,
        // 2 reserved ids, instance size, constant pool count.
        let mut p = 1 + 7 * id + 8;
        need!(buf, p + 2);
        let cp = read_u16(&buf[p..]);
        p += 2;
        for _ in 0..cp {
            need!(buf, p + 3);
            let ty = self.basic_type(buf[p + 2], p + 2)?;
            p += 3 + ty.size(idn) as usize;
        }
        need!(buf, p + 2);
        let static_count = read_u16(&buf[p..]);
        p += 2;
        let statics_start = p;
        for _ in 0..static_count {
            need!(buf, p + id + 1);
            let ty = self.basic_type(buf[p + id], p + id)?;
            p += id + 1 + ty.size(idn) as usize;
        }
        need!(buf, p + 2);
        let statics_end = p;
        let field_count = read_u16(&buf[p..]);
        p += 2;
        let fields_start = p;
        p += field_count as usize * (id + 1);
        if p as u64 > self.seg_remaining {
            return Err(ScanError::SubRecordOverrunsSegment { offset: self.pos });
        }
        need!(buf, p);
        for i in 0..field_count as usize {
            let at = fields_start + i * (id + 1) + id;
            self.basic_type(buf[at], at)?;
        }
        v.class_dump(&ClassDump {
            class_id: read_id(&buf[1..], idn),
            stack_serial: read_u32(&buf[1 + id..]),
            super_id: read_id(&buf[5 + id..], idn),
            loader_id: read_id(&buf[5 + 2 * id..], idn),
            signers_id: read_id(&buf[5 + 3 * id..], idn),
            protection_domain_id: read_id(&buf[5 + 4 * id..], idn),
            instance_size: read_u32(&buf[5 + 7 * id..]),
            offset: self.pos,
            statics_raw: &buf[statics_start..statics_end],
            static_count,
            fields_raw: &buf[fields_start..p],
            field_count,
            id_size: idn,
        });
        self.take_sub(p)
    }

    /// End of input. Closes an open object array / heap dump record so visitor
    /// state stays balanced, and reports truncation (D22).
    pub fn finish<V: Visitor + ?Sized>(&mut self, v: &mut V) -> ScanOutcome {
        let context = match self.state {
            State::Failed => None,
            State::Header => Some("file header"),
            State::RecordHeader if self.pending.is_empty() => None,
            State::RecordHeader => Some("record header"),
            State::RecordBody { .. } => Some("record body"),
            State::SkipRecord { .. } => Some("skipped record"),
            State::HeapSub if self.pending.is_empty() && self.seg_remaining == 0 => None,
            State::HeapSub => Some("heap dump sub-record"),
            State::SkipSub { .. } => Some("primitive array data"),
            State::ObjElems { .. } => Some("object array elements"),
        };
        if let State::ObjElems { .. } = self.state {
            v.obj_array_end();
        }
        if matches!(self.state, State::HeapSub | State::SkipSub { .. } | State::ObjElems { .. }) {
            v.heap_dump_end(self.pos);
        }
        let truncated = context.map(|context| Truncation { offset: self.pos, context });
        ScanOutcome {
            header: self.header,
            bytes: self.fed,
            complete: truncated.is_none() && self.error.is_none(),
            truncated,
            error: self.error.clone(),
            unknown_records: self.unknown_records,
            skipped_records: self.skipped_records,
            heap_dump_records: self.heap_dump_records,
            heap_dump_end_seen: self.heap_dump_end_seen,
        }
    }
}

/// Scan a `std::io::Read` stream in `chunk`-byte reads (host CLI, gzip streams).
pub fn scan_read<R: std::io::Read, V: Visitor + ?Sized>(reader: R, chunk: usize, v: &mut V) -> std::io::Result<ScanOutcome> {
    scan_read_with_progress(reader, chunk, v, |_| {})
}

/// [`scan_read`] that calls `progress(bytes_scanned)` after every chunk.
pub fn scan_read_with_progress<R: std::io::Read, V: Visitor + ?Sized, F: FnMut(u64)>(
    mut reader: R,
    chunk: usize,
    v: &mut V,
    mut progress: F,
) -> std::io::Result<ScanOutcome> {
    let mut scanner = Scanner::new();
    let mut buf = vec![0u8; chunk.max(4096)];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        if scanner.feed(&buf[..n], v).is_err() {
            break;
        }
        progress(scanner.position());
    }
    Ok(scanner.finish(v))
}
