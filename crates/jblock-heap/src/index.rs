//! Object index: dense indices, columnar object data, CSR reference graph
//! (feat-091, D03–D07, D11).
//!
//! Built from two sequential passes over the dump (a `rescan` callback, so the
//! source can be a file, a gzip stream or the browser's `FileReaderSync`):
//!
//! 1. **Collect**: id, class, file offset, kind and array length per object,
//!    the class layouts and the GC roots. Ids are then ranked (an adaptive
//!    stable sort: HotSpot writes objects in address order, only the class
//!    dumps written up front are out of place) and every column is permuted
//!    into rank order. Per-object reference bounds give the CSR offsets.
//! 2. **Link**: outbound references written into the presized CSR (null and
//!    dangling references skipped), then compacted in place.
//!
//! Columns use explicit widths and `try_reserve_exact`, so running out of
//! memory is an error, not a trap (D21).

use std::collections::TryReserveError;
use std::io;

use crate::hprof::{
    read_id, BasicType, ClassDump, FieldDesc, GcRoot, Header, IdSlice, Instance, ObjArray, PrimArray, RootKind,
    ScanOutcome, StackFrame, StaticField, Visitor,
};
use crate::idmap::{IdMap, ObjIdx, MAX_OBJECTS};
use crate::summary::SizeModel;
use crate::symbols::Symbols;
use crate::util::FastMap;

/// "No object" in index columns.
pub const NONE: u32 = u32::MAX;
/// `class_of` marker for primitive arrays: `PRIM_CLASS + BasicType as u32`.
const PRIM_CLASS: u32 = u32::MAX - 16;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u8)]
pub enum ObjKind {
    Instance = 0,
    ObjectArray = 1,
    PrimitiveArray = 2,
    Class = 3,
}

/// Flag in the kind byte: the object is a `java.lang.ref.Reference` whose
/// (non-null) `referent` is its last outbound edge.
const REFERENT_LAST: u8 = 0x80;

impl ObjKind {
    fn from_u8(b: u8) -> Self {
        match b & !REFERENT_LAST {
            0 => Self::Instance,
            1 => Self::ObjectArray,
            2 => Self::PrimitiveArray,
            _ => Self::Class,
        }
    }
}

#[derive(Debug)]
pub enum IndexError {
    Io(io::Error),
    /// More objects than an `ObjIdx` can address.
    TooManyObjects(u64),
    /// More references than the `u32` CSR offsets can address.
    TooManyReferences(u64),
    /// The same object id appears more than once.
    DuplicateIds(u64),
    /// A column could not be allocated (D21): which one and how many bytes.
    OutOfMemory { column: &'static str, bytes: u64 },
}

impl std::fmt::Display for IndexError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(e) => write!(f, "{e}"),
            Self::TooManyObjects(n) => write!(f, "{n} objects exceed the supported maximum of {MAX_OBJECTS}"),
            Self::TooManyReferences(n) => write!(f, "{n} references exceed the supported maximum of {}", u32::MAX),
            Self::DuplicateIds(n) => write!(f, "{n} object ids appear more than once"),
            Self::OutOfMemory { column, bytes } => {
                write!(f, "out of memory allocating {column} ({} MiB)", bytes >> 20)
            }
        }
    }
}

impl std::error::Error for IndexError {}

impl From<io::Error> for IndexError {
    fn from(e: io::Error) -> Self {
        Self::Io(e)
    }
}

/// `Vec` with exactly `n` elements, or [`IndexError::OutOfMemory`].
fn column<T: Clone>(column: &'static str, n: usize, fill: T) -> Result<Vec<T>, IndexError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_: TryReserveError| IndexError::OutOfMemory {
        column,
        bytes: (n * std::mem::size_of::<T>()) as u64,
    })?;
    v.resize(n, fill);
    Ok(v)
}

fn reserve<T>(v: &mut Vec<T>, column: &'static str, n: usize) -> Result<(), IndexError> {
    v.try_reserve_exact(n).map_err(|_| IndexError::OutOfMemory { column, bytes: (n * std::mem::size_of::<T>()) as u64 })
}

