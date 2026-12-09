/** Number formatting for the heap dump views (feat-090). Pure functions; Node-testable. */

import type { FrameInfo } from "./heapTypes";

/** Bytes → `512 B`, `1.5 KB`, `2.3 MB`, `1.91 GB`. */
export function formatBytes(n: number | null | undefined): string {
  if (n == null || !Number.isFinite(n)) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = n;
  let u = 0;
  while (Math.abs(v) >= 1024 && u < units.length - 1) {
    v /= 1024;
    u++;
  }
  const digits = u === 0 || Math.abs(v) >= 100 ? 0 : Math.abs(v) >= 10 ? 1 : 2;
  return `${v.toFixed(digits)} ${units[u]}`;
}

const COUNT = new Intl.NumberFormat("en-US");

/** `1234567` → `1,234,567`. */
export function formatCount(n: number): string {
  return COUNT.format(n);
}

/** Object ids are heap addresses: show them like jstack / MAT do. */
export function formatObjectId(id: number): string {
  return `0x${id.toString(16)}`;
}

export function formatShare(part: number, total: number): string {
  if (total <= 0) return "—";
  const pct = (100 * part) / total;
  return pct > 0 && pct < 0.1 ? "<0.1%" : `${pct.toFixed(1)}%`;
}

/** `jdk.internal.misc.Unsafe.park(Native Method)` style location; labels are localized. */
export function frameLocation(f: FrameInfo, labels: { native: string; unknown: string }): string {
  if (f.line === -3) return labels.native;
  if (f.source_file && f.line > 0) return `${f.source_file}:${f.line}`;
  return f.source_file ?? labels.unknown;
}
