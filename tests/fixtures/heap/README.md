# HPROF fixtures (feat-083)

Real HotSpot heap dumps captured by `scripts/capture-heap-dumps.sh` from
`scripts/heap-capture/HeapWorkload.java` (`-Xmx64m -XX:+UseSerialGC`). The
`.hprof` files are stored gzip-compressed (`gzip -9 -n`) to keep the repo small;
tests decompress them in memory.

| File | Producer | Notes |
| --- | --- | --- |
| `jdk21-all.hprof.gz` | Temurin 21, `jcmd GC.heap_dump -all` | Taken first, so the 1000 unreachable `HeapWorkload$Garbage` objects are still present |
| `jdk21-live.hprof.gz` | Temurin 21, `jcmd GC.heap_dump` | Live objects only (dump-time full GC) |
| `jdk21-live.histo.txt` | Temurin 21, `jcmd GC.class_histogram` | Reference counts taken right after the live dump |
| `jdk21-hotspot-gz.hprof.gz` | Temurin 21, `jcmd GC.heap_dump -gz=1` | HotSpot's own compression, **not** re-gzipped: gzip members with the header comment `HPROF BLOCKSIZE=1048576`, each holding a 1 MiB uncompressed block |
| `jdk8-live.hprof.gz` | Temurin 8u512, `jcmd GC.heap_dump` | Also `JAVA PROFILE 1.0.2`: modern HotSpot always writes segmented dumps. 1.0.1 (single `HEAP_DUMP` record) is covered by converting a fixture in tests |
| `jdk8-live.histo.txt` | Temurin 8u512, `jcmd GC.class_histogram` | |
| `*.counts.json` | `scripts/hprof-ref.py` | Independent reference counts (records, objects, reference edges) |
| `jdk21-live.mat.csv.gz`, `jdk8-live.mat.csv.gz` | Eclipse MAT 1.17 OQL export | Per-object address, shallow and retained size; `dominators_match_eclipse_mat` compares jblock against them (see `scripts/compare-with-mat.py`) |

## Workload shape (exact counts tests may assert)

| Class | Instances | Reachable from |
| --- | --- | --- |
| `HeapWorkload$LeakEntry` | 2000 (each with its own `byte[64]`) | static `HashMap LEAK` |
| `java.lang.String` with content `duplicate-string-content-for-jblock` | 500 distinct objects | static `ArrayList DUP_STRINGS` |
| `HeapWorkload$Node` | 10000, one singly linked list | static `listHead` |
| `long[100000]` | 3 | static `ArrayList BIG_ARRAYS` |
| `HeapWorkload$Holder` | 4 (each with `int[256]`) | stack locals of threads `jblock-worker-0..3` |
| `HeapWorkload$Garbage` | 1000, one chain | unreachable (`-all` dump only) |

JDK-internal object counts vary between captures; compare those against the
`.histo.txt` captured with the same dump, not against fixed numbers.

## Large local corpus

`./scripts/capture-heap-dumps.sh corpus [MB ...]` writes ~0.2 / 0.7 / 2.6 GB dumps (3.8 M / 13 M / 49 M objects by default)
to `$JBLOCK_HEAP_CORPUS` (default `~/.cache/jblock-heap-corpus`) for
benchmarks. Never commit them.