#[derive(Debug, Clone, Copy, Default)]
pub struct IndexOptions {
    /// Override the compressed-oops inference (same as the summary).
    pub compressed_oops: Option<bool>,
    /// Object count from the summary pass: presizes the pass-1 columns.
    pub expected_objects: Option<u64>,
}

/// Instance layout of one class (declared fields only; supers via `super_id`).
#[derive(Debug, Clone, Default)]
pub struct ClassLayout {
    pub super_id: u64,
    pub loader_id: u64,
    pub fields: Vec<FieldDesc>,
    pub statics: Vec<StaticField>,
}

/// The finished object index.
pub struct HeapIndex {
    pub ids: IdMap,
    pub id_size: u32,
    pub size_model: SizeModel,
    pub symbols: Symbols,
    /// Class id → layout.
    pub layouts: FastMap<ClassLayout>,
    kinds: Vec<u8>,
    class_of: Vec<u32>,
    offset_lo: Vec<u32>,
    offset_hi: Vec<u8>,
    shallow8: Vec<u32>,
    out_start: Vec<u32>,
    out_edges: Vec<u32>,
    roots: Vec<(ObjIdx, RootKind)>,
    /// Per root record: attached to its thread object (a stack local reached
    /// through the thread, as in Eclipse MAT) instead of being a root itself.
    attached: Vec<bool>,
    /// One entry per `ROOT_THREAD_OBJECT` (feat-098).
    thread_roots: Vec<ThreadRoot>,
    /// Thread object → its stack locals with frame numbers.
    stack_locals: FastMap<Vec<StackLocal>>,
    /// Pass outcomes (truncation, errors) of the collect pass.
    pub outcome: ScanOutcome,
}

impl HeapIndex {
    pub fn len(&self) -> u32 {
        self.ids.len()
    }

    pub fn is_empty(&self) -> bool {
        self.ids.is_empty()
    }

    pub fn kind(&self, i: ObjIdx) -> ObjKind {
        ObjKind::from_u8(self.kinds[i as usize])
    }

    /// Index of the object's class object (`None` for primitive arrays and
    /// objects whose class is not in the dump).
    pub fn class_of(&self, i: ObjIdx) -> Option<ObjIdx> {
        let c = self.class_of[i as usize];
        (c < PRIM_CLASS).then_some(c)
    }

    pub fn prim_type(&self, i: ObjIdx) -> Option<BasicType> {
        let c = self.class_of[i as usize];
        (PRIM_CLASS..NONE).contains(&c).then(|| BasicType::from_u8((c - PRIM_CLASS) as u8)).flatten()
    }

    /// Grouping key for "same class": the class object's index, a marker per
    /// primitive array type, or [`NONE`] for class objects (all `java.lang.Class`).
    pub fn class_key(&self, i: ObjIdx) -> u32 {
        self.class_of[i as usize]
    }

    /// Class loader of the object's class (of the class itself for class
    /// objects); `None` for the bootstrap loader and primitive arrays.
    pub fn loader_of(&self, i: ObjIdx) -> Option<ObjIdx> {
        let class_id = match self.kind(i) {
            ObjKind::Class => self.ids.id_of(i),
            _ => self.ids.id_of(self.class_of(i)?),
        };
        self.layouts.get(&class_id).map(|l| l.loader_id).filter(|&l| l != 0).and_then(|l| self.ids.index_of(l))
    }

    /// Estimated shallow size in bytes (see [`SizeModel`]).
    pub fn shallow(&self, i: ObjIdx) -> u64 {
        self.shallow8[i as usize] as u64 * 8
    }

    /// File offset (uncompressed) of the object's sub-record.
    pub fn offset(&self, i: ObjIdx) -> u64 {
        ((self.offset_hi[i as usize] as u64) << 32) | self.offset_lo[i as usize] as u64
    }

