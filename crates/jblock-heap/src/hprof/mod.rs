//! HPROF binary format: record model and the push scanner (feat-086).
//!
//! Format reference: the HotSpot `heapDumper.cpp` header comment
//! (`JAVA PROFILE 1.0.1` / `1.0.2`), plus the Android `1.0.3` additions.
//! All multi-byte values are big-endian; object ids are 4 or 8 bytes
//! (`Header::id_size`) and are always widened to `u64` here.

mod scanner;
#[cfg(test)]
pub(crate) mod writer;

#[cfg(test)]
mod tests;

#[cfg(not(target_family = "wasm"))]
pub use scanner::scan_read;
pub use scanner::{ScanError, ScanOutcome, Scanner, Truncation};

/// Top-level record tags.
pub mod tag {
    pub const UTF8: u8 = 0x01;
    pub const LOAD_CLASS: u8 = 0x02;
    pub const UNLOAD_CLASS: u8 = 0x03;
    pub const STACK_FRAME: u8 = 0x04;
    pub const STACK_TRACE: u8 = 0x05;
    pub const HEAP_DUMP: u8 = 0x0C;
    pub const HEAP_DUMP_SEGMENT: u8 = 0x1C;
    pub const HEAP_DUMP_END: u8 = 0x2C;
}

/// Heap dump sub-record tags (inside `HEAP_DUMP` / `HEAP_DUMP_SEGMENT`).
pub mod sub {
    pub const ROOT_UNKNOWN: u8 = 0xFF;
    pub const ROOT_JNI_GLOBAL: u8 = 0x01;
    pub const ROOT_JNI_LOCAL: u8 = 0x02;
    pub const ROOT_JAVA_FRAME: u8 = 0x03;
    pub const ROOT_NATIVE_STACK: u8 = 0x04;
    pub const ROOT_STICKY_CLASS: u8 = 0x05;
    pub const ROOT_THREAD_BLOCK: u8 = 0x06;
    pub const ROOT_MONITOR_USED: u8 = 0x07;
    pub const ROOT_THREAD_OBJECT: u8 = 0x08;
    pub const CLASS_DUMP: u8 = 0x20;
    pub const INSTANCE_DUMP: u8 = 0x21;
    pub const OBJ_ARRAY_DUMP: u8 = 0x22;
    pub const PRIM_ARRAY_DUMP: u8 = 0x23;
    // Android (JAVA PROFILE 1.0.3) additions.
    pub const ROOT_INTERNED_STRING: u8 = 0x89;
    pub const ROOT_FINALIZING: u8 = 0x8A;
    pub const ROOT_DEBUGGER: u8 = 0x8B;
    pub const ROOT_REFERENCE_CLEANUP: u8 = 0x8C;
    pub const ROOT_VM_INTERNAL: u8 = 0x8D;
    pub const ROOT_JNI_MONITOR: u8 = 0x8E;
    pub const ROOT_UNREACHABLE: u8 = 0x90;
    pub const PRIM_ARRAY_NODATA: u8 = 0xC3;
    pub const HEAP_DUMP_INFO: u8 = 0xFE;
}

/// `JAVA PROFILE 1.0.x` variant from the file header.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum Version {
    /// One `HEAP_DUMP` record (old HotSpot / hprof agent).
    V101,
    /// `HEAP_DUMP_SEGMENT` records + `HEAP_DUMP_END` (all modern HotSpot).
    V102,
    /// Android: extra roots, `HEAP_DUMP_INFO`, `PRIMITIVE_ARRAY_NODATA`.
    V103,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    pub version: Version,
    /// 4 or 8.
    pub id_size: u32,
    /// Dump time, milliseconds since the epoch.
    pub timestamp_ms: u64,
    /// Bytes taken by the header (offset of the first record).
    pub len: u32,
}

/// HPROF basic types (field and array element types).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
#[repr(u8)]
pub enum BasicType {
    Object = 2,
    Boolean = 4,
    Char = 5,
    Float = 6,
    Double = 7,
    Byte = 8,
    Short = 9,
    Int = 10,
    Long = 11,
}

