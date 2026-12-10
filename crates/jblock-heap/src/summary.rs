//! Streaming heap summary (feat-088, M1): one pass, no object id map.
//!
//! Produces the class histogram (count + estimated shallow size), the largest
//! arrays, GC root counts and per-thread stacks. Memory is proportional to the
//! number of classes and UTF8 records, never to the number of objects.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use crate::hprof::{
    BasicType, ClassDump, GcRoot, Header, IdSlice, Instance, ObjArray, PrimArray, RootKind, ScanOutcome,
    StackFrame, Truncation, Version, Visitor,
};
use crate::symbols::{FrameInfo, Symbols};
use crate::util::{FastMap, SerialMap};

/// Object layout assumptions for shallow sizes (U3: user-visible numbers).
///
/// HPROF does not record header sizes or whether references were compressed,
/// so they are inferred: with 8-byte ids, a heap whose object addresses span
/// less than 32 GiB is assumed to use compressed oops and compressed class
/// pointers (the HotSpot defaults below 32 GiB of heap).
///
/// Field layout: JDK 15+ packs a subclass's fields into gaps of its
/// superclasses (JDK-8237767); up to JDK 14 each class's field block started
/// after its superclass's block rounded up to the reference size. HPROF does
/// not record the JVM version, so the layout is inferred from a class that
/// appeared in JDK 15 ([`PACKED_FIELDS_MARKER`]). Verified against the JVM's
/// own histogram on JDK 8 and 21 and against Eclipse MAT (design doc §5.6).
///
/// Known blind spots (shared with Eclipse MAT): fields the VM injects into a
/// few JDK classes (`ClassLoader`, `Module`, `MemberName`, …) and `@Contended`
/// padding (JDK 8 `Thread`: 120 B here vs 376 B in the VM) are not in the
/// dump, so those instances come out smaller. Class objects count their static
/// fields only, like MAT (the `java.lang.Class` mirror itself, ~100 B in the
/// VM, is left out), and array-class mirrors are not dumped at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct SizeModel {
    pub compressed_oops: bool,
    /// `false` when forced by [`SummaryOptions::compressed_oops`].
    pub inferred: bool,
    pub object_header: u32,
    pub array_header: u32,
    pub reference: u32,
    pub alignment: u32,
    /// JDK 15+ field layout (packed across the hierarchy).
    pub packed_fields: bool,
}

/// Class that exists from JDK 15 on, the release where the packed field layout
/// became the default (hidden classes, JEP 371).
pub const PACKED_FIELDS_MARKER: &str = "java/lang/invoke/MethodHandles$Lookup$ClassOption";

impl SizeModel {
    const BIT32: Self =
        Self { compressed_oops: false, inferred: true, object_header: 8, array_header: 12, reference: 4, alignment: 8, packed_fields: true };
    const COMPRESSED: Self =
        Self { compressed_oops: true, inferred: true, object_header: 12, array_header: 16, reference: 4, alignment: 8, packed_fields: true };
    const WIDE: Self =
        Self { compressed_oops: false, inferred: true, object_header: 16, array_header: 24, reference: 8, alignment: 8, packed_fields: true };

    /// The same model with the field layout inferred from the loaded classes.
    pub fn with_field_layout(self, symbols: &Symbols) -> Self {
        Self { packed_fields: symbols.class_id_by_raw_name(PACKED_FIELDS_MARKER).is_some(), ..self }
    }

    /// Instance size from the VM field bytes of each class in the hierarchy,
    /// the object's own class first, then its supers.
    pub fn instance_from_blocks(&self, blocks: &[u64]) -> u64 {
        if self.packed_fields {
            return self.instance(blocks.iter().sum());
        }
        let r = self.reference as u64;
        let mut off = self.object_header as u64;
        for (k, b) in blocks.iter().rev().enumerate() {
            off += b;
            if k + 1 < blocks.len() {
                off = off.div_ceil(r) * r;
            }
        }
        self.align(off)
    }

    /// The two models a dump with `id_size` can use: `[compressed, wide]`
    /// (both the 32-bit model for 4-byte ids).
    fn candidates(id_size: u32) -> [Self; 2] {
        if id_size == 4 {
            [Self::BIT32, Self::BIT32]
        } else {
            [Self::COMPRESSED, Self::WIDE]
        }
    }