    pub fn outbound(&self, i: ObjIdx) -> &[u32] {
        let (a, b) = (self.out_start[i as usize] as usize, self.out_start[i as usize + 1] as usize);
        &self.out_edges[a..b]
    }

    pub fn edge_count(&self) -> u64 {
        self.out_edges.len() as u64
    }

    /// The `referent` of a `java.lang.ref.Reference` (weak, soft, phantom,
    /// final), when it is set and in the dump.
    pub fn referent(&self, i: ObjIdx) -> Option<ObjIdx> {
        (self.kinds[i as usize] & REFERENT_LAST != 0).then(|| *self.outbound(i).last().expect("flagged objects have the edge"))
    }

    /// Outbound references without a Reference's `referent`.
    pub fn strong_outbound(&self, i: ObjIdx) -> &[u32] {
        let out = self.outbound(i);
        if self.kinds[i as usize] & REFERENT_LAST != 0 {
            &out[..out.len() - 1]
        } else {
            out
        }
    }

    /// Resolved GC roots (one entry per root record; an object can appear more than once).
    pub fn roots(&self) -> &[(ObjIdx, RootKind)] {
        &self.roots
    }

    /// Roots of the dominator graph: every root record except thread-local
    /// ones (Java / JNI locals, native stack, thread block) whose thread object
    /// is in the dump — those are references from the thread instead.
    pub fn dominator_roots(&self) -> impl Iterator<Item = (ObjIdx, RootKind)> + '_ {
        self.roots.iter().zip(&self.attached).filter(|(_, &a)| !a).map(|(&r, _)| r)
    }

    /// Live threads (`ROOT_THREAD_OBJECT` records), in dump order.
    pub fn thread_roots(&self) -> &[ThreadRoot] {
        &self.thread_roots
    }

    /// Stack locals of a thread object, with the frame that holds them.
    pub fn stack_locals(&self, thread: ObjIdx) -> &[StackLocal] {
        self.stack_locals.get(&(thread as u64)).map_or(&[], Vec::as_slice)
    }

    /// Whether `i` is a stack local attached to its thread object.
    pub fn is_thread_local(&self, i: ObjIdx) -> Option<RootKind> {
        self.roots.iter().zip(&self.attached).find(|((o, _), &a)| a && *o == i).map(|((_, k), _)| *k)
    }

    /// Java-form name of the object's class (`long[]` for primitive arrays,
    /// `java.lang.Class` for class objects).
    pub fn class_name(&self, i: ObjIdx) -> String {
        if let Some(t) = self.prim_type(i) {
            return t.array_name().to_string();
        }
        match self.kind(i) {
            ObjKind::Class => "java.lang.Class".to_string(),
            _ => match self.class_of(i) {
                Some(c) => self.symbols.class_name(self.ids.id_of(c)),
                None => "<unknown class>".to_string(),
            },
        }
    }

    /// For class objects: the class's own name.
    pub fn class_object_name(&self, i: ObjIdx) -> String {
        self.symbols.class_name(self.ids.id_of(i))
    }

    /// Bytes held by the index columns (capacity, i.e. what the allocator holds).
    pub fn memory_bytes(&self) -> u64 {
        self.ids.heap_bytes()
            + self.kinds.capacity() as u64
            + self.class_of.capacity() as u64 * 4
            + self.offset_lo.capacity() as u64 * 4
            + self.offset_hi.capacity() as u64
            + self.shallow8.capacity() as u64 * 4
            + self.out_start.capacity() as u64 * 4
            + self.out_edges.capacity() as u64 * 4
            + self.roots.capacity() as u64 * 8
    }
}

/// Pass 1 collector: one row per object in file order.
struct Collect {
    header: Option<Header>,
    symbols: Symbols,
    layouts: FastMap<ClassLayout>,
    ids: Vec<u64>,
    kinds: Vec<u8>,
    /// Class reference per object as a dense class number (see `class_ids`),
    /// or a `PRIM_CLASS` marker; class objects get `NONE` (filled later).
    class_no: Vec<u32>,
    offset_lo: Vec<u32>,
    offset_hi: Vec<u8>,
    /// Array length (arrays), else 0.
    aux: Vec<u32>,
    class_numbers: FastMap<u32>,
    class_ids: Vec<u64>,
    /// (object id, kind, thread serial)
    /// (object id, kind, thread serial, extra: frame number / stack trace serial)
    roots: Vec<(u64, RootKind, u32, u32)>,
    error: Option<IndexError>,
}

