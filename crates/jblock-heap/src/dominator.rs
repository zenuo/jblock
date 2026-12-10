//! Dominator tree, retained sizes and shortest paths to GC roots
//! (feat-092, D08, D10, D11, U3).
//!
//! A virtual root points at every GC root. Object `d` dominates `x` when every
//! path from the virtual root to `x` passes through `d`; the retained size of
//! `d` is the shallow size of everything it dominates (what a collection would
//! free if `d` became unreachable).
//!
//! Algorithm (all loops iterative: a 10⁶-node linked list must not overflow
//! the ~1 MB wasm stack): DFS preorder from the virtual root, semidominators
//! with Lengauer–Tarjan's eval/link and iterative path compression, then
//! Semi-NCA for the immediate dominators. Predecessors come from a reverse CSR
//! that only lives during the semidominator step (D11).

use std::collections::TryReserveError;

use crate::idmap::ObjIdx;
use crate::index::{HeapIndex, IndexError, NONE};

/// `idom` value for objects dominated by the virtual root (top-level objects).
pub const VIRTUAL_ROOT: u32 = u32::MAX - 1;

/// Analysis semantics (U3). Defaults match Eclipse MAT.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct AnalysisOptions {
    /// Keep objects not reachable from any GC root: each unreachable component
    /// is attached to the virtual root at its entry points (objects no other
    /// unreachable object references) instead of being discarded.
    pub keep_unreachable: bool,
}

/// Retained sizes (D06): 8-byte units in a `u32` while the heap is below
/// 32 GiB, raw bytes in a `u64` above that.
enum SizeColumn {
    Units8(Vec<u32>),
    Bytes(Vec<u64>),
}

impl SizeColumn {
    fn get(&self, i: usize) -> u64 {
        match self {
            Self::Units8(v) => v[i] as u64 * 8,
            Self::Bytes(v) => v[i],
        }
    }

    fn capacity_bytes(&self) -> u64 {
        match self {
            Self::Units8(v) => v.capacity() as u64 * 4,
            Self::Bytes(v) => v.capacity() as u64 * 8,
        }
    }
}

pub struct DominatorTree {
    /// Immediate dominator per object: an `ObjIdx`, [`VIRTUAL_ROOT`], or
    /// `NONE` for objects that were discarded as unreachable.
    idom: Vec<u32>,
    retained: SizeColumn,
    /// Children in the dominator tree (CSR), sorted by retained size, largest
    /// first. Slot `n` holds the children of the virtual root.
    child_start: Vec<u32>,
    children: Vec<u32>,
    /// Predecessor on a shortest path from a GC root (BFS), `VIRTUAL_ROOT`
    /// for root objects, `NONE` if not reachable from a root.
    path_parent: Vec<u32>,
    pub options: AnalysisOptions,
    /// Objects reachable from GC roots.
    pub reachable_objects: u64,
    /// Unreachable objects (kept or discarded, see `options`) and their shallow bytes.
    pub unreachable_objects: u64,
    pub unreachable_bytes: u64,
    /// Total retained size of the virtual root (the analyzed heap).
    pub total_bytes: u64,
}

fn oom<T>(column: &'static str, n: usize) -> impl FnOnce(TryReserveError) -> IndexError {
    move |_| IndexError::OutOfMemory { column, bytes: (n * std::mem::size_of::<T>()) as u64 }
}

fn filled<T: Clone>(column: &'static str, n: usize, value: T) -> Result<Vec<T>, IndexError> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(oom::<T>(column, n))?;
    v.resize(n, value);
    Ok(v)
}

impl DominatorTree {
    pub fn idom(&self, i: ObjIdx) -> Option<u32> {
        let d = self.idom[i as usize];
        (d != NONE).then_some(d)
    }

    /// Whether the object is part of the analyzed graph (reachable, or kept).
    pub fn included(&self, i: ObjIdx) -> bool {
        self.idom[i as usize] != NONE
    }

    pub fn retained(&self, i: ObjIdx) -> u64 {
        self.retained.get(i as usize)
    }

    /// Children of `parent` (`None` = the virtual root), largest retained first.
    pub fn children(&self, parent: Option<ObjIdx>) -> &[u32] {
        let slot = parent.map_or(self.idom.len(), |p| p as usize);
        &self.children[self.child_start[slot] as usize..self.child_start[slot + 1] as usize]
    }

