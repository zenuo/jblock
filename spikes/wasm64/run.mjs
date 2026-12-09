#!/usr/bin/env node
// S1 runner (feat-084): load pkg32 / pkg64 in headless Chrome workers, report
// pointer width, > 4 GiB allocation and timings. See spikes/wasm64/README.md.
import { createRequire } from "node:module";
import { createServer } from "node:http";
import { existsSync, readFileSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const DIR = path.dirname(fileURLToPath(import.meta.url));
const require = createRequire(path.join(process.env.JBLOCK_PUPPETEER_DIR || "/tmp/jblock-browser", "package.json"));
const puppeteer = require("puppeteer-core");

const WORKER = `self.onmessage = async (e) => {
  try { await run(e); } catch (err) { self.postMessage({ pkg: e.data.pkg, error: String(err), stack: String(err && err.stack) }); }
};
async function run(e) {
  const { pkg, mib } = e.data;
  const m = await import("./" + pkg + "/wasm64_spike.js");
  await m.default();
  const out = { pkg, bits: m.pointer_bits() };
  const t = (f) => { const s = performance.now(); const r = f(); return [Math.round(performance.now() - s), r]; };
  [out.chase_ms] = t(() => m.chase(1 << 25, 50_000_000));
  [out.scan_ms] = t(() => m.sum_scan(1 << 26, 4));
  try { [out.touch_ms, out.touch_sum] = t(() => m.touch(mib)); }
  catch (err) { out.touch_error = String(err); }
  if (e.data.many) out.total_mib_in_256_mib_buffers = m.touch_many(e.data.many, 256);
  self.postMessage(out);
}`;
const PAGE = "<!doctype html><title>S1</title>";

const server = createServer((req, res) => {
  const url = new URL(req.url, "http://x").pathname;
  if (url === "/" || url === "/index.html") return res.writeHead(200, { "content-type": "text/html" }).end(PAGE);
  if (url === "/worker.js") return res.writeHead(200, { "content-type": "text/javascript" }).end(WORKER);
  const file = path.join(DIR, url);
  if (!file.startsWith(DIR) || !existsSync(file)) return res.writeHead(404).end();
  const type = file.endsWith(".js") ? "text/javascript" : file.endsWith(".wasm") ? "application/wasm" : "text/plain";
  res.writeHead(200, { "content-type": type }).end(readFileSync(file));
}).listen(0, "127.0.0.1");
await new Promise((r) => server.on("listening", r));

const firefox = process.env.BROWSER === "firefox";
const browser = await puppeteer.launch(
  firefox
    ? { browser: "firefox", executablePath: process.env.FIREFOX || "/usr/bin/firefox", headless: true }
    : { executablePath: process.env.CHROME || "/usr/bin/google-chrome", headless: true, args: ["--no-sandbox"] },
);
try {
  const page = await browser.newPage();
  await page.goto(`http://127.0.0.1:${server.address().port}/`);
  console.log(await browser.version());
  const cases = process.env.CASES
    ? process.env.CASES.split(",").map((c) => { const [p, m] = c.split(":"); return [p, Number(m)]; })
    : [["pkg32", 3072], ["pkg32", 5120], ["pkg64", 5120], ["pkg64", 12288]];
  for (const [pkg, mib] of cases) {
    const result = await page.evaluate(
      (p, m, MANY) =>
        new Promise((resolve) => {
          const w = new Worker("./worker.js", { type: "module" });
          w.onmessage = (e) => { resolve(e.data); w.terminate(); };
          w.onerror = (e) => { resolve({ pkg: p, error: String(e.message || e.type), file: e.filename, line: e.lineno }); w.terminate(); };
          w.postMessage({ pkg: p, mib: m, many: MANY });
        }),
      pkg,
      mib,
      Number(process.env.MANY ?? 64),
    );
    console.log(JSON.stringify(result), `(touch ${mib} MiB)`);
  }
} finally {
  await browser.close();
  server.close();
}