impl Collect {
    fn new(expected: Option<u64>) -> Result<Self, IndexError> {
        let mut c = Collect {
            header: None,
            symbols: Symbols::default(),
            layouts: FastMap::default(),
            ids: Vec::new(),
            kinds: Vec::new(),
            class_no: Vec::new(),
            offset_lo: Vec::new(),
            offset_hi: Vec::new(),
            aux: Vec::new(),
            class_numbers: FastMap::default(),
            class_ids: Vec::new(),
            roots: Vec::new(),
            error: None,
        };
        if let Some(n) = expected {
            let n = n.min(MAX_OBJECTS) as usize;
            reserve(&mut c.ids, "object ids", n)?;
            reserve(&mut c.kinds, "object kinds", n)?;
            reserve(&mut c.class_no, "object classes", n)?;
            reserve(&mut c.offset_lo, "file offsets", n)?;
            reserve(&mut c.offset_hi, "file offsets", n)?;
            reserve(&mut c.aux, "array lengths", n)?;
        }
        Ok(c)
    }

    fn class_number(&mut self, class_id: u64) -> u32 {
        if let Some(&n) = self.class_numbers.get(&class_id) {
            return n;
        }
        let n = self.class_ids.len() as u32;
        self.class_ids.push(class_id);
        self.class_numbers.insert(class_id, n);
        n
    }

    fn push(&mut self, id: u64, kind: ObjKind, class_no: u32, offset: u64, aux: u32) {
        if self.error.is_some() {
            return;
        }
        if self.ids.len() as u64 >= MAX_OBJECTS {
            self.error = Some(IndexError::TooManyObjects(self.ids.len() as u64 + 1));
            return;
        }
        // Growth beyond the presized capacity (no summary counts) may fail too.
        if self.ids.len() == self.ids.capacity() {
            let more = (self.ids.len() / 2).max(1 << 16);
            for r in [
                reserve(&mut self.ids, "object ids", more),
                reserve(&mut self.kinds, "object kinds", more),
                reserve(&mut self.class_no, "object classes", more),
                reserve(&mut self.offset_lo, "file offsets", more),
                reserve(&mut self.offset_hi, "file offsets", more),
                reserve(&mut self.aux, "array lengths", more),
            ] {
                if let Err(e) = r {
                    self.error = Some(e);
                    return;
                }
            }
        }
        self.ids.push(id);
        self.kinds.push(kind as u8);
        self.class_no.push(class_no);
        self.offset_lo.push(offset as u32);
        self.offset_hi.push((offset >> 32) as u8);
        self.aux.push(aux);
    }
}

impl Visitor for Collect {
    fn header(&mut self, h: &Header) {
        self.header = Some(*h);
    }
    fn utf8(&mut self, id: u64, bytes: &[u8]) {
        self.symbols.utf8(id, bytes);
    }
    fn load_class(&mut self, a: u32, b: u64, c: u32, d: u64) {
        self.symbols.load_class(a, b, c, d);
    }
    fn stack_frame(&mut self, f: &StackFrame) {
        self.symbols.stack_frame(f);
    }
    fn stack_trace(&mut self, s: u32, t: u32, f: IdSlice<'_>) {
        self.symbols.stack_trace(s, t, f);
    }
    fn gc_root(&mut self, r: &GcRoot) {
        self.roots.push((r.object_id, r.kind, r.thread_serial, r.extra));
    }
    fn class_dump(&mut self, c: &ClassDump<'_>) {
        self.layouts.insert(
            c.class_id,
            ClassLayout { super_id: c.super_id, loader_id: c.loader_id, fields: c.fields().collect(), statics: c.statics().collect() },
        );
        self.push(c.class_id, ObjKind::Class, NONE, c.offset, 0);
    }
    fn instance(&mut self, i: &Instance<'_>) {
        let n = self.class_number(i.class_id);
        self.push(i.id, ObjKind::Instance, n, i.offset, 0);
    }
    fn obj_array_start(&mut self, a: &ObjArray) {
        let n = self.class_number(a.class_id);
        self.push(a.id, ObjKind::ObjectArray, n, a.offset, a.len);
    }
    fn prim_array(&mut self, a: &PrimArray) {
        self.push(a.id, ObjKind::PrimitiveArray, PRIM_CLASS + a.elem as u32, a.offset, a.len);
    }
}