impl BasicType {
    pub fn from_u8(b: u8) -> Option<Self> {
        Some(match b {
            2 => Self::Object,
            4 => Self::Boolean,
            5 => Self::Char,
            6 => Self::Float,
            7 => Self::Double,
            8 => Self::Byte,
            9 => Self::Short,
            10 => Self::Int,
            11 => Self::Long,
            _ => return None,
        })
    }

    /// Size in the dump (object references are `id_size` bytes).
    pub fn size(self, id_size: u32) -> u32 {
        match self {
            Self::Object => id_size,
            Self::Boolean | Self::Byte => 1,
            Self::Char | Self::Short => 2,
            Self::Float | Self::Int => 4,
            Self::Double | Self::Long => 8,
        }
    }

    /// Java array type descriptor, e.g. `[B` for `byte[]`.
    pub fn array_descriptor(self) -> &'static str {
        match self {
            Self::Object => "[Ljava/lang/Object;",
            Self::Boolean => "[Z",
            Self::Char => "[C",
            Self::Float => "[F",
            Self::Double => "[D",
            Self::Byte => "[B",
            Self::Short => "[S",
            Self::Int => "[I",
            Self::Long => "[J",
        }
    }

    /// Java source name, e.g. `byte[]`.
    pub fn array_name(self) -> &'static str {
        match self {
            Self::Object => "java.lang.Object[]",
            Self::Boolean => "boolean[]",
            Self::Char => "char[]",
            Self::Float => "float[]",
            Self::Double => "double[]",
            Self::Byte => "byte[]",
            Self::Short => "short[]",
            Self::Int => "int[]",
            Self::Long => "long[]",
        }
    }

    pub const PRIMITIVES: [BasicType; 8] = [
        Self::Boolean,
        Self::Char,
        Self::Float,
        Self::Double,
        Self::Byte,
        Self::Short,
        Self::Int,
        Self::Long,
    ];
}

/// GC root kinds (HotSpot + Android).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, serde::Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum RootKind {
    Unknown,
    JniGlobal,
    JniLocal,
    JavaFrame,
    NativeStack,
    StickyClass,
    ThreadBlock,
    MonitorUsed,
    ThreadObject,
    InternedString,
    Finalizing,
    Debugger,
    ReferenceCleanup,
    VmInternal,
    JniMonitor,
    Unreachable,
}

/// One GC root sub-record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GcRoot {
    pub kind: RootKind,
    pub object_id: u64,
    /// Thread serial for thread-related roots, else 0.
    pub thread_serial: u32,
    /// Frame number (JNI local / Java frame), stack depth (JNI monitor), stack
    /// trace serial (thread object), else 0.
    pub extra: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StackFrame {
    pub frame_id: u64,
    pub method_name_id: u64,
    pub method_signature_id: u64,
    pub source_file_id: u64,
    pub class_serial: u32,
    /// > 0 line number; 0 no info; -1 unknown; -2 compiled; -3 native.
    pub line: i32,
}

/// A run of object ids as stored in the dump (`id_size` bytes each).
#[derive(Debug, Clone, Copy)]
pub struct IdSlice<'a> {
    raw: &'a [u8],
    id_size: u32,
}

impl<'a> IdSlice<'a> {
    pub(crate) fn new(raw: &'a [u8], id_size: u32) -> Self {
        debug_assert_eq!(raw.len() % id_size as usize, 0);
        Self { raw, id_size }
    }

    pub fn len(&self) -> usize {
        self.raw.len() / self.id_size as usize
    }

    pub fn is_empty(&self) -> bool {
        self.raw.is_empty()
    }

    pub fn iter(&self) -> impl Iterator<Item = u64> + 'a {
        let id_size = self.id_size;
        self.raw
            .chunks_exact(id_size as usize)
            .map(move |c| read_id(c, id_size))
    }
}

