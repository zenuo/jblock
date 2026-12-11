#!/usr/bin/env bash
# Capture real HotSpot heap dumps (feat-083).
#
# Runs scripts/heap-capture/HeapWorkload.java, waits for READY, then takes
# dumps of the quiescent heap with jcmd. Two modes:
#
#   ./scripts/capture-heap-dumps.sh [fixtures]
#       Small dumps committed under tests/fixtures/heap/ (gzip -9n, each < 2 MB):
#         jdk21-all.hprof.gz        GC.heap_dump -all  (taken first: keeps unreachable Garbage)
#         jdk21-live.hprof.gz       GC.heap_dump       (live objects only)
#         jdk21-live.histo.txt      GC.class_histogram (reference counts for tests)
#         jdk21-hotspot-gz.hprof.gz GC.heap_dump -gz=1 (HotSpot's own gzip layout, S3)
#         jdk8-live.hprof.gz / jdk8-live.histo.txt   (needs a JDK 8, see JAVA8_HOME)
#
#   ./scripts/capture-heap-dumps.sh threads
#       Thread / leak-suspect shapes (feat-097, ThreadLeakWorkload.java) into
#       tests/fixtures/heap/jdk21-threads.* and jdk8-threads.* (live dump + histogram).
#
#   ./scripts/capture-heap-dumps.sh corpus [MB ...]     (default: 100 512 2048)
#       MB is the leak scale (jblock.scaleMB); dumps come out ~2x larger:
#       100 ≈ 0.2 GB / 3.8 M objects, 512 ≈ 0.7 GB / 13 M, 2048 ≈ 2.6 GB / 49 M. Uncompressed, written to $JBLOCK_HEAP_CORPUS
#       (default ~/.cache/jblock-heap-corpus). Never commit these.
#       JBLOCK_HEAP_GZ=1 also writes corpus-<MB>m.hprof.gz with GC.heap_dump -gz=1.
#
#   ./scripts/capture-heap-dumps.sh stacks [MB]     (default: 3584)
#       StackLeakWorkload.java: a multi-GB heap held by thread stacks / a ThreadLocal /
#       a static field, so the largest leak suspects are threads with deep stacks
#       (feat-102). Writes $JBLOCK_HEAP_CORPUS/stacks-<MB>m.hprof (~MB plus a few %).
#
# JDKs: JAVA_HOME (or PATH) for JDK 21; JAVA8_HOME, else `mise where java@temurin-8`.

set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
FIXTURES="$ROOT/tests/fixtures/heap"
CORPUS="${JBLOCK_HEAP_CORPUS:-$HOME/.cache/jblock-heap-corpus}"
WORK="$(mktemp -d)"
PID=""
cleanup() {
  [[ -n "$PID" ]] && kill "$PID" 2>/dev/null || true
  rm -rf "$WORK"
}
trap cleanup EXIT

JAVA21="${JAVA_HOME:+$JAVA_HOME/bin/}java"
JAVAC21="${JAVA_HOME:+$JAVA_HOME/bin/}javac"
JCMD21="${JAVA_HOME:+$JAVA_HOME/bin/}jcmd"

"$JAVAC21" -source 8 -target 8 -d "$WORK" "$ROOT/scripts/heap-capture/HeapWorkload.java" \
  "$ROOT/scripts/heap-capture/ThreadLeakWorkload.java" \
  "$ROOT/scripts/heap-capture/StackLeakWorkload.java" 2>/dev/null
# Main class started by start_workload (the threads mode switches it).
WORKLOAD=HeapWorkload

# start_workload <java> <jvm flags...> — sets PID once the workload printed READY.
start_workload() {
  local java="$1"
  shift
  "$java" "$@" -cp "$WORK" "$WORKLOAD" >"$WORK/out.txt" 2>&1 &
  PID=$!
  for _ in $(seq 600); do
    grep -q READY "$WORK/out.txt" 2>/dev/null && return 0
    kill -0 "$PID" 2>/dev/null || break
    sleep 0.2
  done
  cat "$WORK/out.txt" >&2
  echo "workload did not become ready" >&2
  exit 1
}

stop_workload() {
  kill "$PID" 2>/dev/null || true
  wait "$PID" 2>/dev/null || true
  PID=""
}

report() {
  printf '   %s: %s bytes\n' "${1#$ROOT/}" "$(wc -c <"$1")"
}

# Small, fixed shape: assertions in tests depend on these counts.
FIXTURE_FLAGS=(-Xmx64m -XX:+UseSerialGC
  -Djblock.leakEntries=2000 -Djblock.leakPayload=64 -Djblock.dupStrings=500
  -Djblock.listLength=10000 -Djblock.bigArrays=3 -Djblock.threads=4 -Djblock.garbage=1000)

