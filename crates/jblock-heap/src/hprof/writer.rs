//! Test-only HPROF writer: synthetic dumps for edge cases the JVM fixtures do
//! not cover (4-byte ids, Android 1.0.3 records, deep graphs, bad input).

use super::{sub, tag, BasicType};

pub(crate) struct HprofWriter {
    pub id_size: u32,
    pub buf: Vec<u8>,
    /// Start of the open heap dump record (index of its tag byte).
    open: Option<usize>,
}

/// A field value for [`HprofWriter::instance`] / statics.
#[derive(Clone, Copy)]
pub(crate) enum Val {
    Obj(u64),
    Int(i32),
    Long(i64),
}

impl Val {
    fn ty(self) -> BasicType {
        match self {
            Val::Obj(_) => BasicType::Object,
            Val::Int(_) => BasicType::Int,
            Val::Long(_) => BasicType::Long,
        }
    }
}

impl HprofWriter {
    pub fn new(version: &str, id_size: u32) -> Self {
        let mut buf = Vec::new();
        buf.extend_from_slice(format!("JAVA PROFILE {version}").as_bytes());
        buf.push(0);
        buf.extend_from_slice(&id_size.to_be_bytes());
        buf.extend_from_slice(&1_733_700_000_000u64.to_be_bytes());
        Self { id_size, buf, open: None }
    }

    pub fn id(&mut self, id: u64) -> &mut Self {
        if self.id_size == 8 {
            self.buf.extend_from_slice(&id.to_be_bytes());
        } else {
            self.buf.extend_from_slice(&(id as u32).to_be_bytes());
        }
        self
    }

    pub fn u1(&mut self, v: u8) -> &mut Self {
        self.buf.push(v);
        self
    }

    pub fn u2(&mut self, v: u16) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    pub fn u4(&mut self, v: u32) -> &mut Self {
        self.buf.extend_from_slice(&v.to_be_bytes());
        self
    }

    fn val(&mut self, v: Val) -> &mut Self {
        match v {
            Val::Obj(id) => self.id(id),
            Val::Int(x) => self.u4(x as u32),
            Val::Long(x) => {
                self.buf.extend_from_slice(&x.to_be_bytes());
                self
            }
        }
    }

    /// Top-level record with a precomputed body.
    pub fn record(&mut self, t: u8, body: impl FnOnce(&mut Self)) -> &mut Self {
        assert!(self.open.is_none(), "close the heap dump first");
        let at = self.buf.len();
        self.u1(t).u4(0).u4(0);
        body(self);
        let len = (self.buf.len() - at - 9) as u32;
        self.buf[at + 5..at + 9].copy_from_slice(&len.to_be_bytes());
        self
    }

    pub fn utf8(&mut self, id: u64, s: &str) -> &mut Self {
        self.record(tag::UTF8, |w| {
            w.id(id);
            w.buf.extend_from_slice(s.as_bytes());
        })
    }

    pub fn load_class(&mut self, serial: u32, class_id: u64, name_id: u64) -> &mut Self {
        self.record(tag::LOAD_CLASS, |w| {
            w.u4(serial).id(class_id).u4(0).id(name_id);
        })
    }

    pub fn stack_frame(&mut self, frame_id: u64, method: u64, sig: u64, file: u64, class_serial: u32, line: i32) -> &mut Self {
        self.record(tag::STACK_FRAME, |w| {
            w.id(frame_id).id(method).id(sig).id(file).u4(class_serial).u4(line as u32);
        })
    }

    pub fn stack_trace(&mut self, serial: u32, thread_serial: u32, frames: &[u64]) -> &mut Self {
        self.record(tag::STACK_TRACE, |w| {
            w.u4(serial).u4(thread_serial).u4(frames.len() as u32);
            for &f in frames {
                w.id(f);
            }
        })
    }

    pub fn begin_heap(&mut self, record_tag: u8) -> &mut Self {
        assert!(self.open.is_none());
        self.open = Some(self.buf.len());
        self.u1(record_tag).u4(0).u4(0)
    }

    pub fn end_heap(&mut self) -> &mut Self {
        let at = self.open.take().expect("heap dump open");
        let len = (self.buf.len() - at - 9) as u32;
        self.buf[at + 5..at + 9].copy_from_slice(&len.to_be_bytes());
        self
    }