/// `CLASS_DUMP`; statics and instance field descriptors stay in dump encoding.
#[derive(Debug, Clone, Copy)]
pub struct ClassDump<'a> {
    pub class_id: u64,
    pub stack_serial: u32,
    pub super_id: u64,
    pub loader_id: u64,
    pub signers_id: u64,
    pub protection_domain_id: u64,
    /// Instance size as written by the dumper (field bytes, refs = id_size).
    pub instance_size: u32,
    pub offset: u64,
    pub(crate) statics_raw: &'a [u8],
    pub(crate) static_count: u16,
    pub(crate) fields_raw: &'a [u8],
    pub(crate) field_count: u16,
    pub(crate) id_size: u32,
}

/// One static field with its value (object values as ids, others as raw bits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StaticField {
    pub name_id: u64,
    pub ty: BasicType,
    /// Object id for `Object`, else the zero-extended big-endian value bits.
    pub value: u64,
}

/// One instance field descriptor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldDesc {
    pub name_id: u64,
    pub ty: BasicType,
}

impl<'a> ClassDump<'a> {
    pub fn statics(&self) -> impl Iterator<Item = StaticField> + 'a {
        let (mut raw, id_size) = (self.statics_raw, self.id_size);
        (0..self.static_count).map(move |_| {
            let name_id = read_id(raw, id_size);
            let ty = BasicType::from_u8(raw[id_size as usize]).expect("validated by scanner");
            let at = id_size as usize + 1;
            let size = ty.size(id_size) as usize;
            let value = read_uint(&raw[at..at + size]);
            raw = &raw[at + size..];
            StaticField { name_id, ty, value }
        })
    }

    pub fn static_count(&self) -> u16 {
        self.static_count
    }

    /// Declared instance fields of this class only (not superclasses), in dump order.
    pub fn fields(&self) -> impl Iterator<Item = FieldDesc> + 'a {
        let id_size = self.id_size;
        self.fields_raw
            .chunks_exact(id_size as usize + 1)
            .map(move |c| FieldDesc {
                name_id: read_id(c, id_size),
                ty: BasicType::from_u8(c[id_size as usize]).expect("validated by scanner"),
            })
    }

    pub fn field_count(&self) -> u16 {
        self.field_count
    }
}

/// `INSTANCE_DUMP`: field values in dump order (this class first, then supers).
#[derive(Debug, Clone, Copy)]
pub struct Instance<'a> {
    pub id: u64,
    pub stack_serial: u32,
    pub class_id: u64,
    /// File offset of the sub-record tag byte.
    pub offset: u64,
    pub fields: &'a [u8],
}

/// Header of `OBJ_ARRAY_DUMP`; elements follow via [`Visitor::obj_array_elements`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ObjArray {
    pub id: u64,
    pub stack_serial: u32,
    pub len: u32,
    pub class_id: u64,
    pub offset: u64,
}

/// `PRIM_ARRAY_DUMP` (contents skipped, D20) or Android `PRIMITIVE_ARRAY_NODATA`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimArray {
    pub id: u64,
    pub stack_serial: u32,
    pub len: u32,
    pub elem: BasicType,
    pub offset: u64,
    /// File offset of the first element; `None` for `PRIMITIVE_ARRAY_NODATA`.
    pub data_offset: Option<u64>,
}