    /// Predecessor of `i` on its shortest path from a GC root: an `ObjIdx`,
    /// [`VIRTUAL_ROOT`] for root objects, `None` when not reachable from a root.
    pub fn path_parent(&self, i: ObjIdx) -> Option<u32> {
        let p = self.path_parent[i as usize];
        (p != NONE).then_some(p)
    }

    /// Shortest reference chain from a GC root to `i` (root first), or `None`
    /// when `i` is not reachable from any root.
    pub fn path_to_root(&self, i: ObjIdx) -> Option<Vec<ObjIdx>> {
        let mut path = vec![i];
        let mut at = i;
        loop {
            match self.path_parent[at as usize] {
                VIRTUAL_ROOT => break,
                NONE => return None,
                p => {
                    path.push(p);
                    at = p;
                }
            }
            if path.len() > self.path_parent.len() {
                return None; // corrupt parent chain; never loop forever
            }
        }
        path.reverse();
        Some(path)
    }

    /// Chain of dominators from the top-level object down to `i` (inclusive).
    pub fn dominator_chain(&self, i: ObjIdx) -> Vec<ObjIdx> {
        let mut chain = vec![i];
        let mut at = i;
        while let Some(d) = self.idom(at).filter(|&d| d != VIRTUAL_ROOT) {
            chain.push(d);
            at = d;
            if chain.len() > self.idom.len() {
                break;
            }
        }
        chain.reverse();
        chain
    }

    pub fn memory_bytes(&self) -> u64 {
        (self.idom.capacity() + self.child_start.capacity() + self.children.capacity() + self.path_parent.capacity()) as u64 * 4
            + self.retained.capacity_bytes()
    }
}

/// GC root objects, deduplicated, in root-record order.
fn root_objects(ix: &HeapIndex, n: usize) -> Result<Vec<u32>, IndexError> {
    let mut seen = filled("root flags", n.div_ceil(64), 0u64)?;
    let mut roots = Vec::new();
    for (r, _) in ix.dominator_roots() {
        let (w, b) = (r as usize / 64, 1u64 << (r % 64));
        if seen[w] & b == 0 {
            seen[w] |= b;
            roots.push(r);
        }
    }
    Ok(roots)
}

/// Shortest paths from GC roots (D10): BFS parent pointers (`VIRTUAL_ROOT` for
/// roots, `NONE` for objects no root reaches). The parent column doubles as
/// the visited set; the queue is the only transient.
fn bfs_paths(ix: &HeapIndex, n: usize) -> Result<Vec<u32>, IndexError> {
    let mut parent = filled("root paths", n, NONE)?;
    let mut queue: Vec<u32> = Vec::new();
    for r in root_objects(ix, n)? {
        parent[r as usize] = VIRTUAL_ROOT;
        queue.push(r);
    }
    let mut head = 0;
    while head < queue.len() {
        let v = queue[head];
        head += 1;
        for &t in ix.outbound(v) {
            if parent[t as usize] == NONE {
                parent[t as usize] = v;
                if queue.len() == queue.capacity() {
                    queue.try_reserve(queue.len().max(1 << 16)).map_err(oom::<u32>("BFS queue", queue.len() * 2))?;
                }
                queue.push(t);
            }
        }
    }
    Ok(parent)
}

/// Iterative DFS state (preorder numbering from the virtual root, number 0).
struct Dfs {
    pre: Vec<u32>,
    vertex: Vec<u32>,
    parent: Vec<u32>,
    count: u32,
    stack: Vec<(u32, u32)>,
}

impl Dfs {
    /// Number everything reachable from `seed`, a child of the virtual root.
    fn visit(&mut self, ix: &HeapIndex, seed: u32) -> bool {
        if self.pre[seed as usize] != NONE {
            return false;
        }
        self.number(seed, 0);
        self.stack.clear();
        self.stack.push((seed, 0));
        while let Some(top) = self.stack.last_mut() {
            let (v, k) = *top;
            let out = ix.outbound(v);
            if (k as usize) < out.len() {
                top.1 += 1;
                let t = out[k as usize];
                if self.pre[t as usize] == NONE {
                    let pv = self.pre[v as usize];
                    self.number(t, pv);
                    self.stack.push((t, 0));
                }
            } else {
                self.stack.pop();
            }
        }
        true
    }

    fn number(&mut self, node: u32, parent_pre: u32) {
        let c = self.count;
        self.pre[node as usize] = c;
        self.vertex[c as usize] = node;
        self.parent[c as usize] = parent_pre;
        self.count += 1;
    }
}

