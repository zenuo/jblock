//! Names from the top-level records: UTF8 strings, class names, stack frames
//! and traces. Shared by the summary pass and the later object index.

use crate::hprof::{IdSlice, StackFrame, Visitor};
use crate::util::{java_class_name, FastMap, SerialMap};

/// All UTF8 records in one arena (field / method / class names, signatures).
#[derive(Default)]
pub struct Symbols {
    arena: Vec<u8>,
    utf8: FastMap<(u32, u32)>,
    /// class object id → UTF8 id of its name (LOAD CLASS).
    class_name_ids: FastMap<u64>,
    /// class serial → class object id.
    class_by_serial: SerialMap<u64>,
    frames: FastMap<StackFrame>,
    /// stack trace serial → (thread serial, frame ids).
    traces: SerialMap<(u32, Vec<u64>)>,
}

/// One resolved stack frame.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct FrameInfo {
    pub class_name: String,
    pub method: String,
    pub signature: String,
    pub source_file: Option<String>,
    /// > 0 line number; 0 no info; -1 unknown; -2 compiled; -3 native.
    pub line: i32,
}

impl Symbols {
    pub fn text(&self, id: u64) -> Option<&str> {
        let &(start, len) = self.utf8.get(&id)?;
        std::str::from_utf8(&self.arena[start as usize..(start + len) as usize]).ok()
    }

    /// HPROF-form class name (`java/lang/String`), if the class was loaded.
    pub fn raw_class_name(&self, class_id: u64) -> Option<&str> {
        self.text(*self.class_name_ids.get(&class_id)?)
    }

    /// Java-form class name, or `0x…` for classes without a LOAD CLASS record.
    pub fn class_name(&self, class_id: u64) -> String {
        match self.raw_class_name(class_id) {
            Some(raw) => java_class_name(raw),
            None => format!("0x{class_id:x}"),
        }
    }

    /// Class id for an HPROF-form name such as `java/lang/Class`.
    pub fn class_id_by_raw_name(&self, raw: &str) -> Option<u64> {
        self.class_name_ids.iter().find(|(_, &n)| self.text(n) == Some(raw)).map(|(&c, _)| c)
    }

    pub fn trace(&self, serial: u32) -> Option<&(u32, Vec<u64>)> {
        self.traces.get(&serial)
    }

    pub fn frame(&self, frame_id: u64) -> Option<FrameInfo> {
        let f = self.frames.get(&frame_id)?;
        let text = |id: u64| self.text(id).unwrap_or("").to_string();
        Some(FrameInfo {
            class_name: self.class_by_serial.get(&f.class_serial).map_or_else(String::new, |&c| self.class_name(c)),
            method: text(f.method_name_id),
            signature: text(f.method_signature_id),
            source_file: self.text(f.source_file_id).map(str::to_string),
            line: f.line,
        })
    }

    pub fn class_count(&self) -> usize {
        self.class_name_ids.len()
    }
}

impl Visitor for Symbols {
    fn utf8(&mut self, id: u64, bytes: &[u8]) {
        let start = self.arena.len() as u32;
        self.arena.extend_from_slice(bytes);
        self.utf8.insert(id, (start, bytes.len() as u32));
    }

    fn load_class(&mut self, class_serial: u32, class_id: u64, _stack_serial: u32, name_id: u64) {
        self.class_name_ids.insert(class_id, name_id);
        self.class_by_serial.insert(class_serial, class_id);
    }

    fn stack_frame(&mut self, frame: &StackFrame) {
        self.frames.insert(frame.frame_id, *frame);
    }

    fn stack_trace(&mut self, serial: u32, thread_serial: u32, frames: IdSlice<'_>) {
        self.traces.insert(serial, (thread_serial, frames.iter().collect()));
    }
}
