#!/usr/bin/env bash
# Optional 64-bit heap analyzer (feat-095, D14): the same crates/jblock-heap
# built for wasm64-unknown-unknown (Memory64). The page loads it instead of the
# wasm32 build for dumps too big for 4 GiB when the browser supports Memory64.
#
# Needs a nightly toolchain with rust-src (tier 3 target, -Zbuild-std) and the
# wasm-bindgen CLI matching Cargo.lock (wasm-pack caches it after `pnpm run wasm`).
#   rustup toolchain install nightly --profile minimal --component rust-src
#   ./scripts/build-heap-wasm64.sh      # → web/src/wasm-heap64/
# Without web/src/wasm-heap64 the page simply has no 64-bit engine.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
OUT="$ROOT/web/src/wasm-heap64"
VERSION="$(grep -A1 '^name = "wasm-bindgen"$' "$ROOT/Cargo.lock" | sed -n 's/^version = "\(.*\)"/\1/p')"
BINDGEN="${WASM_BINDGEN:-}"
if [[ -z "$BINDGEN" ]]; then
  for dir in "$HOME"/.cache/.wasm-pack/wasm-bindgen-*; do
    if [[ -x "$dir/wasm-bindgen" && "$("$dir/wasm-bindgen" --version)" == "wasm-bindgen $VERSION" ]]; then
      BINDGEN="$dir/wasm-bindgen"
    fi
  done
fi
if [[ -z "$BINDGEN" ]]; then
  echo "wasm-bindgen $VERSION not found: run 'pnpm -C web run wasm' once, or set WASM_BINDGEN" >&2
  exit 1
fi

cd "$ROOT"
CARGO_TARGET_DIR="$ROOT/target/wasm64" cargo +nightly build -Zbuild-std=std,panic_abort \
  --release --target wasm64-unknown-unknown -p jblock-heap
rm -rf "$OUT"
"$BINDGEN" --target web --out-dir "$OUT" "$ROOT/target/wasm64/wasm64-unknown-unknown/release/jblock_heap.wasm"
echo "built $(du -h "$OUT/jblock_heap_bg.wasm" | cut -f1) $OUT/jblock_heap_bg.wasm"