capture_fixtures() {
  local tag="$1" java="$2" jcmd="$3" with_gz="$4"
  echo "== $tag"
  start_workload "$java" "${FIXTURE_FLAGS[@]}"
  "$jcmd" "$PID" GC.heap_dump -all "$WORK/$tag-all.hprof" >/dev/null
  "$jcmd" "$PID" GC.heap_dump "$WORK/$tag-live.hprof" >/dev/null
  "$jcmd" "$PID" GC.class_histogram >"$FIXTURES/$tag-live.histo.txt"
  if [[ "$with_gz" == 1 ]]; then
    rm -f "$FIXTURES/$tag-hotspot-gz.hprof.gz"
    "$jcmd" "$PID" GC.heap_dump -gz=1 "$FIXTURES/$tag-hotspot-gz.hprof.gz" >/dev/null
    report "$FIXTURES/$tag-hotspot-gz.hprof.gz"
  fi
  stop_workload
  # jcmd prefixes the histogram with "<pid>:"; drop it so the fixture is stable.
  sed -i '1{/^[0-9]*:$/d}' "$FIXTURES/$tag-live.histo.txt"
  for kind in all live; do
    [[ "$tag" == jdk8 && "$kind" == all ]] && continue
    gzip -9 -n -c "$WORK/$tag-$kind.hprof" >"$FIXTURES/$tag-$kind.hprof.gz"
    report "$FIXTURES/$tag-$kind.hprof.gz"
  done
  report "$FIXTURES/$tag-live.histo.txt"
}

mode="${1:-fixtures}"
case "$mode" in
  fixtures)
    mkdir -p "$FIXTURES"
    capture_fixtures jdk21 "$JAVA21" "$JCMD21" 1
    java8_home="${JAVA8_HOME:-$(mise where java@temurin-8 2>/dev/null || true)}"
    if [[ -n "$java8_home" && -x "$java8_home/bin/java" ]]; then
      capture_fixtures jdk8 "$java8_home/bin/java" "$java8_home/bin/jcmd" 0
    else
      echo "skip jdk8: set JAVA8_HOME" >&2
    fi
    ;;
  threads)
    mkdir -p "$FIXTURES"
    WORKLOAD=ThreadLeakWorkload
    java8_home="${JAVA8_HOME:-$(mise where java@temurin-8 2>/dev/null || true)}"
    for spec in "jdk21|$JAVA21|$JCMD21" "jdk8|${java8_home:+$java8_home/bin/java}|${java8_home:+$java8_home/bin/jcmd}"; do
      IFS='|' read -r tag java jcmd <<<"$spec"
      if [[ -z "$java" ]]; then
        echo "skip $tag: set JAVA8_HOME" >&2
        continue
      fi
      echo "== $tag-threads"
      start_workload "$java" -Xmx96m -XX:+UseSerialGC
      "$jcmd" "$PID" GC.heap_dump "$WORK/$tag-threads.hprof" >/dev/null
      "$jcmd" "$PID" GC.class_histogram >"$FIXTURES/$tag-threads.histo.txt"
      stop_workload
      sed -i '1{/^[0-9]*:$/d}' "$FIXTURES/$tag-threads.histo.txt"
      gzip -9 -n -c "$WORK/$tag-threads.hprof" >"$FIXTURES/$tag-threads.hprof.gz"
      report "$FIXTURES/$tag-threads.hprof.gz"
    done
    ;;
  corpus)
    shift
    sizes=("$@")
    [[ ${#sizes[@]} -eq 0 ]] && sizes=(100 512 2048)
    mkdir -p "$CORPUS"
    for mb in "${sizes[@]}"; do
      out="$CORPUS/corpus-${mb}m.hprof"
      echo "== corpus ${mb} MB -> $out"
      # Leak retains ~mb; heap needs headroom for the HashMap and the dump-time full GC.
      xmx=$((mb * 2 + 512))
      start_workload "$JAVA21" "-Xmx${xmx}m" -XX:+UseParallelGC \
        "-Djblock.scaleMB=$mb" -Djblock.dupStrings=200000 -Djblock.listLength=1000000 \
        -Djblock.bigArrays=20 -Djblock.threads=32 -Djblock.garbage=0
      rm -f "$out"
      "$JCMD21" "$PID" GC.heap_dump "$out" >/dev/null
      if [[ "${JBLOCK_HEAP_GZ:-0}" == 1 ]]; then
        rm -f "$out.gz"
        "$JCMD21" "$PID" GC.heap_dump -gz=1 "$out.gz" >/dev/null
        report "$out.gz"
      fi
      "$JCMD21" "$PID" GC.class_histogram >"$CORPUS/corpus-${mb}m.histo.txt"
      stop_workload
      report "$out"
    done
    ;;
  stacks)
    mb="${2:-3584}"
    mkdir -p "$CORPUS"
    out="$CORPUS/stacks-${mb}m.hprof"
    WORKLOAD=StackLeakWorkload
    echo "== stacks ${mb} MB -> $out"
    start_workload "$JAVA21" "-Xmx$((mb + mb / 2 + 512))m" -XX:+UseParallelGC "-Djblock.scaleMB=$mb"
    rm -f "$out"
    "$JCMD21" "$PID" GC.heap_dump "$out" >/dev/null
    stop_workload
    report "$out"
    ;;
  *)
    echo "usage: $0 [fixtures | threads | corpus [MB ...] | stacks [MB]]" >&2
    exit 2
    ;;
esac