    pub fn infer(id_size: u32, min_id: u64, max_id: u64, forced: Option<bool>) -> Self {
        let [compressed, wide] = Self::candidates(id_size);
        if id_size == 4 {
            return Self { inferred: forced.is_none(), ..compressed };
        }
        let use_compressed = forced.unwrap_or(max_id.saturating_sub(min_id) < 32 << 30);
        Self { inferred: forced.is_none(), ..if use_compressed { compressed } else { wide } }
    }

    fn align(&self, n: u64) -> u64 {
        let a = self.alignment as u64;
        n.div_ceil(a) * a
    }

    /// Shallow size of an instance whose fields (whole hierarchy) take `field_bytes`.
    pub fn instance(&self, field_bytes: u64) -> u64 {
        self.align(self.object_header as u64 + field_bytes)
    }

    pub fn array(&self, len: u32, elem: BasicType) -> u64 {
        self.align(self.array_header as u64 + len as u64 * self.elem_bytes(elem) as u64)
    }

    pub fn elem_bytes(&self, elem: BasicType) -> u32 {
        if elem == BasicType::Object {
            self.reference
        } else {
            elem.size(8)
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct SummaryOptions {
    /// Rows kept in [`HeapSummary::largest_arrays`].
    pub top_arrays: usize,
    /// Override the compressed-oops inference.
    pub compressed_oops: Option<bool>,
}

impl Default for SummaryOptions {
    fn default() -> Self {
        Self { top_arrays: 25, compressed_oops: None }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RowKind {
    Instance,
    ObjectArray,
    PrimitiveArray,
    /// `java.lang.Class` mirrors (one per CLASS_DUMP record).
    Class,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HistogramRow {
    pub class_name: String,
    /// Class object id (0 for primitive arrays, which have no class record).
    pub class_id: u64,
    pub kind: RowKind,
    pub count: u64,
    pub shallow_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ArrayInfo {
    pub object_id: u64,
    pub class_name: String,
    pub length: u32,
    pub shallow_bytes: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RootCount {
    pub kind: RootKind,
    pub count: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ThreadInfo {
    pub serial: u32,
    pub object_id: u64,
    pub frames: Vec<FrameInfo>,
    /// Java-frame GC roots (local variables / operands) of this thread.
    pub local_roots: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub struct Totals {
    pub objects: u64,
    pub instances: u64,
    pub object_arrays: u64,
    pub primitive_arrays: u64,
    pub classes: u64,
    pub shallow_bytes: u64,
    pub gc_roots: u64,
}

#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct HeapSummary {
    pub version: Version,
    pub id_size: u32,
    pub timestamp_ms: u64,
    pub file_bytes: u64,
    pub complete: bool,
    pub truncated: Option<Truncation>,
    pub error: Option<String>,
    pub unknown_records: u64,
    pub size_model: SizeModel,
    pub references: ReferenceStats,
    pub totals: Totals,
    /// Sorted by shallow size, descending.
    pub histogram: Vec<HistogramRow>,
    pub largest_arrays: Vec<ArrayInfo>,
    pub roots: Vec<RootCount>,
    pub threads: Vec<ThreadInfo>,
}

/// Sort column for [`query_histogram`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HistogramSort {
    #[default]
    Shallow,
    Count,
    Name,
}

/// One page of the class histogram, sorted and filtered (web table).
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct HistogramQuery {
    pub offset: usize,
    pub limit: usize,
    pub sort: HistogramSort,
    pub descending: bool,
    /// Case-insensitive substring of the class name.
    pub filter: String,
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HistogramPage {
    /// Rows matching the filter.
    pub total: usize,
    pub count: u64,
    pub shallow_bytes: u64,
    pub rows: Vec<HistogramRow>,
}

pub fn query_histogram(rows: &[HistogramRow], q: &HistogramQuery) -> HistogramPage {
    let needle = q.filter.trim().to_lowercase();
    let mut hits: Vec<&HistogramRow> =
        rows.iter().filter(|r| needle.is_empty() || r.class_name.to_lowercase().contains(&needle)).collect();
    hits.sort_by(|a, b| {
        let ord = match q.sort {
            HistogramSort::Shallow => a.shallow_bytes.cmp(&b.shallow_bytes),
            HistogramSort::Count => a.count.cmp(&b.count),
            HistogramSort::Name => a.class_name.cmp(&b.class_name),
        };
        let ord = if q.descending { ord.reverse() } else { ord };
        ord.then_with(|| a.class_name.cmp(&b.class_name))
    });
    HistogramPage {
        total: hits.len(),
        count: hits.iter().map(|r| r.count).sum(),
        shallow_bytes: hits.iter().map(|r| r.shallow_bytes).sum(),
        rows: hits.into_iter().skip(q.offset).take(q.limit.max(1)).cloned().collect(),
    }
}

#[derive(Default, Clone)]
struct Shape {
    super_id: u64,
    refs: u32,
    prim_bytes: u32,
    static_refs: u32,
    static_prim_bytes: u32,
    /// Declared instance field types, in dump order (reference offsets).
    fields: Vec<BasicType>,
}

/// Per-class instance statistics.
#[derive(Default)]
struct InstStats {
    count: u64,
    /// Non-null reference fields over all instances (feat-093 estimate).
    non_null_refs: u64,
    /// Byte offsets of reference fields in the dump encoding, resolved at the
    /// first instance (`None` if the class layout was not known yet).
    ref_offsets: Option<Box<[u32]>>,
}

/// Reference counts for the memory estimate of the object index (feat-093).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct ReferenceStats {
    /// Edges the index will hold: non-null references plus one class edge
    /// per instance / object array (dangling references are not detected).
    pub estimated: u64,
    /// Slots the index presizes before compaction (every reference field).
    pub bound: u64,
}

/// Array totals: count + exact aligned shallow sums under both size models.
#[derive(Default, Clone, Copy)]
struct ArrayTotals {
    count: u64,
    shallow: [u64; 2],
}

impl ArrayTotals {
    fn add(&mut self, models: &[SizeModel; 2], len: u32, elem: BasicType) {
        self.count += 1;
        self.shallow[0] += models[0].array(len, elem);
        self.shallow[1] += models[1].array(len, elem);
    }
}

/// Visitor that builds a [`HeapSummary`].
pub struct SummaryBuilder {
    opts: SummaryOptions,
    header: Option<Header>,
    models: [SizeModel; 2],
    pub symbols: Symbols,
    shapes: FastMap<Shape>,
    instances: FastMap<InstStats>,
    /// Object array elements: (total, non-null).
    array_elements: (u64, u64),
    /// Class object references: (bound, non-null).
    class_refs: (u64, u64),
    obj_arrays: FastMap<ArrayTotals>,
    prim_arrays: [ArrayTotals; 12],
    /// Largest arrays, kept separately per kind: within a kind the ranking does
    /// not depend on the (not yet known) size model.
    top_obj: BinaryHeap<Reverse<(u32, u64, u64)>>,
    top_prim: BinaryHeap<Reverse<(u64, u64, u8, u32)>>,
    roots: BTreeMap<RootKind, u64>,
    thread_objects: Vec<(u32, u64, u32)>,
    local_roots: SerialMap<u64>,
    /// Stack roots of every kind (Java / JNI locals, native stack, thread
    /// block) per thread serial: the index attaches them to the thread object.
    stack_roots: SerialMap<u64>,
    min_id: u64,
    max_id: u64,
}

impl SummaryBuilder {
    pub fn new(opts: SummaryOptions) -> Self {
        Self {
            opts,
            header: None,
            models: SizeModel::candidates(8),
            symbols: Symbols::default(),
            shapes: FastMap::default(),
            instances: FastMap::default(),
            array_elements: (0, 0),
            class_refs: (0, 0),
            obj_arrays: FastMap::default(),
            prim_arrays: [ArrayTotals::default(); 12],
            top_obj: BinaryHeap::new(),
            top_prim: BinaryHeap::new(),
            roots: BTreeMap::new(),
            thread_objects: Vec::new(),
            local_roots: SerialMap::default(),
            stack_roots: SerialMap::default(),
            min_id: u64::MAX,
            max_id: 0,
        }
    }

    #[inline]
    fn see(&mut self, id: u64) {
        self.min_id = self.min_id.min(id);
        self.max_id = self.max_id.max(id);
    }

    fn push_top<T: Ord>(heap: &mut BinaryHeap<Reverse<T>>, cap: usize, item: T) {
        if cap == 0 {
            return;
        }
        if heap.len() < cap {
            heap.push(Reverse(item));
        } else if heap.peek().is_some_and(|Reverse(min)| item > *min) {
            heap.pop();
            heap.push(Reverse(item));
        }
    }

    /// Dump-encoding offsets of `class_id`'s reference fields (class first,
    /// then supers), or `None` if part of the hierarchy is still unknown.
    fn ref_offsets(&self, class_id: u64, id_size: u32) -> Option<Box<[u32]>> {
        let mut offs = Vec::new();
        let (mut at, mut c) = (0u32, class_id);
        for _ in 0..1024 {
            let s = self.shapes.get(&c)?;
            for &ty in &s.fields {
                if ty == BasicType::Object {
                    offs.push(at);
                }
                at += ty.size(id_size);
            }
            if s.super_id == 0 {
                return Some(offs.into_boxed_slice());
            }
            c = s.super_id;
        }
        None
    }

    /// Reference fields of one instance of `class_id` (whole hierarchy).
    fn ref_count(&self, class_id: u64) -> u64 {
        let (mut n, mut c) = (0u64, class_id);
        for _ in 0..1024 {
            let Some(s) = self.shapes.get(&c) else { break };
            n += s.refs as u64;
            if s.super_id == 0 {
                break;
            }
            c = s.super_id;
        }
        n
    }

    /// Shallow size of one instance of `class_id` under `m` (whole hierarchy).
    fn instance_size(&self, class_id: u64, m: &SizeModel, memo: &mut FastMap<u64>) -> u64 {
        if let Some(&b) = memo.get(&class_id) {
            return b;
        }
        let mut blocks = Vec::new();
        let mut c = class_id;
        // Bounded walk: a corrupt super chain must not loop forever.
        for _ in 0..1024 {
            let Some(s) = self.shapes.get(&c) else { break };
            blocks.push(s.refs as u64 * m.reference as u64 + s.prim_bytes as u64);
            if s.super_id == 0 {
                break;
            }
            c = s.super_id;
        }
        let size = m.instance_from_blocks(&blocks);
        memo.insert(class_id, size);
        size
    }

    pub fn finish(self, outcome: &ScanOutcome) -> HeapSummary {
        let header = self.header.or(outcome.header);
        let id_size = header.map_or(8, |h| h.id_size);
        let (min_id, max_id) = if self.min_id <= self.max_id { (self.min_id, self.max_id) } else { (0, 0) };
        let m = SizeModel::infer(id_size, min_id, max_id, self.opts.compressed_oops).with_field_layout(&self.symbols);
        let pick = usize::from(!m.compressed_oops && id_size == 8);
        let mut memo = FastMap::default();
        let mut histogram = Vec::new();
        let mut totals = Totals::default();
        let class_class = self.symbols.class_id_by_raw_name("java/lang/Class").unwrap_or(0);

        // Reference statistics for the index memory estimate.
        let mut references = ReferenceStats::default();
        for (&class_id, st) in &self.instances {
            let fields = self.ref_count(class_id);
            references.bound += st.count * (fields + 1);
            references.estimated += st.count
                + if st.ref_offsets.is_some() { st.non_null_refs } else { st.count * fields };
        }
        let object_arrays: u64 = self.obj_arrays.values().map(|t| t.count).sum();
        references.bound += self.array_elements.0 + object_arrays + self.class_refs.0;
        references.estimated += self.array_elements.1 + object_arrays + self.class_refs.1;
        // Primitive arrays → their array class; thread objects → stack locals (index.rs).
        for ty in BasicType::PRIMITIVES {
            let dumped = self.symbols.class_id_by_raw_name(ty.array_descriptor()).is_some_and(|c| self.shapes.contains_key(&c));
            if dumped {
                references.bound += self.prim_arrays[ty as usize].count;
                references.estimated += self.prim_arrays[ty as usize].count;
            }
        }
        let locals: u64 = self
            .thread_objects
            .iter()
            .map(|&(serial, _, _)| self.stack_roots.get(&serial).copied().unwrap_or(0))
            .sum();
        references.bound += locals;
        references.estimated += locals;

        for (&class_id, st) in &self.instances {
            let count = st.count;
            if class_id == class_class {
                // Primitive mirrors (int.class, …) are dumped as plain instances;
                // they are counted in the java.lang.Class row below.
                continue;
            }
            let shallow = count * self.instance_size(class_id, &m, &mut memo);
            totals.instances += count;
            totals.shallow_bytes += shallow;
            histogram.push(HistogramRow {
                class_name: self.symbols.class_name(class_id),
                class_id,
                kind: RowKind::Instance,
                count,
                shallow_bytes: shallow,
            });
        }
        for (&class_id, t) in &self.obj_arrays {
            totals.object_arrays += t.count;
            totals.shallow_bytes += t.shallow[pick];
            histogram.push(HistogramRow {
                class_name: self.symbols.class_name(class_id),
                class_id,
                kind: RowKind::ObjectArray,
                count: t.count,
                shallow_bytes: t.shallow[pick],
            });
        }
        for ty in BasicType::PRIMITIVES {
            let t = self.prim_arrays[ty as usize];
            if t.count == 0 {
                continue;
            }
            totals.primitive_arrays += t.count;
            totals.shallow_bytes += t.shallow[pick];
            histogram.push(HistogramRow {
                class_name: ty.array_name().to_string(),
                class_id: 0,
                kind: RowKind::PrimitiveArray,
                count: t.count,
                shallow_bytes: t.shallow[pick],
            });
        }
        let primitive_mirrors = self.instances.get(&class_class).map_or(0, |st| st.count);
        let classes = self.shapes.len() as u64 + primitive_mirrors;
        if classes > 0 {
            // Class objects count their static fields only (8-byte aligned), as in
            // Eclipse MAT (U3, design doc §5.6). Primitive mirrors (int.class …) are
            // dumped as plain java.lang.Class instances and keep their instance size.
            let statics: u64 = self
                .shapes
                .values()
                .map(|s| (s.static_refs as u64 * m.reference as u64 + s.static_prim_bytes as u64).div_ceil(8) * 8)
                .sum();
            let mirrors = primitive_mirrors * self.instance_size(class_class, &m, &mut memo);
            let shallow = statics + mirrors;
            totals.classes = classes;
            totals.shallow_bytes += shallow;
            histogram.push(HistogramRow {
                class_name: "java.lang.Class".into(),
                class_id: class_class,
                kind: RowKind::Class,
                count: classes,
                shallow_bytes: shallow,
            });
        }
        histogram.sort_by(|a, b| b.shallow_bytes.cmp(&a.shallow_bytes).then_with(|| a.class_name.cmp(&b.class_name)));
        totals.objects = totals.instances + totals.object_arrays + totals.primitive_arrays + totals.classes;
        totals.gc_roots = self.roots.values().sum();

        let mut largest_arrays: Vec<ArrayInfo> = self
            .top_obj
            .iter()
            .map(|&Reverse((len, object_id, class_id))| ArrayInfo {
                object_id,
                class_name: self.symbols.class_name(class_id),
                length: len,
                shallow_bytes: m.array(len, BasicType::Object),
            })
            .chain(self.top_prim.iter().map(|&Reverse((_, object_id, ty, len))| {
                let ty = BasicType::from_u8(ty).expect("stored from a valid type");
                ArrayInfo { object_id, class_name: ty.array_name().to_string(), length: len, shallow_bytes: m.array(len, ty) }
            }))
            .collect();
        largest_arrays.sort_by(|a, b| b.shallow_bytes.cmp(&a.shallow_bytes).then(a.object_id.cmp(&b.object_id)));
        largest_arrays.truncate(self.opts.top_arrays);

        let threads = self
            .thread_objects
            .iter()
            .map(|&(serial, object_id, trace_serial)| ThreadInfo {
                serial,
                object_id,
                frames: self
                    .symbols
                    .trace(trace_serial)
                    .map(|(_, ids)| ids.iter().filter_map(|&f| self.symbols.frame(f)).collect())
                    .unwrap_or_default(),
                local_roots: self.local_roots.get(&serial).copied().unwrap_or(0),
            })
            .collect();

        HeapSummary {
            version: header.map_or(Version::V102, |h| h.version),
            id_size,
            timestamp_ms: header.map_or(0, |h| h.timestamp_ms),
            file_bytes: outcome.bytes,
            complete: outcome.complete,
            truncated: outcome.truncated.clone(),
            error: outcome.error.as_ref().map(|e| e.to_string()),
            unknown_records: outcome.unknown_records,
            size_model: m,
            references,
            totals,
            histogram,
            largest_arrays,
            roots: self.roots.into_iter().map(|(kind, count)| RootCount { kind, count }).collect(),
            threads,
        }
    }
}

impl Visitor for SummaryBuilder {
    fn header(&mut self, h: &Header) {
        self.header = Some(*h);
        self.models = SizeModel::candidates(h.id_size);
    }

    fn utf8(&mut self, id: u64, bytes: &[u8]) {
        self.symbols.utf8(id, bytes);
    }

    fn load_class(&mut self, class_serial: u32, class_id: u64, stack_serial: u32, name_id: u64) {
        self.symbols.load_class(class_serial, class_id, stack_serial, name_id);
    }

    fn stack_frame(&mut self, frame: &StackFrame) {
        self.symbols.stack_frame(frame);
    }

    fn stack_trace(&mut self, serial: u32, thread_serial: u32, frames: IdSlice<'_>) {
        self.symbols.stack_trace(serial, thread_serial, frames);
    }

    fn gc_root(&mut self, root: &GcRoot) {
        *self.roots.entry(root.kind).or_default() += 1;
        match root.kind {
            RootKind::ThreadObject => self.thread_objects.push((root.thread_serial, root.object_id, root.extra)),
            RootKind::JavaFrame => *self.local_roots.entry(root.thread_serial).or_default() += 1,
            _ => {}
        }
        if matches!(root.kind, RootKind::JavaFrame | RootKind::JniLocal | RootKind::NativeStack | RootKind::ThreadBlock) {
            *self.stack_roots.entry(root.thread_serial).or_default() += 1;
        }
    }

    fn class_dump(&mut self, c: &ClassDump<'_>) {
        let mut shape = Shape { super_id: c.super_id, ..Shape::default() };
        for f in c.fields() {
            shape.fields.push(f.ty);
            match f.ty {
                BasicType::Object => shape.refs += 1,
                ty => shape.prim_bytes += ty.size(8),
            }
        }
        let fixed = [c.super_id, c.loader_id, c.signers_id, c.protection_domain_id];
        let mut non_null = fixed.iter().filter(|&&id| id != 0).count() as u64;
        for s in c.statics() {
            match s.ty {
                BasicType::Object => {
                    shape.static_refs += 1;
                    non_null += u64::from(s.value != 0);
                }
                ty => shape.static_prim_bytes += ty.size(8),
            }
        }
        self.class_refs.0 += 4 + shape.static_refs as u64;
        self.class_refs.1 += non_null;
        self.shapes.insert(c.class_id, shape);
    }

    #[inline]
    fn instance(&mut self, i: &Instance<'_>) {
        self.see(i.id);
        let id_size = self.header.map_or(8, |h| h.id_size);
        if !self.instances.contains_key(&i.class_id) {
            let offsets = self.ref_offsets(i.class_id, id_size);
            self.instances.insert(i.class_id, InstStats { ref_offsets: offsets, ..InstStats::default() });
        }
        let st = self.instances.get_mut(&i.class_id).expect("inserted above");
        st.count += 1;
        if let Some(offs) = &st.ref_offsets {
            let w = id_size as usize;
            for &o in offs.iter() {
                let o = o as usize;
                if let Some(bytes) = i.fields.get(o..o + w) {
                    st.non_null_refs += u64::from(bytes.iter().any(|&b| b != 0));
                }
            }
        }
    }

    fn obj_array_elements(&mut self, e: IdSlice<'_>) {
        self.array_elements.0 += e.len() as u64;
        self.array_elements.1 += e.iter().filter(|&id| id != 0).count() as u64;
    }

    fn obj_array_start(&mut self, a: &ObjArray) {
        self.see(a.id);
        let models = self.models;
        self.obj_arrays.entry(a.class_id).or_default().add(&models, a.len, BasicType::Object);
        Self::push_top(&mut self.top_obj, self.opts.top_arrays, (a.len, a.id, a.class_id));
    }

    fn prim_array(&mut self, a: &PrimArray) {
        self.see(a.id);
        let models = self.models;
        self.prim_arrays[a.elem as usize].add(&models, a.len, a.elem);
        let bytes = a.len as u64 * a.elem.size(8) as u64;
        Self::push_top(&mut self.top_prim, self.opts.top_arrays, (bytes, a.id, a.elem as u8, a.len));
    }
}

#[cfg(test)]
pub(crate) mod tests;
