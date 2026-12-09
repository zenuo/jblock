//! Object contents through random reads (feat-094, D01 / U1): instance
//! fields, primitive array data, `String` values, thread names and the name
//! of the reference between two objects (for paths to GC roots).
//!
//! Records are re-read from the dump at the offsets the index keeps, so the
//! index never stores field data (D20).

use std::io;

use crate::hprof::{read_id, read_u32, BasicType, RootKind};
use crate::idmap::ObjIdx;
use crate::index::{HeapIndex, ObjKind};
use crate::source::ReadAt;

/// One field value: object id for references, else the zero-extended raw bits.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FieldValue {
    pub name: String,
    pub ty: BasicType,
    pub value: u64,
}

fn invalid(what: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, what.to_string())
}

/// All instance fields, this class first then its supers (dump order).
pub fn instance_fields<R: ReadAt + ?Sized>(ix: &HeapIndex, src: &mut R, i: ObjIdx) -> io::Result<Vec<FieldValue>> {
    if ix.kind(i) != ObjKind::Instance {
        return Err(invalid("not an instance"));
    }
    let id = ix.id_size as usize;
    let off = ix.offset(i);
    let mut head = vec![0u8; 2 * id + 9];
    src.read_exact_at(off, &mut head)?;
    let class_id = read_id(&head[5 + id..], ix.id_size);
    let nbytes = read_u32(&head[5 + 2 * id..]) as usize;
    let mut data = vec![0u8; nbytes];
    src.read_exact_at(off + head.len() as u64, &mut data)?;
    let mut out = Vec::new();
    let (mut at, mut c) = (0usize, class_id);
    for _ in 0..1024 {
        let Some(layout) = ix.layouts.get(&c) else { break };
        for f in &layout.fields {
            let size = f.ty.size(ix.id_size) as usize;
            let Some(bytes) = data.get(at..at + size) else { return Ok(out) };
            let value = if f.ty == BasicType::Object { read_id(bytes, ix.id_size) } else { crate::hprof::read_uint(bytes) };
            out.push(FieldValue { name: ix.symbols.text(f.name_id).unwrap_or("?").to_string(), ty: f.ty, value });
            at += size;
        }
        if layout.super_id == 0 {
            break;
        }
        c = layout.super_id;
    }
    Ok(out)
}

/// Element type, length and up to `max_elems` elements of a primitive array.
pub fn prim_array_data<R: ReadAt + ?Sized>(
    ix: &HeapIndex,
    src: &mut R,
    i: ObjIdx,
    max_elems: u32,
) -> io::Result<(BasicType, u32, Vec<u8>)> {
    if ix.kind(i) != ObjKind::PrimitiveArray {
        return Err(invalid("not a primitive array"));
    }
    let id = ix.id_size as usize;
    let off = ix.offset(i);
    let mut head = vec![0u8; id + 10];
    src.read_exact_at(off, &mut head)?;
    let len = read_u32(&head[5 + id..]);
    let ty = BasicType::from_u8(head[9 + id]).ok_or_else(|| invalid("bad element type"))?;
    let n = len.min(max_elems) as usize * ty.size(ix.id_size) as usize;
    let mut data = vec![0u8; n];
    src.read_exact_at(off + head.len() as u64, &mut data)?;
    Ok((ty, len, data))
}

/// Elements of an object array (ids), at most `max_elems`.
pub fn obj_array_elements<R: ReadAt + ?Sized>(ix: &HeapIndex, src: &mut R, i: ObjIdx, max_elems: u32) -> io::Result<Vec<u64>> {
    if ix.kind(i) != ObjKind::ObjectArray {
        return Err(invalid("not an object array"));
    }
    let id = ix.id_size as usize;
    let off = ix.offset(i);
    let mut head = vec![0u8; 2 * id + 9];
    src.read_exact_at(off, &mut head)?;
    let len = read_u32(&head[5 + id..]).min(max_elems) as usize;
    let mut data = vec![0u8; len * id];
    src.read_exact_at(off + head.len() as u64, &mut data)?;
    Ok(data.chunks_exact(id).map(|c| read_id(c, ix.id_size)).collect())
}

