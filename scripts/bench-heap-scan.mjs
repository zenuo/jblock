#!/usr/bin/env node
/**
 * S2 scan-throughput benchmark (feat-087).
 *
 * Builds the heap wasm (`--features bench`) in several variants (opt-level,
 * simd128), serves them, and runs the scanner in a Chrome worker over local
 * corpus dumps with different chunk sizes and read methods:
 *   sync       FileReaderSync.readAsArrayBuffer(file.slice(..))
 *   async      await file.slice(..).arrayBuffer(), next chunk prefetched
 *   read-only  FileReaderSync without scanning (I/O baseline)
 *
 * Usage:
 *   node scripts/bench-heap-scan.mjs [FILE.hprof ...]
 * Defaults to ~/.cache/jblock-heap-corpus/corpus-512m.hprof and corpus-2048m.hprof
 * (create with ./scripts/capture-heap-dumps.sh corpus). Needs Google Chrome and
 * puppeteer-core installed outside the repo:
 *   npm i --prefix /tmp/jblock-browser puppeteer-core
 *   JBLOCK_PUPPETEER_DIR=/tmp/jblock-browser node scripts/bench-heap-scan.mjs
 * Results are printed as a markdown table and written to harness/bench-heap-scan.json.
 */
import { spawnSync } from "node:child_process";
import { createServer } from "node:http";
import { createRequire } from "node:module";
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync, copyFileSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
const PUPPETEER_DIR = process.env.JBLOCK_PUPPETEER_DIR || "/tmp/jblock-browser";
const CHROME = process.env.CHROME || "/usr/bin/google-chrome";
const WORK = path.join(os.tmpdir(), "jblock-bench-heap-scan");
const MIB = 1 << 20;

const VARIANTS = [
  { name: "opt-z", opt: '"z"', simd: false },
  { name: "opt-s", opt: '"s"', simd: false },
  { name: "opt-3", opt: "3", simd: false },
  { name: "opt-3-simd", opt: "3", simd: true },
];
const CHUNKS = [1, 4, 16];
const REPEAT = 2;

function sh(cmd, args, env = {}) {
  const r = spawnSync(cmd, args, { cwd: ROOT, encoding: "utf8", env: { ...process.env, ...env } });
  if (r.status !== 0) {
    console.error(r.stdout, r.stderr);
    throw new Error(`${cmd} ${args.join(" ")} failed`);
  }
  return r.stdout;
}

function cachedTool(prefix, rel) {
  const base = path.join(os.homedir(), ".cache/.wasm-pack");
  const dir = readdirSync(base).find((d) => d.startsWith(prefix));
  if (!dir) throw new Error(`run pnpm -C web run wasm once so wasm-pack caches ${prefix}`);
  return path.join(base, dir, rel);
}

function buildVariants() {
  const bindgen = cachedTool("wasm-bindgen-", "wasm-bindgen");
  const wasmOpt = cachedTool("wasm-opt-", "bin/wasm-opt");
  for (const v of VARIANTS) {
    const target = path.join(ROOT, "target", `bench-${v.name}`);
    console.log(`build ${v.name}`);
    sh(
      "cargo",
      ["build", "--release", "--target", "wasm32-unknown-unknown", "-p", "jblock-heap", "--features", "bench",
        "--config", `profile.release.package.jblock-heap.opt-level=${v.opt}`],
      { CARGO_TARGET_DIR: target, RUSTFLAGS: v.simd ? "-C target-feature=+simd128" : "" },
    );
    const out = path.join(WORK, v.name);
    mkdirSync(out, { recursive: true });
    sh(bindgen, ["--target", "web", "--out-dir", out, path.join(target, "wasm32-unknown-unknown/release/jblock_heap.wasm")]);
    const wasm = path.join(out, "jblock_heap_bg.wasm");
    // wasm-pack runs `wasm-opt -O` on release builds; mirror it.
    sh(wasmOpt, [wasm, "-O", "--enable-bulk-memory", "--enable-nontrapping-float-to-int", "--enable-sign-ext",
      "--enable-mutable-globals", "--enable-reference-types", "--enable-multivalue", ...(v.simd ? ["--enable-simd"] : []), "-o", wasm]);
    v.bytes = readFileSync(wasm).length;
  }
}

const PAGE = `<!doctype html><input type=file id=f multiple><script type=module>
const worker = new Worker("./worker.js", { type: "module" });
let seq = 0; const pending = new Map();
worker.onmessage = (e) => { pending.get(e.data.id)(e.data); pending.delete(e.data.id); };
window.run = (fileIndex, variant, chunk, method) => new Promise((resolve) => {
  const id = ++seq; pending.set(id, resolve);
  worker.postMessage({ id, file: document.getElementById("f").files[fileIndex], variant, chunk, method });
});
</script>`;