/// Per-class facts derived from the layouts.
struct ClassFacts {
    /// Byte offsets of object fields inside an instance's field data
    /// (dump encoding: this class first, then its supers).
    ref_offsets: FastMap<Vec<u32>>,
    /// For `java.lang.ref.Reference` and subclasses: which of `ref_offsets` is `referent`.
    referent_slot: FastMap<usize>,
    /// Shallow size of one instance in the VM (see `SizeModel`).
    instance_size: FastMap<u64>,
}

impl ClassFacts {
    fn new(layouts: &FastMap<ClassLayout>, id_size: u32, m: &SizeModel, symbols: &Symbols) -> Self {
        let mut ref_offsets = FastMap::default();
        let mut referent_slot = FastMap::default();
        let mut instance_size = FastMap::default();
        let reference = symbols.class_id_by_raw_name("java/lang/ref/Reference");
        for &class_id in layouts.keys() {
            let (mut offs, mut at, mut blocks) = (Vec::new(), 0u32, Vec::new());
            let mut c = class_id;
            for _ in 0..1024 {
                let Some(l) = layouts.get(&c) else { break };
                let mut vm = 0u64;
                for f in &l.fields {
                    if f.ty == BasicType::Object {
                        if Some(c) == reference && symbols.text(f.name_id) == Some("referent") {
                            referent_slot.insert(class_id, offs.len());
                        }
                        offs.push(at);
                        vm += m.reference as u64;
                    } else {
                        vm += f.ty.size(id_size) as u64;
                    }
                    at += f.ty.size(id_size);
                }
                blocks.push(vm);
                if l.super_id == 0 {
                    break;
                }
                c = l.super_id;
            }
            ref_offsets.insert(class_id, offs);
            instance_size.insert(class_id, m.instance_from_blocks(&blocks));
        }
        ClassFacts { ref_offsets, referent_slot, instance_size }
    }
}

/// Pass 2: write outbound references into the presized CSR.
/// A live thread: its object, HPROF thread serial and stack trace serial.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThreadRoot {
    pub object: ObjIdx,
    pub serial: u32,
    pub trace_serial: u32,
}

/// An object held by a thread's stack (Java / JNI local, native stack, thread block).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackLocal {
    pub object: ObjIdx,
    pub kind: RootKind,
    /// Index into the thread's stack trace (0 = top); `None` if unknown.
    pub frame: Option<u32>,
}

/// Root kinds that belong to one thread's stack.
fn thread_local_kind(k: RootKind) -> bool {
    matches!(k, RootKind::JavaFrame | RootKind::JniLocal | RootKind::NativeStack | RootKind::ThreadBlock)
}

struct Link<'a> {
    ids: &'a IdMap,
    class_of: &'a [u32],
    out_start: &'a [u32],
    edges: &'a mut [u32],
    ref_offsets: &'a FastMap<Vec<u32>>,
    referent_slot: &'a FastMap<usize>,
    kinds: &'a mut [u8],
    id_size: u32,
    /// Open object array: (next slot, end).
    array: Option<(usize, usize)>,
    /// Thread object → its stack locals (MAT: thread → local references).
    thread_locals: &'a FastMap<Vec<StackLocal>>,
    /// Class object of each primitive array type (`[I` …), by BasicType.
    prim_class: [u32; 12],
}