fn field<'a>(fields: &'a [FieldValue], name: &str) -> Option<&'a FieldValue> {
    fields.iter().find(|f| f.name == name)
}

/// Text of a `java.lang.String` (JDK 9+ compact strings or JDK 8 `char[]`),
/// cut to `max_chars` characters.
pub fn string_value<R: ReadAt + ?Sized>(ix: &HeapIndex, src: &mut R, i: ObjIdx, max_chars: u32) -> Option<String> {
    if ix.kind(i) != ObjKind::Instance || ix.class_name(i) != "java.lang.String" {
        return None;
    }
    let fields = instance_fields(ix, src, i).ok()?;
    let value = ix.ids.index_of(field(&fields, "value")?.value)?;
    let (ty, _, data) = prim_array_data(ix, src, value, max_chars.saturating_mul(2)).ok()?;
    // JDK 9+: byte[] + coder (0 = Latin-1, 1 = UTF-16 big-endian on the dump's terms).
    let coder = field(&fields, "coder").map_or(0, |f| f.value);
    let text: String = match (ty, coder) {
        (BasicType::Byte, 0) => data.iter().map(|&b| b as char).collect(),
        (BasicType::Byte, _) => {
            // UTF-16 in the VM's byte order; HotSpot dumps the array bytes as-is (little-endian on x86).
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            String::from_utf16_lossy(&units)
        }
        (BasicType::Char, _) => {
            // JDK 8: char[] elements are written big-endian; offset / count fields
            // exist only on JDK 6 and are honoured when present.
            let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
            let start = field(&fields, "offset").map_or(0, |f| f.value as usize).min(units.len());
            let count = field(&fields, "count").map_or(units.len() - start, |f| f.value as usize);
            String::from_utf16_lossy(&units[start..(start + count).min(units.len())])
        }
        _ => return None,
    };
    Some(text.chars().take(max_chars as usize).collect())
}

/// `Thread.name` of a thread object.
pub fn thread_name<R: ReadAt + ?Sized>(ix: &HeapIndex, src: &mut R, thread: ObjIdx) -> Option<String> {
    let fields = instance_fields(ix, src, thread).ok()?;
    let name = ix.ids.index_of(field(&fields, "name")?.value)?;
    string_value(ix, src, name, 256)
}

