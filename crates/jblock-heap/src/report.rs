//! Rows for the dominator views (feat-094), shared by the wasm session and
//! the CLI: dominator tree pages, retained size by class, paths to GC roots.

use crate::dominator::{DominatorTree, VIRTUAL_ROOT};
use crate::hprof::RootKind;
use crate::idmap::ObjIdx;
use crate::index::{HeapIndex, ObjKind};
use crate::inspect::{reference_name, string_value};
use crate::source::ReadAt;
use crate::summary::{HistogramSort, RowKind};
use crate::util::FastMap;

/// Reborrow an optional source for one call (shortens the trait-object
/// lifetime, which `as_deref_mut` cannot do behind `&mut`).
fn again<'s>(src: &'s mut Option<&mut dyn ReadAt>) -> Option<&'s mut dyn ReadAt> {
    match src {
        Some(s) => Some(&mut **s),
        None => None,
    }
}

/// One object in a dominator / path view.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ObjectRow {
    pub index: ObjIdx,
    pub object_id: u64,
    /// The object's class (`java.lang.Class` for class objects).
    pub class_name: String,
    /// For class objects: the class itself; for strings: a short value.
    pub label: Option<String>,
    pub kind: ObjKind,
    pub shallow_bytes: u64,
    pub retained_bytes: u64,
    /// Children in the dominator tree.
    pub children: u32,
}

