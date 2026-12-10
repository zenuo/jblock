#!/usr/bin/env python3
"""Compare jblock's dominator analysis with Eclipse MAT, object by object.

Local check (MAT is not part of the repo gates). Steps:

  1. MAT (headless) — per-object shallow / retained sizes as CSV:
       ParseHeapDump.sh DUMP.hprof \\
         "-command=oql \\"SELECT toHex(o.@objectAddress) AS addr, o.@usedHeapSize AS shallow, \\
           o.@retainedHeapSize AS retained FROM INSTANCEOF java.lang.Object o\\"" \\
         -format=csv -limit=100000000 -unzip org.eclipse.mat.api:query
     → DUMP_Query/pages/Query_Command2.csv
  2. jblock:
       cargo run --release -p jblock-heap --example retained_csv -- DUMP.hprof > jblock.csv
  3. python3 -I scripts/compare-with-mat.py Query_Command2.csv jblock.csv

Reports object-set differences, shallow / retained equality per kind, and the
retained differences that remain (class objects follow MAT's convention, so the
"class-mirror" adjustment is 0; on JDK 15+ dumps a few objects differ because
MAT assumes the JDK ≤ 14 field layout — design doc §5.6). To refresh the
committed fixtures: gzip -9 -n the MAT CSV to tests/fixtures/heap/<dump>.mat.csv.gz.
"""

import collections
import csv
import sys


def main(mat_csv, jblock_csv):
    mat = {r["addr"]: (int(r["shallow"]), int(r["retained"])) for r in csv.DictReader(open(mat_csv))}
    rows = list(csv.DictReader(open(jblock_csv)))
    ours = {r["addr"]: r for r in rows}
    both = set(mat) & set(ours)
    print(f"objects: MAT {len(mat)}, jblock {len(ours)}, common {len(both)}")
    print(f"only in MAT: {sorted(set(mat) - set(ours))[:10]} (0x0 is MAT's pseudo <system class loader>)")
    print(f"only in jblock: {sorted(set(ours) - set(mat))[:10]}")

    per_kind = collections.defaultdict(lambda: [0, 0, 0])
    for a in both:
        r = ours[a]
        k = per_kind[r["kind"]]
        k[0] += 1
        k[1] += int(r["shallow"]) == mat[a][0]
        k[2] += int(r["retained"]) == mat[a][1]
    for kind, (n, s, ret) in sorted(per_kind.items()):
        print(f"  {kind:15} {n:8} objects  shallow equal {100 * s / n:5.1f}%  retained equal {100 * ret / n:5.1f}%")

    # The class-object convention: jblock = MAT + mirror size, constant per dump.
    mirror = collections.Counter(int(ours[a]["shallow"]) - mat[a][0] for a in both if ours[a]["kind"] == "Class")
    delta = mirror.most_common(1)[0][0] if mirror else 0
    print(f"class objects: jblock shallow = MAT + {delta} B (java.lang.Class mirror) for {mirror[delta]} of {sum(mirror.values())}")
    classes_below = collections.Counter()
    for r in rows:
        if r["kind"] == "Class":
            a = r["addr"]
            while a != "root":
                classes_below[a] += 1
                a = ours[a]["idom"]
    bad = []
    for a in both:
        retained = int(ours[a]["retained"]) - delta * classes_below[a]
        if retained != mat[a][1]:
            bad.append((retained - mat[a][1], a, ours[a]["class"]))
    print(f"retained equal after removing the class-mirror convention: {len(both) - len(bad)} / {len(both)}")
    for d, a, c in sorted(bad, key=lambda b: -abs(b[0]))[:20]:
        print(f"  {d:+8} B  {a}  {c}")


if __name__ == "__main__":
    main(*sys.argv[1:3])