/// Receives scanner events. Every method defaults to a no-op so visitors only
/// implement what they need; the scanner is generic over `V`, so unused
/// callbacks compile away.
#[allow(unused_variables)]
pub trait Visitor {
    fn header(&mut self, header: &Header) {}
    fn utf8(&mut self, id: u64, bytes: &[u8]) {}
    fn load_class(&mut self, class_serial: u32, class_id: u64, stack_serial: u32, name_id: u64) {}
    fn unload_class(&mut self, class_serial: u32) {}
    fn stack_frame(&mut self, frame: &StackFrame) {}
    fn stack_trace(&mut self, serial: u32, thread_serial: u32, frames: IdSlice<'_>) {}
    /// A `HEAP_DUMP` / `HEAP_DUMP_SEGMENT` record starts (`len` = body bytes).
    fn heap_dump_start(&mut self, offset: u64, len: u64) {}
    fn heap_dump_end(&mut self, offset: u64) {}
    fn gc_root(&mut self, root: &GcRoot) {}
    fn class_dump(&mut self, class: &ClassDump<'_>) {}
    fn instance(&mut self, instance: &Instance<'_>) {}
    fn obj_array_start(&mut self, array: &ObjArray) {}
    /// Elements of the current object array, possibly split over several calls.
    fn obj_array_elements(&mut self, elements: IdSlice<'_>) {}
    fn obj_array_end(&mut self) {}
    fn prim_array(&mut self, array: &PrimArray) {}
    /// Android `HEAP_DUMP_INFO`: following objects belong to heap `heap_id`.
    fn heap_dump_info(&mut self, heap_id: u32, name_id: u64) {}
}

/// Fan out to two visitors (nest tuples for more).
impl<A: Visitor, B: Visitor> Visitor for (A, B) {
    fn header(&mut self, h: &Header) {
        self.0.header(h);
        self.1.header(h);
    }
    fn utf8(&mut self, id: u64, bytes: &[u8]) {
        self.0.utf8(id, bytes);
        self.1.utf8(id, bytes);
    }
    fn load_class(&mut self, a: u32, b: u64, c: u32, d: u64) {
        self.0.load_class(a, b, c, d);
        self.1.load_class(a, b, c, d);
    }
    fn unload_class(&mut self, s: u32) {
        self.0.unload_class(s);
        self.1.unload_class(s);
    }
    fn stack_frame(&mut self, f: &StackFrame) {
        self.0.stack_frame(f);
        self.1.stack_frame(f);
    }
    fn stack_trace(&mut self, s: u32, t: u32, f: IdSlice<'_>) {
        self.0.stack_trace(s, t, f);
        self.1.stack_trace(s, t, f);
    }
    fn heap_dump_start(&mut self, o: u64, l: u64) {
        self.0.heap_dump_start(o, l);
        self.1.heap_dump_start(o, l);
    }
    fn heap_dump_end(&mut self, o: u64) {
        self.0.heap_dump_end(o);
        self.1.heap_dump_end(o);
    }
    fn gc_root(&mut self, r: &GcRoot) {
        self.0.gc_root(r);
        self.1.gc_root(r);
    }
    fn class_dump(&mut self, c: &ClassDump<'_>) {
        self.0.class_dump(c);
        self.1.class_dump(c);
    }
    fn instance(&mut self, i: &Instance<'_>) {
        self.0.instance(i);
        self.1.instance(i);
    }
    fn obj_array_start(&mut self, a: &ObjArray) {
        self.0.obj_array_start(a);
        self.1.obj_array_start(a);
    }
    fn obj_array_elements(&mut self, e: IdSlice<'_>) {
        self.0.obj_array_elements(e);
        self.1.obj_array_elements(e);
    }
    fn obj_array_end(&mut self) {
        self.0.obj_array_end();
        self.1.obj_array_end();
    }
    fn prim_array(&mut self, a: &PrimArray) {
        self.0.prim_array(a);
        self.1.prim_array(a);
    }
    fn heap_dump_info(&mut self, h: u32, n: u64) {
        self.0.heap_dump_info(h, n);
        self.1.heap_dump_info(h, n);
    }
}

#[inline(always)]
pub(crate) fn read_u16(b: &[u8]) -> u16 {
    u16::from_be_bytes([b[0], b[1]])
}

#[inline(always)]
pub(crate) fn read_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

#[inline(always)]
pub(crate) fn read_u64(b: &[u8]) -> u64 {
    u64::from_be_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]])
}

#[inline(always)]
pub(crate) fn read_id(b: &[u8], id_size: u32) -> u64 {
    if id_size == 8 {
        read_u64(b)
    } else {
        read_u32(b) as u64
    }
}

/// Zero-extended big-endian unsigned value of 1–8 bytes.
pub(crate) fn read_uint(b: &[u8]) -> u64 {
    b.iter().fold(0u64, |acc, &x| (acc << 8) | x as u64)
}