pub fn object_row(ix: &HeapIndex, dt: &DominatorTree, src: Option<&mut dyn ReadAt>, i: ObjIdx) -> ObjectRow {
    let label = match ix.kind(i) {
        ObjKind::Class => Some(ix.class_object_name(i)),
        ObjKind::Instance => src.and_then(|s| string_value(ix, s, i, 80)),
        _ => None,
    };
    ObjectRow {
        index: i,
        object_id: ix.ids.id_of(i),
        class_name: ix.class_name(i),
        label,
        kind: ix.kind(i),
        shallow_bytes: ix.shallow(i),
        retained_bytes: dt.retained(i),
        children: dt.children(Some(i)).len() as u32,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct ObjectPage {
    pub total: u32,
    pub rows: Vec<ObjectRow>,
}

/// Children of `parent` (`None` = top-level objects), largest retained first.
pub fn dominator_page(
    ix: &HeapIndex,
    dt: &DominatorTree,
    mut src: Option<&mut dyn ReadAt>,
    parent: Option<ObjIdx>,
    offset: u32,
    limit: u32,
) -> ObjectPage {
    let kids = dt.children(parent);
    let rows = kids
        .iter()
        .skip(offset as usize)
        .take(limit.max(1) as usize)
        .map(|&k| object_row(ix, dt, again(&mut src), k))
        .collect();
    ObjectPage { total: kids.len() as u32, rows }
}

/// Retained size per class without double counting: an object counts only
/// when no dominator above it has the same class (Eclipse MAT's "group
/// dominator tree by class").
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RetainedRow {
    pub class_name: String,
    pub kind: RowKind,
    /// Objects of the class in the analyzed graph.
    pub count: u64,
    pub shallow_bytes: u64,
    pub retained_bytes: u64,
}

pub fn retained_by_class(ix: &HeapIndex, dt: &DominatorTree) -> Vec<RetainedRow> {
    // Class key: the class object for instances / object arrays, a marker for
    // primitive arrays, the java.lang.Class bucket for class objects.
    let key = |i: ObjIdx| -> u64 {
        match ix.kind(i) {
            ObjKind::Class => u64::MAX,
            ObjKind::PrimitiveArray => u64::MAX - 1 - ix.prim_type(i).map_or(0, |t| t as u64),
            _ => ix.class_of(i).map_or(u64::MAX - 100, |c| c as u64),
        }
    };
    let mut rows: FastMap<(RetainedRow, u32)> = FastMap::default();
    // Iterative walk of the dominator tree; `active[k]` = open ancestors of class k.
    let mut active: FastMap<u32> = FastMap::default();
    let mut stack: Vec<(ObjIdx, bool)> = dt.children(None).iter().rev().map(|&c| (c, false)).collect();
    while let Some((v, done)) = stack.pop() {
        let k = key(v);
        if done {
            if let Some(a) = active.get_mut(&k) {
                *a -= 1;
            }
            continue;
        }
        let entry = rows.entry(k).or_insert_with(|| {
            let kind = match ix.kind(v) {
                ObjKind::Instance => RowKind::Instance,
                ObjKind::ObjectArray => RowKind::ObjectArray,
                ObjKind::PrimitiveArray => RowKind::PrimitiveArray,
                ObjKind::Class => RowKind::Class,
            };
            (RetainedRow { class_name: ix.class_name(v), kind, count: 0, shallow_bytes: 0, retained_bytes: 0 }, 0)
        });
        entry.0.count += 1;
        entry.0.shallow_bytes += ix.shallow(v);
        let open = active.entry(k).or_insert(0);
        if *open == 0 {
            entry.0.retained_bytes += dt.retained(v);
        }
        *open += 1;
        stack.push((v, true));
        for &c in dt.children(Some(v)).iter().rev() {
            stack.push((c, false));
        }
    }
    let mut out: Vec<RetainedRow> = rows.into_values().map(|(r, _)| r).collect();
    out.sort_by(|a, b| b.retained_bytes.cmp(&a.retained_bytes).then_with(|| a.class_name.cmp(&b.class_name)));
    out
}

/// Sort / filter / page for the retained-by-class table (same query shape as
/// the histogram; `shallow` sorts by retained size here, `count` by objects).
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(default)]
pub struct RetainedQuery {
    pub offset: usize,
    pub limit: usize,
    pub sort: RetainedSort,
    pub descending: bool,
    pub filter: String,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RetainedSort {
    #[default]
    Retained,
    Shallow,
    Count,
    Name,
}

impl From<HistogramSort> for RetainedSort {
    fn from(s: HistogramSort) -> Self {
        match s {
            HistogramSort::Shallow => Self::Shallow,
            HistogramSort::Count => Self::Count,
            HistogramSort::Name => Self::Name,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct RetainedPage {
    pub total: usize,
    pub rows: Vec<RetainedRow>,
}

pub fn query_retained(rows: &[RetainedRow], q: &RetainedQuery) -> RetainedPage {
    let needle = q.filter.trim().to_lowercase();
    let mut hits: Vec<&RetainedRow> =
        rows.iter().filter(|r| needle.is_empty() || r.class_name.to_lowercase().contains(&needle)).collect();
    hits.sort_by(|a, b| {
        let ord = match q.sort {
            RetainedSort::Retained => a.retained_bytes.cmp(&b.retained_bytes),
            RetainedSort::Shallow => a.shallow_bytes.cmp(&b.shallow_bytes),
            RetainedSort::Count => a.count.cmp(&b.count),
            RetainedSort::Name => a.class_name.cmp(&b.class_name),
        };
        (if q.descending { ord.reverse() } else { ord }).then_with(|| a.class_name.cmp(&b.class_name))
    });
    RetainedPage { total: hits.len(), rows: hits.into_iter().skip(q.offset).take(q.limit.max(1)).cloned().collect() }
}

/// One hop of a path from a GC root to an object.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct PathStep {
    pub object: ObjectRow,
    /// How the previous step refers to this one (`next`, `[3]`, `static X`…);
    /// `None` for the root and when the dump cannot be re-read.
    pub via: Option<String>,
    /// Root kinds of the first step.
    pub root_kinds: Vec<RootKind>,
}

/// Shortest path from a GC root to `target` (root first).
pub fn path_to_root(
    ix: &HeapIndex,
    dt: &DominatorTree,
    mut src: Option<&mut dyn ReadAt>,
    target: ObjIdx,
) -> Option<Vec<PathStep>> {
    let path = dt.path_to_root(target)?;
    let mut steps = Vec::with_capacity(path.len());
    for (k, &o) in path.iter().enumerate() {
        let via = if k == 0 { None } else { again(&mut src).and_then(|s| reference_name(ix, s, path[k - 1], o)) };
        let root_kinds = if k == 0 {
            // Only real roots: stack locals attached to their thread are references, not roots.
            let mut kinds: Vec<RootKind> = ix.dominator_roots().filter(|(r, _)| *r == o).map(|(_, kind)| kind).collect();
            kinds.sort();
            kinds.dedup();
            kinds
        } else {
            Vec::new()
        };
        steps.push(PathStep { object: object_row(ix, dt, again(&mut src), o), via, root_kinds });
    }
    Some(steps)
}

/// Headline numbers of the dominator analysis.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct AnalysisSummary {
    pub keep_unreachable: bool,
    pub objects: u64,
    pub references: u64,
    pub reachable_objects: u64,
    pub unreachable_objects: u64,
    pub unreachable_bytes: u64,
    /// Retained size of the analyzed heap (all top-level objects).
    pub total_bytes: u64,
    pub top_level: u32,
    /// Index + dominator result (what stays resident).
    pub memory_bytes: u64,
}

pub fn analysis_summary(ix: &HeapIndex, dt: &DominatorTree) -> AnalysisSummary {
    AnalysisSummary {
        keep_unreachable: dt.options.keep_unreachable,
        objects: ix.len() as u64,
        references: ix.edge_count(),
        reachable_objects: dt.reachable_objects,
        unreachable_objects: dt.unreachable_objects,
        unreachable_bytes: dt.unreachable_bytes,
        total_bytes: dt.total_bytes,
        top_level: dt.children(None).len() as u32,
        memory_bytes: ix.memory_bytes() + dt.memory_bytes(),
    }
}

/// Whether `i` is a top-level object (dominated only by the virtual root).
pub fn is_top_level(dt: &DominatorTree, i: ObjIdx) -> bool {
    dt.idom(i) == Some(VIRTUAL_ROOT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dominator::{compute_dominators, AnalysisOptions};
    use crate::index::tests::index_of_bytes;
    use crate::index::IndexOptions;
    use crate::testutil::fixture;

    #[test]
    fn report_retained_by_class_and_pages() {
        let data = fixture("jdk21-live.hprof.gz");
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
        let rows = retained_by_class(&ix, &dt);
        let node = rows.iter().find(|r| r.class_name == "HeapWorkload$Node").unwrap();
        // Only the list head counts: the other nodes sit below a Node.
        assert_eq!((node.count, node.shallow_bytes, node.retained_bytes), (10_000, 240_000, 240_000));
        let leak = rows.iter().find(|r| r.class_name == "HeapWorkload$LeakEntry").unwrap();
        assert_eq!(leak.retained_bytes, 2_000 * 112);
        assert_eq!(rows.iter().map(|r| r.count).sum::<u64>(), dt.reachable_objects);
        assert!(rows.windows(2).all(|w| w[0].retained_bytes >= w[1].retained_bytes));
        // Queries.
        let q = |sort, filter: &str| query_retained(&rows, &RetainedQuery { offset: 0, limit: 5, sort, descending: true, filter: filter.into() });
        assert_eq!(q(RetainedSort::Retained, "").rows[0], rows[0]);
        assert_eq!(q(RetainedSort::Count, "heapworkload").rows[0].class_name, "HeapWorkload$Node");
        // Dominator pages: top level, then children of the biggest.
        let mut src: &[u8] = &data;
        let top = dominator_page(&ix, &dt, Some(&mut src), None, 0, 10);
        assert_eq!(top.total, dt.children(None).len() as u32);
        assert!(top.rows.windows(2).all(|w| w[0].retained_bytes >= w[1].retained_bytes));
        let first = &top.rows[0];
        let kids = dominator_page(&ix, &dt, None, Some(first.index), 0, 1_000_000);
        assert_eq!(kids.total, first.children);
        assert!(kids.rows.iter().map(|r| r.retained_bytes).sum::<u64>() + first.shallow_bytes == first.retained_bytes);
        let summary = analysis_summary(&ix, &dt);
        assert_eq!(summary.top_level, top.total);
        assert_eq!(summary.objects, ix.len() as u64);
    }

    #[test]
    fn report_path_to_root_names_references() {
        let data = fixture("jdk21-live.hprof.gz");
        let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
        let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
        let mut src: &[u8] = &data;
        let leak = (0..ix.len()).find(|&i| ix.class_name(i) == "HeapWorkload$LeakEntry").unwrap();
        let steps = path_to_root(&ix, &dt, Some(&mut src), leak).unwrap();
        assert!(!steps[0].root_kinds.is_empty());
        assert_eq!(steps.last().unwrap().object.index, leak);
        assert!(steps.iter().skip(1).all(|s| s.via.is_some()), "{steps:#?}");
        let vias: Vec<&str> = steps.iter().filter_map(|s| s.via.as_deref()).collect();
        // …HeapWorkload.LEAK → HashMap.table → [k] → HashMap$Node.value → LeakEntry.
        assert!(vias.contains(&"static LEAK") && vias.contains(&"table") && vias.last() == Some(&"value"), "{vias:?}");
        // Without a source the path still resolves, only the names are missing.
        let bare = path_to_root(&ix, &dt, None, leak).unwrap();
        assert_eq!(bare.len(), steps.len());
        assert!(bare.iter().all(|s| s.via.is_none()));
        // A string row carries its value.
        let s = (0..ix.len())
            .find(|&i| ix.class_name(i) == "java.lang.String" && string_value(&ix, &mut src, i, 80).as_deref() == Some("duplicate-string-content-for-jblock"))
            .unwrap();
        assert_eq!(object_row(&ix, &dt, Some(&mut src), s).label.as_deref(), Some("duplicate-string-content-for-jblock"));
    }
}
