#!/usr/bin/env python3
"""Independent reference counts for HPROF files (feat-086).

A deliberately simple, whole-file, non-streaming walker written separately from
the Rust scanner. Its output is committed as tests/fixtures/heap/*.counts.json
and the Rust tests must reproduce it exactly.

Usage: python3 -I scripts/hprof-ref.py FILE.hprof[.gz] > FILE.counts.json
"""

import gzip
import json
import struct
import sys
from collections import Counter

TYPE_SIZE = {4: 1, 5: 2, 6: 4, 7: 8, 8: 1, 9: 2, 10: 4, 11: 8}
TOP_NAMES = {
    0x01: "utf8", 0x02: "load_class", 0x03: "unload_class", 0x04: "stack_frame",
    0x05: "stack_trace", 0x0C: "heap_dump", 0x1C: "heap_dump_segment", 0x2C: "heap_dump_end",
}
ROOT_NAMES = {
    0xFF: "unknown", 0x01: "jni_global", 0x02: "jni_local", 0x03: "java_frame",
    0x04: "native_stack", 0x05: "sticky_class", 0x06: "thread_block", 0x07: "monitor_used",
    0x08: "thread_object",
}


def main(path):
    opener = gzip.open if path.endswith(".gz") else open
    with opener(path, "rb") as f:
        data = f.read()
    nul = data.index(b"\0")
    version = data[:nul].decode()
    id_size = struct.unpack_from(">I", data, nul + 1)[0]
    pos = nul + 1 + 12

    def rid(p):
        return int.from_bytes(data[p:p + id_size], "big")

    objects = set()
    layouts = {}  # class id -> (super id, [field types])
    instances = []  # (class id, field bytes start, length)
    obj_arrays = []  # (array class id, elements start, count)
    class_refs = []  # [ids referenced by a class object]
    prim_arrays = Counter()  # element type -> count
    root_records = []  # (sub-record tag, object id, thread serial)
    top = Counter()
    sub = Counter()
    roots = Counter()
    utf8 = {}
    class_name_id = {}
    inst_by_class = Counter()
    obj_array_elems = 0
    prim_array_bytes = 0
    min_id, max_id = None, None

    def see(obj):
        nonlocal min_id, max_id
        min_id = obj if min_id is None else min(min_id, obj)
        max_id = obj if max_id is None else max(max_id, obj)

    while pos < len(data):
        tag = data[pos]
        length = struct.unpack_from(">I", data, pos + 5)[0]
        body = pos + 9
        end = body + length
        top[TOP_NAMES.get(tag, "other")] += 1
        if tag == 0x01:
            utf8[rid(body)] = data[body + id_size:end].decode("utf-8", "replace")
        elif tag == 0x02:
            class_name_id[rid(body + 4)] = rid(body + 8 + id_size)
        elif tag in (0x0C, 0x1C):
            p = body
            while p < end:
                st = data[p]
                p += 1
                if st in ROOT_NAMES:
                    roots[ROOT_NAMES[st]] += 1
                    serial = struct.unpack_from(">I", data, p + id_size)[0] if st in (0x02, 0x03, 0x04, 0x06, 0x08) else 0
                    root_records.append((st, rid(p), serial))
                    p += id_size + {0xFF: 0, 0x01: id_size, 0x02: 8, 0x03: 8, 0x04: 4,
                                    0x05: 0, 0x06: 4, 0x07: 0, 0x08: 8}[st]
                    sub["root"] += 1
                elif st == 0x20:
                    sub["class_dump"] += 1
                    cid = rid(p)
                    see(cid)
                    objects.add(cid)
                    refs = [rid(p + id_size + 4 + k * id_size) for k in range(4)]  # super, loader, signers, pd
                    sup = refs[0]
                    p += 7 * id_size + 8
                    (cp,) = struct.unpack_from(">H", data, p)
                    p += 2
                    for _ in range(cp):
                        t = data[p + 2]
                        p += 3 + (id_size if t == 2 else TYPE_SIZE[t])
                    (ns,) = struct.unpack_from(">H", data, p)
                    p += 2
                    for _ in range(ns):
                        t = data[p + id_size]
                        if t == 2:
                            refs.append(rid(p + id_size + 1))
                        p += id_size + 1 + (id_size if t == 2 else TYPE_SIZE[t])
                    (nf,) = struct.unpack_from(">H", data, p)
                    types = [data[p + 2 + k * (id_size + 1) + id_size] for k in range(nf)]
                    layouts[cid] = (sup, types)
                    class_refs.append(refs)
                    p += 2 + nf * (id_size + 1)
                elif st == 0x21:
                    sub["instance"] += 1
                    see(rid(p))
                    objects.add(rid(p))
                    cls = rid(p + id_size + 4)
                    inst_by_class[cls] += 1
                    (nbytes,) = struct.unpack_from(">I", data, p + 2 * id_size + 4)
                    instances.append((cls, p + 2 * id_size + 8, nbytes))
                    p += 2 * id_size + 8 + nbytes
                elif st == 0x22:
                    sub["obj_array"] += 1
                    see(rid(p))
                    objects.add(rid(p))
                    (n,) = struct.unpack_from(">I", data, p + id_size + 4)
                    obj_array_elems += n
                    obj_arrays.append((rid(p + id_size + 8), p + 2 * id_size + 8, n))
                    p += 2 * id_size + 8 + n * id_size
                elif st == 0x23:
                    sub["prim_array"] += 1
                    see(rid(p))
                    objects.add(rid(p))
                    (n,) = struct.unpack_from(">I", data, p + id_size + 4)
                    t = data[p + id_size + 8]
                    prim_arrays[t] += 1
                    prim_array_bytes += n * TYPE_SIZE[t]
                    p += id_size + 9 + n * TYPE_SIZE[t]
                else:
                    raise SystemExit(f"unknown sub-record 0x{st:02x} at {p - 1}")
        pos = end

    # Reference edges (the object graph the Rust index builds, feat-091).
    def ref_offsets(cid):
        offs, at, seen_classes = [], 0, 0
        while cid in layouts and seen_classes < 1024:
            sup, types = layouts[cid]
            for t in types:
                if t == 2:
                    offs.append(at)
                at += id_size if t == 2 else TYPE_SIZE[t]
            cid, seen_classes = sup, seen_classes + 1
        return offs

    offsets_cache = {}
    edges = Counter()
    for cls, start, nbytes in instances:
        offs = offsets_cache.get(cls)
        if offs is None:
            offs = offsets_cache[cls] = ref_offsets(cls)
        for o in offs:
            if o + id_size <= nbytes:
                v = rid(start + o)
                if v != 0 and v in objects:
                    edges["instance_fields"] += 1
        if cls in objects:
            edges["class_edges"] += 1
    for cls, start, n in obj_arrays:
        for k in range(n):
            v = rid(start + k * id_size)
            if v != 0 and v in objects:
                edges["array_elements"] += 1
        if cls in objects:
            edges["array_class_edges"] += 1
    for refs in class_refs:
        edges["class_refs"] += sum(1 for v in refs if v != 0 and v in objects)
    # Primitive arrays reference their array class ([I …) when it was dumped.
    by_name = {utf8.get(n): c for c, n in class_name_id.items()}
    for t, n in prim_arrays.items():
        letter = {4: "Z", 5: "C", 6: "F", 7: "D", 8: "B", 9: "S", 10: "I", 11: "J"}[t]
        if by_name.get("[" + letter) in objects:
            edges["prim_array_class_edges"] += n
    # Stack locals hang off their thread object (Java / JNI locals, native stack, thread block).
    threads = {serial: oid for st, oid, serial in root_records if st == 0x08 and oid in objects}
    edges["thread_locals"] = sum(
        1 for st, oid, serial in root_records if st in (0x02, 0x03, 0x04, 0x06) and serial in threads and oid in objects
    )
    edges["total"] = sum(edges.values())

    def class_name(cid):
        return utf8.get(class_name_id.get(cid), f"0x{cid:x}")

    app = {class_name(c): n for c, n in inst_by_class.items() if "HeapWorkload" in class_name(c)}
    json.dump({
        "version": version,
        "id_size": id_size,
        "file_bytes": len(data),
        "top_level": dict(sorted(top.items())),
        "sub_records": dict(sorted(sub.items())),
        "roots": dict(sorted(roots.items())),
        "obj_array_elements": obj_array_elems,
        "prim_array_bytes": prim_array_bytes,
        "min_object_id": min_id,
        "max_object_id": max_id,
        "app_instances": dict(sorted(app.items())),
        "objects": len(objects),
        "edges": dict(sorted(edges.items())),
    }, sys.stdout, indent=2)
    sys.stdout.write("\n")


if __name__ == "__main__":
    main(sys.argv[1])
