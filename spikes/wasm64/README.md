# S1: wasm64 feasibility spike (feat-084)

Question (design doc D14): can the same Rust code build for `wasm64-unknown-unknown`,
go through wasm-bindgen, and use more than 4 GiB in a browser — and at what speed cost?

```bash
rustup toolchain install nightly --profile minimal --component rust-src
./build.sh                     # wasm32 (stable) + wasm64 (nightly, -Zbuild-std)
npm i --prefix /tmp/jblock-browser puppeteer-core
node run.mjs                   # headless Chrome workers
# Firefox (snap installs: use the unconfined binary inside the snap):
BROWSER=firefox FIREFOX=/snap/firefox/current/usr/lib/firefox/firefox node run.mjs
# CASES=pkg64:5120 picks cases, MANY=N holds N × 256 MiB to probe the total limit.
```

## Result (2026-12-09, Chrome 157.0.8103.78 / Firefox 158.0, rustc 1.102.0-nightly 2026-12-08, wasm-bindgen 0.2.126)

**Pass.** Identical source, no `cfg` branches; the wasm-bindgen 0.2.126 CLI that
wasm-pack already caches handles the wasm64 module (generated JS glue works unchanged).

| | wasm32 | wasm64 |
| --- | --- | --- |
| `usize::BITS` | 32 | 64 |
| One 3 GiB `Vec` | fails: capacity > `isize::MAX` (2 GiB per allocation) | ok |
| One 5 / 12 GiB `Vec`, touched | — | ok (731 ms / 1709 ms) |
| Total held in 256 MiB buffers | 3,840 MiB | Chrome: 16,128 MiB (the 16 GiB JS API cap), then a clean allocation failure. Firefox: 13,312 MiB fine; asking for 15 GiB kills the worker (error event, no message) instead of failing the allocation |
| Pointer chase, 32 M slots × 50 M steps | Chrome 4,088 ms · Firefox 4,169 ms | Chrome 4,123 ms · Firefox 4,158 ms |
| Linear scan, 64 M u32 × 4 | Chrome 184 ms · Firefox 180 ms | Chrome 187 ms · Firefox 207 ms |

Takeaways:

- The expected memory64 slowdown is ~1% in Chrome and ≤ 15% (scan) in Firefox, not "large";
  the latency-bound chase is equal everywhere.
- Near the 16 GiB cap Firefox kills the worker rather than failing `memory.grow`, so the
  wasm64 budget must come from the estimate (D21) with headroom (≤ 12 GiB), and a dead
  worker must be reported as "out of memory".
- wasm32: a single allocation is limited to 2 GiB even though ~3.75 GiB total is
  reachable, so index columns must stay below 2 GiB each (fine up to ~260 M objects
  for the widest `u64` column) and allocation failures must be handled (`try_reserve`).
- Costs that remain: nightly + `-Zbuild-std` (tier 3 target), and Safari stable has no
  Memory64 yet (27.3 beta adds it), so wasm32 stays the default artifact.
