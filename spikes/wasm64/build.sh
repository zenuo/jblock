#!/usr/bin/env bash
# Build the S1 spike for wasm32 (stable) and wasm64 (nightly + build-std), then
# bindgen both with the wasm-bindgen CLI that wasm-pack cached (0.2.126).
set -euo pipefail
cd "$(dirname "$0")"
BG="$(ls -d ~/.cache/.wasm-pack/wasm-bindgen-*/ | head -1)wasm-bindgen"
cargo build --release --target wasm32-unknown-unknown
cargo +nightly build -Zbuild-std=std,panic_abort --release --target wasm64-unknown-unknown
"$BG" --target web --out-dir pkg32 target/wasm32-unknown-unknown/release/wasm64_spike.wasm
"$BG" --target web --out-dir pkg64 target/wasm64-unknown-unknown/release/wasm64_spike.wasm
echo "built pkg32 + pkg64; run: node run.mjs (needs puppeteer-core in \$JBLOCK_PUPPETEER_DIR)"
