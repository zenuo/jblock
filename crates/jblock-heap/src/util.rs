//! Small shared helpers.

use std::collections::HashMap;
use std::hash::{BuildHasherDefault, Hasher};

/// Multiplicative hasher for integer keys (object / class ids). The default
/// SipHash costs ~3x more per lookup in the per-object hot paths.
#[derive(Default, Clone, Copy)]
pub struct IdHasher(u64);

impl Hasher for IdHasher {
    #[inline]
    fn finish(&self) -> u64 {
        self.0
    }

    #[inline]
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.write_u64(b as u64);
        }
    }

    #[inline]
    fn write_u64(&mut self, n: u64) {
        self.0 = (self.0.rotate_left(5) ^ n).wrapping_mul(0x517c_c1b7_2722_0a95);
    }

    #[inline]
    fn write_u32(&mut self, n: u32) {
        self.write_u64(n as u64);
    }
}

/// Hash map keyed by object / class id.
pub type FastMap<V> = HashMap<u64, V, BuildHasherDefault<IdHasher>>;
/// Hash map keyed by an HPROF serial number.
pub type SerialMap<V> = HashMap<u32, V, BuildHasherDefault<IdHasher>>;

/// HPROF class name (`java/lang/String`, `[[I`, `[Ljava/lang/Object;`) to the
/// Java source form (`java.lang.String`, `int[][]`, `java.lang.Object[]`).
pub fn java_class_name(raw: &str) -> String {
    let dims = raw.bytes().take_while(|&b| b == b'[').count();
    if dims == 0 {
        return raw.replace('/', ".");
    }
    let elem = &raw[dims..];
    let base = match elem {
        "Z" => "boolean".to_string(),
        "C" => "char".to_string(),
        "F" => "float".to_string(),
        "D" => "double".to_string(),
        "B" => "byte".to_string(),
        "S" => "short".to_string(),
        "I" => "int".to_string(),
        "J" => "long".to_string(),
        _ => elem.strip_prefix('L').and_then(|e| e.strip_suffix(';')).unwrap_or(elem).replace('/', "."),
    };
    format!("{base}{}", "[]".repeat(dims))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn java_class_names_from_hprof_form() {
        assert_eq!(java_class_name("java/lang/String"), "java.lang.String");
        assert_eq!(java_class_name("[J"), "long[]");
        assert_eq!(java_class_name("[[I"), "int[][]");
        assert_eq!(java_class_name("[Ljava/lang/Object;"), "java.lang.Object[]");
        assert_eq!(java_class_name("[[Ljava/util/Map$Entry;"), "java.util.Map$Entry[][]");
        assert_eq!(java_class_name("HeapWorkload$$Lambda+0x1"), "HeapWorkload$$Lambda+0x1");
    }
}