pub fn compute_dominators(ix: &HeapIndex, options: AnalysisOptions) -> Result<DominatorTree, IndexError> {
    let n = ix.len() as usize;
    let vr = n as u32; // the virtual root, as a node id
    let mut root_list = root_objects(ix, n)?;

    // ---- DFS preorder from the virtual root ----
    // pre[node] = preorder number (NONE if not visited); vertex[pre] = node.
    let mut dfs = Dfs {
        pre: filled("dominator preorder", n + 1, NONE)?,
        vertex: filled("dominator vertices", n + 1, NONE)?,
        parent: filled("dominator DFS parents", n + 1, NONE)?,
        count: 1,
        stack: Vec::new(),
    };
    dfs.pre[n] = 0;
    dfs.vertex[0] = vr;
    for &r in &root_list {
        dfs.visit(ix, r);
    }
    let reachable = dfs.count as u64 - 1;
    let mut unreachable_objects = 0u64;
    let mut unreachable_bytes = 0u64;
    for i in 0..n as u32 {
        if dfs.pre[i as usize] == NONE {
            unreachable_objects += 1;
            unreachable_bytes += ix.shallow(i);
        }
    }
    if options.keep_unreachable {
        // Seed each unreachable component at its entry points: objects that no
        // other unreachable object references (so a garbage chain hangs off its
        // head and the head retains the chain). Pure cycles have no entry
        // point; whatever is left is seeded in index order.
        let mut referenced = filled("unreachable in-references", n.div_ceil(64), 0u64)?;
        for v in 0..n as u32 {
            if dfs.pre[v as usize] == NONE {
                for &t in ix.outbound(v) {
                    if dfs.pre[t as usize] == NONE && t != v {
                        referenced[t as usize / 64] |= 1 << (t % 64);
                    }
                }
            }
        }
        for pass in 0..2 {
            for i in 0..n as u32 {
                let is_entry = referenced[i as usize / 64] & (1 << (i % 64)) == 0;
                if (pass == 1 || is_entry) && dfs.visit(ix, i) {
                    root_list.push(i);
                }
            }
        }
    }
    let Dfs { pre, vertex, parent, count, .. } = dfs;
    let total = count as usize; // nodes in the analyzed graph, virtual root included

    // ---- Reverse CSR over analyzed nodes (D11: lives only for the next step) ----
    // Predecessors of preorder number w are preds[rev[w + 1]..rev[w + 2]]: the
    // offsets column doubles as the fill cursor (no extra column at the peak).
    let mut rev = filled("predecessor offsets", total + 2, 0u32)?;
    let count_edge = |rev: &mut Vec<u32>, t: usize| rev[t + 1] += 1;
    for w in 1..total {
        for &t in ix.outbound(vertex[w]) {
            let pt = pre[t as usize];
            if pt != NONE {
                count_edge(&mut rev, pt as usize);
            }
        }
    }
    for &r in &root_list {
        count_edge(&mut rev, pre[r as usize] as usize);
    }
    for k in 0..total {
        rev[k + 1] += rev[k];
    }
    let edges = rev[total] as usize;
    rev[total + 1] = edges as u32;
    let mut preds = filled("predecessors", edges, 0u32)?;
    // rev[t + 1] is the end of t's slice; filling backwards leaves the start there.
    let put = |rev: &mut Vec<u32>, preds: &mut Vec<u32>, t: usize, from: u32| {
        rev[t + 1] -= 1;
        preds[rev[t + 1] as usize] = from;
    };
    for &r in &root_list {
        put(&mut rev, &mut preds, pre[r as usize] as usize, 0);
    }
    for w in 1..total {
        for &t in ix.outbound(vertex[w]) {
            let pt = pre[t as usize];
            if pt != NONE {
                put(&mut rev, &mut preds, pt as usize, w as u32);
            }
        }
    }
    // Now t's predecessors are preds[rev[t + 1]..rev[t + 2]].

    // The semidominator step works in preorder space only: free node → preorder now.
    drop(pre);

    // ---- Semidominators (Lengauer–Tarjan eval/link, preorder numbers) ----
    let mut semi: Vec<u32> = filled("semidominators", total, 0u32)?;
    let mut label: Vec<u32> = filled("dominator labels", total, 0u32)?;
    let mut ancestor = filled("dominator ancestors", total, NONE)?;
    for w in 0..total {
        semi[w] = w as u32;
        label[w] = w as u32;
    }
    let mut path: Vec<u32> = Vec::new();
    for w in (1..total).rev() {
        let mut s = semi[w];
        for &p in &preds[rev[w + 1] as usize..rev[w + 2] as usize] {
            // eval(p): minimal-semi label on p's compressed ancestor path.
            let u = if ancestor[p as usize] == NONE {
                p
            } else {
                // Iterative path compression.
                path.clear();
                let mut x = p;
                while ancestor[ancestor[x as usize] as usize] != NONE {
                    path.push(x);
                    x = ancestor[x as usize];
                }
                while let Some(y) = path.pop() {
                    let a = ancestor[y as usize];
                    if semi[label[a as usize] as usize] < semi[label[y as usize] as usize] {
                        label[y as usize] = label[a as usize];
                    }
                    ancestor[y as usize] = ancestor[a as usize];
                }
                label[p as usize]
            };
            if semi[u as usize] < s {
                s = semi[u as usize];
            }
        }
        semi[w] = s;
        ancestor[w] = parent[w]; // link(parent(w), w)
    }
    drop(preds);
    drop(rev);
    drop(label);
    drop(ancestor);

    // ---- Semi-NCA: idom = nearest common ancestor of parent and semi ----
    let mut idom_pre = parent; // reuse the DFS parent column
    idom_pre[0] = 0;
    for w in 1..total {
        let mut x = idom_pre[w];
        while x > semi[w] {
            x = idom_pre[x as usize];
        }
        idom_pre[w] = x;
    }
    drop(semi);

    // ---- Back to object indices; retained sizes in reverse preorder ----
    let mut idom = filled("immediate dominators", n, NONE)?;
    for w in 1..total {
        let d = idom_pre[w];
        idom[vertex[w] as usize] = if d == 0 { VIRTUAL_ROOT } else { vertex[d as usize] };
    }
    let total_bytes: u64 = (1..total).map(|w| ix.shallow(vertex[w])).sum();
    let retained = if total_bytes < (32u64 << 30) {
        let mut r = filled("retained sizes", n, 0u32)?;
        for w in 1..total {
            r[vertex[w] as usize] = (ix.shallow(vertex[w]) / 8) as u32;
        }
        for w in (1..total).rev() {
            let d = idom_pre[w];
            if d != 0 {
                let (child, dom) = (vertex[w] as usize, vertex[d as usize] as usize);
                r[dom] += r[child];
            }
        }
        SizeColumn::Units8(r)
    } else {
        let mut r = filled("retained sizes", n, 0u64)?;
        for w in 1..total {
            r[vertex[w] as usize] = ix.shallow(vertex[w]);
        }
        for w in (1..total).rev() {
            let d = idom_pre[w];
            if d != 0 {
                let (child, dom) = (vertex[w] as usize, vertex[d as usize] as usize);
                r[dom] += r[child];
            }
        }
        SizeColumn::Bytes(r)
    };
    drop(idom_pre);
    drop(vertex);

    // ---- Children CSR (slot n = virtual root), largest retained first ----
    let mut child_start = filled("dominator children offsets", n + 2, 0u32)?;
    for i in 0..n {
        match idom[i] {
            NONE => {}
            VIRTUAL_ROOT => child_start[n + 1] += 1,
            d => child_start[d as usize + 1] += 1,
        }
    }
    for k in 0..=n {
        child_start[k + 1] += child_start[k];
    }
    let mut children = filled("dominator children", child_start[n + 1] as usize, 0u32)?;
    {
        let mut fill = child_start.clone();
        for i in 0..n {
            let slot = match idom[i] {
                NONE => continue,
                VIRTUAL_ROOT => n,
                d => d as usize,
            };
            children[fill[slot] as usize] = i as u32;
            fill[slot] += 1;
        }
    }
    for slot in 0..=n {
        let (a, b) = (child_start[slot] as usize, child_start[slot + 1] as usize);
        if b - a > 1 {
            children[a..b].sort_unstable_by(|&x, &y| retained.get(y as usize).cmp(&retained.get(x as usize)).then(x.cmp(&y)));
        }
    }

    // Shortest paths from GC roots last, once the dominator temporaries are gone.
    let path_parent = bfs_paths(ix, n)?;

    Ok(DominatorTree {
        idom,
        retained,
        child_start,
        children,
        path_parent,
        options,
        reachable_objects: reachable,
        unreachable_objects,
        unreachable_bytes,
        total_bytes,
    })
}

#[cfg(test)]
mod tests;
