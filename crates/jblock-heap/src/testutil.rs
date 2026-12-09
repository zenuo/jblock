//! Shared test helpers: committed HPROF fixtures (tests/fixtures/heap, feat-083).

use std::io::Read;
use std::path::PathBuf;

pub(crate) fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/heap").join(name)
}

/// Fixture bytes; `.gz` files are decompressed (all gzip members).
pub(crate) fn fixture(name: &str) -> Vec<u8> {
    let raw = std::fs::read(fixture_path(name)).unwrap_or_else(|e| panic!("{name}: {e}"));
    if !name.ends_with(".gz") {
        return raw;
    }
    let mut out = Vec::new();
    flate2::read::MultiGzDecoder::new(&raw[..]).read_to_end(&mut out).unwrap();
    out
}

/// Reference counts from scripts/hprof-ref.py (`<stem>.counts.json`).
pub(crate) fn reference_counts(stem: &str) -> serde_json::Value {
    let text = std::fs::read_to_string(fixture_path(&format!("{stem}.counts.json"))).unwrap();
    serde_json::from_str(&text).unwrap()
}