const WORKER = `const mods = {};
async function load(variant) {
  if (!mods[variant]) { const m = await import("./" + variant + "/jblock_heap.js"); await m.default(); mods[variant] = m; }
  return mods[variant];
}
self.onmessage = async (e) => {
  const { id, file, variant, chunk, method } = e.data;
  const mod = await load(variant);
  const t0 = performance.now();
  const bench = method === "read-only" ? null : new mod.ScanBench();
  const size = file.size;
  let off = 0;
  try {
    if (method === "async") {
      let next = file.slice(0, chunk).arrayBuffer();
      while (off < size) {
        const buf = new Uint8Array(await next);
        off += buf.length;
        if (off < size) next = file.slice(off, off + chunk).arrayBuffer();
        bench.feed(buf);
      }
    } else {
      const reader = new FileReaderSync();
      while (off < size) {
        const buf = new Uint8Array(reader.readAsArrayBuffer(file.slice(off, off + chunk)));
        off += buf.length;
        if (bench) bench.feed(buf);
      }
    }
    const res = bench ? Array.from(bench.finish()) : [size, 0, 0, 1];
    if (bench) bench.free();
    self.postMessage({ id, ms: performance.now() - t0, res });
  } catch (err) {
    self.postMessage({ id, error: String(err) });
  }
};`;

function serve() {
  writeFileSync(path.join(WORK, "index.html"), PAGE);
  writeFileSync(path.join(WORK, "worker.js"), WORKER);
  const types = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
  const server = createServer((req, res) => {
    const file = path.join(WORK, decodeURIComponent(new URL(req.url, "http://x").pathname));
    if (!file.startsWith(WORK) || !existsSync(file)) {
      res.writeHead(404).end();
      return;
    }
    res.writeHead(200, { "content-type": types[path.extname(file)] || "application/octet-stream" });
    res.end(readFileSync(file));
  });
  return new Promise((resolve) => server.listen(0, "127.0.0.1", () => resolve(server)));
}

async function main() {
  const files = process.argv.slice(2);
  if (files.length === 0) {
    const corpus = process.env.JBLOCK_HEAP_CORPUS || path.join(os.homedir(), ".cache/jblock-heap-corpus");
    files.push(path.join(corpus, "corpus-512m.hprof"), path.join(corpus, "corpus-2048m.hprof"));
  }
  for (const f of files) if (!existsSync(f)) throw new Error(`missing ${f} (./scripts/capture-heap-dumps.sh corpus)`);
  mkdirSync(WORK, { recursive: true });
  buildVariants();
  const require = createRequire(path.join(PUPPETEER_DIR, "package.json"));
  const puppeteer = require("puppeteer-core");
  const server = await serve();
  const browser = await puppeteer.launch({ executablePath: CHROME, headless: true, args: ["--no-sandbox"] });
  const results = [];
  try {
    const page = await browser.newPage();
    await page.goto(`http://127.0.0.1:${server.address().port}/index.html`);
    await (await page.$("#f")).uploadFile(...files);
    const runBest = async (fileIndex, variant, chunk, method) => {
      let best = null;
      for (let i = 0; i < REPEAT; i++) {
        const r = await page.evaluate((a, b, c, d) => window.run(a, b, c, d), fileIndex, variant, chunk * MIB, method);
        if (r.error) throw new Error(`${variant} ${method}: ${r.error}`);
        if (r.res[3] !== 1) throw new Error(`${variant} ${method}: scan incomplete`);
        if (!best || r.ms < best.ms) best = r;
      }
      const bytes = best.res[0];
      const row = { file: path.basename(files[fileIndex]), variant, chunkMiB: chunk, method, ms: Math.round(best.ms), mbps: Math.round(bytes / 1e6 / (best.ms / 1000)) };
      results.push(row);
      console.log(`${row.file} ${variant} ${chunk} MiB ${method}: ${row.mbps} MB/s (${row.ms} ms)`);
    };
    // Full matrix on the first file; best combinations on the rest.
    for (const chunk of CHUNKS) await runBest(0, VARIANTS[0].name, chunk, "read-only");
    for (const v of VARIANTS) for (const chunk of CHUNKS) for (const method of ["sync", "async"]) await runBest(0, v.name, chunk, method);
    for (let fi = 1; fi < files.length; fi++) {
      await runBest(fi, VARIANTS[0].name, 16, "read-only");
      for (const v of VARIANTS) await runBest(fi, v.name, 16, "sync");
      await runBest(fi, "opt-3", 16, "async");
    }
  } finally {
    await browser.close();
    server.close();
  }
  const report = {
    generated_at: new Date().toISOString(),
    chrome: CHROME,
    variants: VARIANTS.map((v) => ({ name: v.name, opt: v.opt, simd: v.simd, wasm_bytes: v.bytes })),
    results,
  };
  mkdirSync(path.join(ROOT, "harness"), { recursive: true });
  writeFileSync(path.join(ROOT, "harness/bench-heap-scan.json"), JSON.stringify(report, null, 2) + "\n");
  console.log("\n| file | variant | chunk | method | MB/s |\n| --- | --- | --- | --- | --- |");
  for (const r of results) console.log(`| ${r.file} | ${r.variant} | ${r.chunkMiB} MiB | ${r.method} | ${r.mbps} |`);
  console.log("\nwasm sizes: " + report.variants.map((v) => `${v.name} ${v.wasm_bytes} B`).join(", "));
}

main().catch((e) => {
  console.error(e);
  process.exit(1);
});
