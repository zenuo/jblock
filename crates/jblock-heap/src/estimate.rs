//! Memory estimate for the object index and dominator tree (feat-093, D21).
//!
//! Computed from the streaming summary (object counts, reference counts and
//! the id span), before anything big is allocated, so the page can decide
//! whether the analysis fits (wasm32 / wasm64 budgets) instead of running out
//! of memory half-way (Firefox kills the worker rather than failing the
//! allocation, S1). Coefficients are the column widths of `index.rs` /
//! `dominator.rs`; §5.3 of the design doc compares them with measurements.

use crate::summary::HeapSummary;

/// Per-object bytes of the index columns besides ids and references:
/// kind 1 + class 4 + offset 5 + shallow 4 + CSR offset 4, plus ~0.5 for the
/// id bucket table.
const INDEX_COLUMNS: f64 = 18.5;
/// Pass 1: 22 B/object of raw rows, a 4 B permutation, the sorted 8 B ids and
/// the 4 B id-map keys built from them (measured 38.4 on the 49 M corpus).
const COLLECT_PEAK: f64 = 38.5;
/// Dominator temporaries on top of the index at the semidominator step
/// (vertex, parent, predecessor offsets, semi, label, ancestor).
const DOMINATOR_TEMPS: f64 = 24.0;
/// Allocator overhead / fragmentation on top of the column sizes.
const MARGIN: f64 = 1.05;
/// What the dominator result keeps (idom, retained, children CSR, root paths).
const DOMINATOR_RESULT: f64 = 20.0;

/// wasm32: a 4 GiB address space of which ~3.75 GiB was reachable in S1;
/// keep headroom for fragmentation, scanner buffers and the summary.
pub const WASM32_BUDGET: u64 = 3 << 30;
/// wasm64: 16 GiB API cap, but Firefox kills workers near it (S1).
pub const WASM64_BUDGET: u64 = 12 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub struct MemoryEstimate {
    pub objects: u64,
    pub references: u64,
    /// Index after it is built.
    pub index_bytes: u64,
    /// Largest allocation total while building the index.
    pub index_peak_bytes: u64,
    /// Largest allocation total while computing dominators (index included).
    pub dominator_peak_bytes: u64,
    /// Index + dominator result, kept for browsing.
    pub resident_bytes: u64,
    /// max(index_peak_bytes, dominator_peak_bytes)
    pub peak_bytes: u64,
}

impl MemoryEstimate {
    pub fn fits(&self, budget: u64) -> bool {
        self.peak_bytes <= budget
    }
}

pub fn estimate(summary: &HeapSummary) -> MemoryEstimate {
    let n = summary.totals.objects as f64;
    let e = summary.references.estimated as f64;
    let bound = summary.references.bound as f64;
    // Compact 4-byte id keys need aligned ids spanning < 32 GiB, which is
    // exactly when compressed oops are inferred.
    let id_bytes = if summary.id_size == 8 && !summary.size_model.compressed_oops { 8.0 } else { 4.0 };
    let index = n * (id_bytes + INDEX_COLUMNS) + 4.0 * e;
    // Pass 2 links into a CSR presized to the reference bound.
    let link_peak = n * (id_bytes + INDEX_COLUMNS) + 4.0 * bound;
    let index_peak = (n * COLLECT_PEAK).max(link_peak);
    let dominator_peak = index + n * DOMINATOR_TEMPS + 4.0 * e;
    let resident = index + n * DOMINATOR_RESULT;
    let peak = index_peak.max(dominator_peak) * MARGIN;
    MemoryEstimate {
        objects: summary.totals.objects,
        references: summary.references.estimated,
        index_bytes: index as u64,
        index_peak_bytes: index_peak as u64,
        dominator_peak_bytes: dominator_peak as u64,
        resident_bytes: resident as u64,
        peak_bytes: peak as u64,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dominator::{compute_dominators, AnalysisOptions};
    use crate::index::tests::index_of_bytes;
    use crate::index::IndexOptions;
    use crate::testutil::fixture;

    #[test]
    fn estimate_reference_counts_are_exact_on_fixtures() {
        for stem in ["jdk21-all", "jdk21-live", "jdk8-live"] {
            let data = fixture(&format!("{stem}.hprof.gz"));
            let s = crate::summary::tests::summarize(&data);
            let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
            // The summary cannot see dangling references (targets not in the
            // dump), so it may only overestimate, and only slightly.
            let (est, real) = (s.references.estimated, ix.edge_count());
            eprintln!("{stem}: estimated {est} references, index {real} ({:+.2}%)", 100.0 * (est as f64 / real as f64 - 1.0));
            assert!(est >= real && (est as f64) <= real as f64 * 1.02, "{stem}: {est} vs {real}");
            assert!(s.references.bound >= s.references.estimated);
            assert_eq!(s.totals.objects, ix.len() as u64, "{stem}");
        }
    }

    #[test]
    fn estimate_tracks_index_and_result_sizes() {
        let data = fixture("jdk21-live.hprof.gz");
        let s = crate::summary::tests::summarize(&data);
        let est = estimate(&s);
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
        let within = |what: &str, est: u64, real: u64| {
            let err = (est as f64 - real as f64).abs() / real as f64;
            assert!(err < 0.10, "{what}: estimated {est}, measured {real}");
        };
        within("index", est.index_bytes, ix.memory_bytes());
        within("resident", est.resident_bytes, ix.memory_bytes() + dt.memory_bytes());
        assert!(est.peak_bytes >= est.resident_bytes && est.peak_bytes >= est.index_bytes);
        assert!(est.fits(WASM32_BUDGET));
        // A 100 M-object heap does not fit wasm32 but fits wasm64.
        let mut big = s.clone();
        big.totals.objects = 100_000_000;
        big.references.estimated = 180_000_000;
        big.references.bound = 400_000_000;
        let e = estimate(&big);
        assert!(!e.fits(WASM32_BUDGET) && e.fits(WASM64_BUDGET), "{e:?}");
    }
}