/// How `from` refers to `to`: a field name, `[index]`, `static NAME`,
/// `<class>`, `<super>`, `<classloader>`. `None` if no reference is found
/// (or the source cannot be read).
pub fn reference_name<R: ReadAt + ?Sized>(ix: &HeapIndex, src: &mut R, from: ObjIdx, to: ObjIdx) -> Option<String> {
    let to_id = ix.ids.id_of(to);
    match ix.kind(from) {
        ObjKind::Instance => {
            let fields = instance_fields(ix, src, from).ok()?;
            if let Some(f) = fields.iter().find(|f| f.ty == BasicType::Object && f.value == to_id) {
                return Some(f.name.clone());
            }
            if ix.class_of(from) == Some(to) {
                return Some("<class>".to_string());
            }
            // Stack locals attached to their thread object (index.rs).
            ix.is_thread_local(to).map(|k| {
                match k {
                    RootKind::JavaFrame => "<java local>",
                    RootKind::JniLocal => "<jni local>",
                    RootKind::NativeStack => "<native stack>",
                    _ => "<thread block>",
                }
                .to_string()
            })
        }
        ObjKind::ObjectArray => {
            let elems = obj_array_elements(ix, src, from, 1 << 22).ok()?;
            if let Some(k) = elems.iter().position(|&e| e == to_id) {
                return Some(format!("[{k}]"));
            }
            (ix.class_of(from) == Some(to)).then(|| "<class>".to_string())
        }
        ObjKind::Class => {
            let layout = ix.layouts.get(&ix.ids.id_of(from))?;
            if let Some(s) = layout.statics.iter().find(|s| s.ty == BasicType::Object && s.value == to_id) {
                return Some(format!("static {}", ix.symbols.text(s.name_id).unwrap_or("?")));
            }
            if layout.super_id == to_id {
                return Some("<super>".to_string());
            }
            (layout.loader_id == to_id).then(|| "<classloader>".to_string())
        }
        ObjKind::PrimitiveArray => (ix.class_of(from).is_none() && ix.outbound(from).contains(&to)).then(|| "<class>".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::index::tests::index_of_bytes;
    use crate::index::IndexOptions;
    use crate::testutil::fixture;

    fn instances(ix: &HeapIndex, name: &str) -> Vec<ObjIdx> {
        (0..ix.len()).filter(|&i| ix.kind(i) == ObjKind::Instance && ix.class_name(i) == name).collect()
    }

    #[test]
    fn inspect_fields_strings_and_thread_names() {
        for dump in ["jdk21-live.hprof.gz", "jdk8-live.hprof.gz"] {
            let data = fixture(dump);
            let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
            let mut src: &[u8] = &data;
            // Fields of a list node: `value` (int) and `next` (reference). Dump order
            // differs by JDK (JDK 8 writes them in reverse declaration order).
            let node = instances(&ix, "HeapWorkload$Node")[0];
            let fields = instance_fields(&ix, &mut src, node).unwrap();
            let mut names: Vec<_> = fields.iter().map(|f| (f.name.as_str(), f.ty as u8)).collect();
            names.sort();
            assert_eq!(names, [("next", BasicType::Object as u8), ("value", BasicType::Int as u8)], "{dump}");
            // The 500 duplicate strings decode (compact Latin-1 on 21, char[] on 8).
            let dup = instances(&ix, "java.lang.String")
                .into_iter()
                .filter_map(|s| string_value(&ix, &mut src, s, 100))
                .filter(|v| v == "duplicate-string-content-for-jblock")
                .count();
            assert!(dup >= 500, "{dump}: {dup}");
            // Thread names of the workload threads.
            let mut names: Vec<String> = ix
                .roots()
                .iter()
                .filter(|(_, k)| *k == crate::hprof::RootKind::ThreadObject)
                .filter_map(|&(t, _)| thread_name(&ix, &mut src, t))
                .collect();
            names.sort();
            for w in ["jblock-worker-0", "jblock-worker-3", "main"] {
                assert!(names.iter().any(|n| n == w), "{dump}: {names:?}");
            }
        }
    }

    #[test]
    fn inspect_reference_names() {
        let data = fixture("jdk21-live.hprof.gz");
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        let mut src: &[u8] = &data;
        let nodes = instances(&ix, "HeapWorkload$Node");
        // Some node's `next` is another node.
        let (a, b) = nodes
            .iter()
            .find_map(|&n| ix.outbound(n).iter().find(|&&t| nodes.contains(&t)).map(|&t| (n, t)))
            .unwrap();
        assert_eq!(reference_name(&ix, &mut src, a, b).as_deref(), Some("next"));
        assert_eq!(reference_name(&ix, &mut src, a, ix.class_of(a).unwrap()).as_deref(), Some("<class>"));
        // The HeapWorkload class holds the list head in `static listHead`.
        let class = (0..ix.len()).find(|&i| ix.kind(i) == ObjKind::Class && ix.class_object_name(i) == "HeapWorkload").unwrap();
        let head = ix.outbound(class).iter().copied().find(|t| nodes.contains(t)).unwrap();
        assert_eq!(reference_name(&ix, &mut src, class, head).as_deref(), Some("static listHead"));
        // Arrays name the slot.
        let arr = (0..ix.len()).find(|&i| ix.kind(i) == ObjKind::ObjectArray && ix.outbound(i).len() > 3).unwrap();
        let target = ix.outbound(arr)[2];
        assert!(reference_name(&ix, &mut src, arr, target).unwrap().starts_with('['));
    }
}