impl Link<'_> {
    #[inline]
    fn slots(&self, src: ObjIdx) -> (usize, usize) {
        (self.out_start[src as usize] as usize, self.out_start[src as usize + 1] as usize)
    }

    #[inline]
    fn put(&mut self, at: &mut usize, end: usize, target: u64) {
        if target == 0 || *at >= end {
            return;
        }
        if let Some(t) = self.ids.index_of(target) {
            self.edges[*at] = t;
            *at += 1;
        }
    }

    #[inline]
    fn put_idx(&mut self, at: &mut usize, end: usize, target: u32) {
        if target < PRIM_CLASS && *at < end {
            self.edges[*at] = target;
            *at += 1;
        }
    }
}

impl Visitor for Link<'_> {
    fn class_dump(&mut self, c: &ClassDump<'_>) {
        let Some(src) = self.ids.index_of(c.class_id) else { return };
        let (mut at, end) = self.slots(src);
        for target in [c.super_id, c.loader_id, c.signers_id, c.protection_domain_id] {
            self.put(&mut at, end, target);
        }
        for s in c.statics() {
            if s.ty == BasicType::Object {
                self.put(&mut at, end, s.value);
            }
        }
    }

    fn instance(&mut self, i: &Instance<'_>) {
        let Some(src) = self.ids.index_of(i.id) else { return };
        let (mut at, end) = self.slots(src);
        self.put_idx(&mut at, end, self.class_of[src as usize]);
        let id_size = self.id_size;
        let offsets = self.ref_offsets;
        if let Some(offs) = offsets.get(&i.class_id) {
            // A Reference's referent goes last so it can be told apart (see `referent`).
            let referent = self.referent_slot.get(&i.class_id).copied();
            let read = |k: usize| {
                let o = offs[k] as usize;
                (o + id_size as usize <= i.fields.len()).then(|| read_id(&i.fields[o..], id_size))
            };
            for k in (0..offs.len()).filter(|&k| Some(k) != referent) {
                if let Some(target) = read(k) {
                    self.put(&mut at, end, target);
                }
            }
            if let Some(target) = referent.and_then(read) {
                let before = at;
                self.put(&mut at, end, target);
                if at > before {
                    self.kinds[src as usize] |= REFERENT_LAST;
                }
            }
        }
        if let Some(locals) = self.thread_locals.get(&(src as u64)) {
            for l in locals {
                self.put_idx(&mut at, end, l.object);
            }
        }
    }

    fn prim_array(&mut self, a: &PrimArray) {
        let Some(src) = self.ids.index_of(a.id) else { return };
        let (mut at, end) = self.slots(src);
        self.put_idx(&mut at, end, self.prim_class[a.elem as usize]);
    }

    fn obj_array_start(&mut self, a: &ObjArray) {
        self.array = None;
        let Some(src) = self.ids.index_of(a.id) else { return };
        let (mut at, end) = self.slots(src);
        self.put_idx(&mut at, end, self.class_of[src as usize]);
        self.array = Some((at, end));
    }

    fn obj_array_elements(&mut self, e: IdSlice<'_>) {
        let Some((mut at, end)) = self.array else { return };
        for id in e.iter() {
            self.put(&mut at, end, id);
        }
        self.array = Some((at, end));
    }

    fn obj_array_end(&mut self) {
        self.array = None;
    }
}