    pub fn heap_dump_end(&mut self) -> &mut Self {
        self.record(tag::HEAP_DUMP_END, |_| {})
    }

    pub fn root(&mut self, sub_tag: u8, id: u64) -> &mut Self {
        self.u1(sub_tag).id(id);
        match sub_tag {
            sub::ROOT_JNI_GLOBAL => {
                self.id(0xdead);
            }
            sub::ROOT_JNI_LOCAL | sub::ROOT_JAVA_FRAME | sub::ROOT_THREAD_OBJECT | sub::ROOT_JNI_MONITOR => {
                self.u4(1).u4(2);
            }
            sub::ROOT_NATIVE_STACK | sub::ROOT_THREAD_BLOCK => {
                self.u4(1);
            }
            _ => {}
        }
        self
    }

    /// `CLASS_DUMP` with instance fields `(name_id, type)` and statics.
    pub fn class_dump(&mut self, class_id: u64, super_id: u64, statics: &[(u64, Val)], fields: &[(u64, BasicType)]) -> &mut Self {
        let size: u32 = fields.iter().map(|f| f.1.size(self.id_size)).sum();
        self.u1(sub::CLASS_DUMP).id(class_id).u4(0).id(super_id);
        for _ in 0..5 {
            self.id(0);
        }
        self.u4(size).u2(0).u2(statics.len() as u16);
        for &(name, v) in statics {
            self.id(name).u1(v.ty() as u8).val(v);
        }
        self.u2(fields.len() as u16);
        for &(name, ty) in fields {
            self.id(name).u1(ty as u8);
        }
        self
    }

    pub fn instance(&mut self, id: u64, class_id: u64, values: &[Val]) -> &mut Self {
        let size: u32 = values.iter().map(|v| v.ty().size(self.id_size)).sum();
        self.u1(sub::INSTANCE_DUMP).id(id).u4(0).id(class_id).u4(size);
        for &v in values {
            self.val(v);
        }
        self
    }

    pub fn obj_array(&mut self, id: u64, class_id: u64, elems: &[u64]) -> &mut Self {
        self.u1(sub::OBJ_ARRAY_DUMP).id(id).u4(0).u4(elems.len() as u32).id(class_id);
        for &e in elems {
            self.id(e);
        }
        self
    }

    pub fn prim_array(&mut self, id: u64, ty: BasicType, len: u32) -> &mut Self {
        self.u1(sub::PRIM_ARRAY_DUMP).id(id).u4(0).u4(len).u1(ty as u8);
        let n = len as usize * ty.size(self.id_size) as usize;
        self.buf.extend((0..n).map(|i| i as u8));
        self
    }

    pub fn finish(&mut self) -> Vec<u8> {
        assert!(self.open.is_none());
        std::mem::take(&mut self.buf)
    }
}

/// Rewrite a 1.0.2 dump as 1.0.1: one `HEAP_DUMP` record holding the bodies of
/// all segments, no `HEAP_DUMP_END` (how old HotSpot / the hprof agent wrote it).
pub(crate) fn to_v101(data: &[u8]) -> Vec<u8> {
    let nul = data.iter().position(|&b| b == 0).unwrap();
    let mut out = b"JAVA PROFILE 1.0.1".to_vec();
    out.extend_from_slice(&data[nul..nul + 13]);
    let mut heap = Vec::new();
    let mut p = nul + 13;
    while p < data.len() {
        let t = data[p];
        let len = u32::from_be_bytes(data[p + 5..p + 9].try_into().unwrap()) as usize;
        let end = p + 9 + len;
        match t {
            tag::HEAP_DUMP_SEGMENT => heap.extend_from_slice(&data[p + 9..end]),
            tag::HEAP_DUMP_END => {}
            _ => out.extend_from_slice(&data[p..end]),
        }
        p = end;
    }
    out.push(tag::HEAP_DUMP);
    out.extend_from_slice(&0u32.to_be_bytes());
    out.extend_from_slice(&(heap.len() as u32).to_be_bytes());
    out.extend_from_slice(&heap);
    out
}