/// Build the index with two passes; `rescan` must replay the same dump from
/// its first byte into the given visitor each time it is called.
pub fn build_index<F>(mut rescan: F, opts: &IndexOptions) -> Result<HeapIndex, IndexError>
where
    F: FnMut(&mut dyn Visitor) -> io::Result<ScanOutcome>,
{
    // ---- Pass 1: collect ----
    let mut col = Collect::new(opts.expected_objects)?;
    let outcome = rescan(&mut col)?;
    if let Some(e) = col.error.take() {
        return Err(e);
    }
    let header = col.header.or(outcome.header);
    let id_size = header.map_or(8, |h| h.id_size);
    let n = col.ids.len();

    // Rank ids. HotSpot dumps are address-ordered except the class dumps that
    // come first, so the adaptive stable sort runs in near-linear time.
    let mut perm: Vec<u32> = column("sort permutation", n, 0u32)?;
    for (i, p) in perm.iter_mut().enumerate() {
        *p = i as u32;
    }
    {
        let ids = &col.ids;
        if !ids.windows(2).all(|w| w[0] < w[1]) {
            perm.sort_by_key(|&i| ids[i as usize]);
        }
    }
    let dups = perm.windows(2).filter(|w| col.ids[w[0] as usize] == col.ids[w[1] as usize]).count();
    if dups > 0 {
        return Err(IndexError::DuplicateIds(dups as u64));
    }

    fn permute<T: Copy>(src: Vec<T>, perm: &[u32], name: &'static str) -> Result<Vec<T>, IndexError> {
        let mut out = Vec::new();
        reserve(&mut out, name, perm.len())?;
        out.extend(perm.iter().map(|&p| src[p as usize]));
        Ok(out)
    }
    let (min_id, max_id) = (col.ids.iter().copied().min().unwrap_or(0), col.ids.iter().copied().max().unwrap_or(0));
    let sorted_ids = permute(std::mem::take(&mut col.ids), &perm, "object ids")?;
    let ids = IdMap::from_sorted(sorted_ids);
    let mut kinds = permute(std::mem::take(&mut col.kinds), &perm, "object kinds")?;
    let class_no = permute(std::mem::take(&mut col.class_no), &perm, "object classes")?;
    let offset_lo = permute(std::mem::take(&mut col.offset_lo), &perm, "file offsets")?;
    let offset_hi = permute(std::mem::take(&mut col.offset_hi), &perm, "file offsets")?;
    let aux = permute(std::mem::take(&mut col.aux), &perm, "array lengths")?;
    drop(perm);

    let size_model = SizeModel::infer(id_size, min_id, max_id, opts.compressed_oops).with_field_layout(&col.symbols);
    let facts = ClassFacts::new(&col.layouts, id_size, &size_model, &col.symbols);
    let class_class = col.symbols.class_id_by_raw_name("java/lang/Class").and_then(|c| ids.index_of(c)).unwrap_or(NONE);
    let class_obj: Vec<u32> = col.class_ids.iter().map(|&c| ids.index_of(c).unwrap_or(NONE)).collect();

    // class_of, shallow sizes and reference bounds, in rank order.
    let mut class_of = column("object classes", n, NONE)?;
    let mut shallow8 = column("shallow sizes", n, 0u32)?;
    let mut out_start = column("reference offsets", n + 1, 0u32)?;
    // Stack locals hang off their thread object (as in Eclipse MAT), so a
    // thread retains what only its stack keeps alive.
    let mut thread_of_serial: crate::util::SerialMap<u32> = Default::default();
    let mut thread_roots = Vec::new();
    for &(id, kind, serial, extra) in &col.roots {
        if kind == RootKind::ThreadObject {
            if let Some(t) = ids.index_of(id) {
                thread_of_serial.insert(serial, t);
                thread_roots.push(ThreadRoot { object: t, serial, trace_serial: extra });
            }
        }
    }
    let mut thread_locals: FastMap<Vec<StackLocal>> = FastMap::default();
    let mut roots = Vec::with_capacity(col.roots.len());
    let mut attached = Vec::with_capacity(col.roots.len());
    for &(id, kind, serial, extra) in &col.roots {
        let Some(o) = ids.index_of(id) else { continue };
        let thread = thread_local_kind(kind).then(|| thread_of_serial.get(&serial).copied()).flatten();
        if let Some(t) = thread {
            // Java / JNI locals carry the frame number (index into the stack trace; -1 = unknown).
            let frame = matches!(kind, RootKind::JavaFrame | RootKind::JniLocal).then_some(extra).filter(|&f| f != u32::MAX);
            thread_locals.entry(t as u64).or_default().push(StackLocal { object: o, kind, frame });
        }
        roots.push((o, kind));
        attached.push(thread.is_some());
    }
    // Primitive arrays reference their array class (`[I` …) like object arrays do.
    let mut prim_class = [NONE; 12];
    for ty in BasicType::PRIMITIVES {
        prim_class[ty as usize] =
            col.symbols.class_id_by_raw_name(ty.array_descriptor()).and_then(|c| ids.index_of(c)).unwrap_or(NONE);
    }

    let mut total: u64 = 0;
    for i in 0..n {
        let cn = class_no[i];
        let (class, size, bound) = match ObjKind::from_u8(kinds[i]) {
            ObjKind::Instance => {
                let class_id = col.class_ids[cn as usize];
                let refs = facts.ref_offsets.get(&class_id).map_or(0, |v| v.len() as u64);
                let size = facts.instance_size.get(&class_id).copied().unwrap_or_else(|| size_model.instance(0));
                let locals = thread_locals.get(&(i as u64)).map_or(0, |l| l.len() as u64);
                (class_obj[cn as usize], size, refs + 1 + locals)
            }
            ObjKind::ObjectArray => {
                (class_obj[cn as usize], size_model.array(aux[i], BasicType::Object), aux[i] as u64 + 1)
            }
            ObjKind::PrimitiveArray => {
                let ty = BasicType::from_u8((cn - PRIM_CLASS) as u8).unwrap_or(BasicType::Byte);
                (cn, size_model.array(aux[i], ty), u64::from(prim_class[ty as usize] != NONE))
            }
            ObjKind::Class => {
                let layout = &col.layouts[&ids.id_of(i as u32)];
                let static_refs = layout.statics.iter().filter(|s| s.ty == BasicType::Object).count() as u64;
                let statics: u64 = layout
                    .statics
                    .iter()
                    .map(|s| if s.ty == BasicType::Object { size_model.reference as u64 } else { s.ty.size(id_size) as u64 })
                    .sum();
                // Class objects count their static fields only, as in Eclipse MAT
                // (U3, design doc §5.6); the Class mirror itself is not included.
                (class_class, statics, 4 + static_refs)
            }
        };
        class_of[i] = class;
        shallow8[i] = size.div_ceil(8).min(u32::MAX as u64) as u32;
        out_start[i] = total.min(u32::MAX as u64) as u32;
        total += bound;
    }
    if total > u32::MAX as u64 - 1 {
        return Err(IndexError::TooManyReferences(total));
    }
    out_start[n] = total as u32;
    drop(class_no);
    drop(aux);

    // ---- Pass 2: link ----
    let mut edges = column("references", total as usize, NONE)?;
    {
        let mut link = Link {
            ids: &ids,
            class_of: &class_of,
            out_start: &out_start,
            edges: &mut edges,
            ref_offsets: &facts.ref_offsets,
            referent_slot: &facts.referent_slot,
            kinds: &mut kinds,
            id_size,
            array: None,
            thread_locals: &thread_locals,
            prim_class,
        };
        rescan(&mut link)?;
    }
    // Compact: drop the unused slots (null / dangling references) in place.
    let mut write = 0usize;
    for i in 0..n {
        let (a, b) = (out_start[i] as usize, out_start[i + 1] as usize);
        out_start[i] = write as u32;
        for k in a..b {
            let e = edges[k];
            if e != NONE {
                edges[write] = e;
                write += 1;
            }
        }
    }
    out_start[n] = write as u32;
    edges.truncate(write);
    edges.shrink_to_fit();

    Ok(HeapIndex {
        ids,
        id_size,
        size_model,
        symbols: col.symbols,
        layouts: col.layouts,
        kinds,
        class_of,
        offset_lo,
        offset_hi,
        shallow8,
        out_start,
        out_edges: edges,
        roots,
        attached,
        thread_roots,
        stack_locals: thread_locals,
        outcome,
    })
}

#[cfg(test)]
pub(crate) mod tests;
