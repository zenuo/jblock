//! HPROF heap dumps in the CLI (feat-088): streaming summary, text / JSON.

use std::fs::File;
use std::io::{self, Read, Write};
use std::path::Path;

use std::io::BufReader;

use jblock_heap::gz::{is_gzip, parse_gzip_header, MemberReader};
use jblock_heap::hprof::scan_read;
use jblock_heap::summary::{HeapSummary, SummaryBuilder, SummaryOptions};

use super::{CliExit, CliOptions, OutputFormat, Section, Style};

/// Read size for the streaming scan (S2: 16 MiB chunks, feat-087).
const CHUNK: usize = 16 << 20;

const MAGIC: &[u8] = b"JAVA PROFILE ";

fn read_head(mut r: impl Read, n: usize) -> io::Result<Vec<u8>> {
    let mut head = Vec::with_capacity(n);
    r.by_ref().take(n as u64).read_to_end(&mut head)?;
    Ok(head)
}

/// Whether `path` is an HPROF dump, plain or gzip-compressed (feat-089).
pub fn is_hprof_file(path: &Path) -> io::Result<bool> {
    let head = read_head(File::open(path)?, MAGIC.len())?;
    if is_gzip(&head) {
        let inner = read_head(MemberReader::new(BufReader::new(File::open(path)?)), MAGIC.len());
        return Ok(inner.map(|h| h == MAGIC).unwrap_or(false));
    }
    Ok(head == MAGIC)
}

/// How a gzip-compressed dump was stored.
pub struct GzInfo {
    pub compressed_bytes: u64,
    pub members: usize,
    pub hotspot_block_size: Option<u32>,
}

pub fn summarize_file(path: &Path) -> io::Result<(HeapSummary, Option<GzInfo>)> {
    let mut builder = SummaryBuilder::new(SummaryOptions::default());
    let head = read_head(File::open(path)?, 4096)?;
    if !is_gzip(&head) {
        let outcome = scan_read(File::open(path)?, CHUNK, &mut builder)?;
        return Ok((builder.finish(&outcome), None));
    }
    let file = File::open(path)?;
    let compressed_bytes = file.metadata()?.len();
    let mut reader = MemberReader::new(BufReader::with_capacity(1 << 20, file));
    let outcome = scan_read(&mut reader, CHUNK, &mut builder)?;
    let info = GzInfo {
        compressed_bytes,
        members: reader.members().len(),
        hotspot_block_size: parse_gzip_header(&head).and_then(|h| h.hotspot_block_size),
    };
    Ok((builder.finish(&outcome), Some(info)))
}

/// Heap sections shown when the user did not pass `--section`.
fn heap_sections(opts: &CliOptions) -> Vec<Section> {
    if opts.sections == Section::defaults() {
        vec![Section::Summary, Section::Histogram, Section::Arrays, Section::Threads]
    } else {
        opts.sections.clone()
    }
}

pub fn run_heap<W: Write, E: Write>(opts: &CliOptions, out: &mut W, err: &mut E) -> CliExit {
    let mut summaries = Vec::with_capacity(opts.files.len());
    let mut exit = CliExit::Ok;
    for path in &opts.files {
        let label = path.display().to_string();
        let (summary, gz) = match summarize_file(path) {
            Ok(s) => s,
            Err(e) => {
                let _ = writeln!(err, "error: failed to read {label}: {e}");
                return CliExit::Usage;
            }
        };
        if summary.totals.objects == 0 && summary.error.is_some() {
            let _ = writeln!(err, "error: {label}: {}", summary.error.as_deref().unwrap_or(""));
            return CliExit::BadDump;
        }
        if let Some(e) = &summary.error {
            let _ = writeln!(err, "warning: {label}: {e}; results cover the part before it");
            exit = CliExit::Problems;
        } else if let Some(t) = &summary.truncated {
            let _ = writeln!(
                err,
                "warning: {label} is truncated at byte {} ({}); results cover the readable part",
                group(t.offset),
                t.context
            );
            exit = CliExit::Problems;
        }
        summaries.push((label, summary, gz));
    }
    if opts.quiet {
        return exit;
    }
    let written = match opts.output {
        OutputFormat::Json => {
            let r = if summaries.len() == 1 {
                serde_json::to_writer_pretty(&mut *out, &summaries[0].1)
            } else {
                let all: Vec<&HeapSummary> = summaries.iter().map(|(_, s, _)| s).collect();
                serde_json::to_writer_pretty(&mut *out, &all)
            };
            r.map_err(io::Error::from).and_then(|()| writeln!(out))
        }
        OutputFormat::Text => {
            let style = Style::from_opts(opts);
            let text: String = summaries
                .iter()
                .map(|(label, s, gz)| render_heap_text(s, gz.as_ref(), label, opts, &style))
                .collect::<Vec<_>>()
                .join("\n");
            write!(out, "{text}")
        }
    };
    if let Err(e) = written {
        let _ = writeln!(err, "error: write failed: {e}");
        return CliExit::Usage;
    }
    exit
}

/// `1234567` → `1,234,567`.
fn group(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().enumerate() {
        if i > 0 && (s.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    out
}

pub fn fmt_bytes(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else if v >= 100.0 {
        format!("{v:.0} {}", UNITS[u])
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

/// Epoch milliseconds → `2026-12-09 13:18:56 UTC` (Howard Hinnant's civil_from_days).
fn utc(ms: u64) -> String {
    let secs = ms / 1000;
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02} {:02}:{:02}:{:02} UTC", rem / 3600, rem % 3600 / 60, rem % 60)
}

fn kebab<T: serde::Serialize>(v: &T) -> String {
    serde_json::to_value(v).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

pub fn render_heap_text(s: &HeapSummary, gz: Option<&GzInfo>, label: &str, opts: &CliOptions, style: &Style) -> String {
    let sections = heap_sections(opts);
    let mut o = String::new();
    let version = match s.version {
        jblock_heap::hprof::Version::V101 => "1.0.1",
        jblock_heap::hprof::Version::V102 => "1.0.2",
        jblock_heap::hprof::Version::V103 => "1.0.3 (Android)",
    };
    o += &format!("{}  {label}\n", style.bold("HEAP DUMP"));
    o += &format!(
        "HPROF {version} · {}-byte ids · dumped {} · {}\n",
        s.id_size,
        utc(s.timestamp_ms),
        fmt_bytes(s.file_bytes)
    );
    if let Some(g) = gz {
        let layout = match g.hotspot_block_size {
            Some(b) => format!("HotSpot -gz blocks of {}", fmt_bytes(b as u64)),
            None => "gzip".to_string(),
        };
        o += &format!("compressed: {} · {layout} · {} member(s)\n", fmt_bytes(g.compressed_bytes), group(g.members as u64));
    }
    if let Some(e) = &s.error {
        o += &format!("{} stopped early: {e}\n", style.sev_mark("warning"));
    } else if let Some(t) = &s.truncated {
        o += &format!(
            "{} truncated at byte {} ({}): results cover the readable part\n",
            style.sev_mark("warning"),
            group(t.offset),
            t.context
        );
    }

    if sections.contains(&Section::Summary) {
        let t = &s.totals;
        let m = &s.size_model;
        o += &format!("\n{}\n", style.bold("SUMMARY"));
        o += &format!(
            "  Objects        {:<12} {} instances · {} object arrays · {} primitive arrays · {} classes\n",
            group(t.objects),
            group(t.instances),
            group(t.object_arrays),
            group(t.primitive_arrays),
            group(t.classes)
        );
        o += &format!(
            "  Shallow heap   {:<12} {} ({}) · {} B headers · {} B references\n",
            fmt_bytes(t.shallow_bytes),
            if m.compressed_oops { "compressed oops" } else { "uncompressed oops" },
            if m.inferred { "inferred" } else { "forced" },
            m.object_header,
            m.reference
        );
        let roots: Vec<String> = s.roots.iter().map(|r| format!("{} {}", kebab(&r.kind), group(r.count))).collect();
        o += &format!("  GC roots       {:<12} {}\n", group(t.gc_roots), roots.join(" · "));
        o += &format!("  Threads        {}\n", s.threads.len());
    }

    if sections.contains(&Section::Histogram) {
        let n = opts.limit.unwrap_or(20).min(s.histogram.len());
        o += &format!("\n{}  top {n} of {} by shallow size\n", style.bold("CLASS HISTOGRAM"), group(s.histogram.len() as u64));
        o += &format!("  {:>12}  {:>10}  {:>6}  Class\n", "Instances", "Shallow", "%");
        for r in &s.histogram[..n] {
            let pct = if s.totals.shallow_bytes > 0 { 100.0 * r.shallow_bytes as f64 / s.totals.shallow_bytes as f64 } else { 0.0 };
            o += &format!("  {:>12}  {:>10}  {:>5.1}%  {}\n", group(r.count), fmt_bytes(r.shallow_bytes), pct, r.class_name);
        }
    }

    if sections.contains(&Section::Arrays) && !s.largest_arrays.is_empty() {
        let n = opts.limit.unwrap_or(10).min(s.largest_arrays.len());
        let rows = &s.largest_arrays[..n];
        let w = rows.iter().map(|a| a.class_name.chars().count()).max().unwrap_or(5).clamp(5, 60);
        o += &format!("\n{}  top {n}\n", style.bold("LARGEST ARRAYS"));
        o += &format!("  {:>12}  {:>10}  {:<w$}  Object\n", "Length", "Shallow", "Array");
        for a in rows {
            o += &format!("  {:>12}  {:>10}  {:<w$}  0x{:x}\n", group(a.length as u64), fmt_bytes(a.shallow_bytes), a.class_name, a.object_id);
        }
    }

    if sections.contains(&Section::Threads) && !s.threads.is_empty() {
        let shown = opts.limit.unwrap_or(usize::MAX).min(s.threads.len());
        o += &format!("\n{}  {}{}\n", style.bold("THREADS"), s.threads.len(), if opts.verbose { "" } else { "  (top 5 frames each; -v for all)" });
        for t in &s.threads[..shown] {
            o += &format!(
                "  serial {} · object 0x{:x} · {} frames · {} local refs\n",
                t.serial,
                t.object_id,
                t.frames.len(),
                t.local_roots
            );
            let frames = if opts.verbose { t.frames.len() } else { t.frames.len().min(5) };
            for f in &t.frames[..frames] {
                let loc = match (&f.source_file, f.line) {
                    (_, -3) => "Native Method".to_string(),
                    (Some(file), line) if line > 0 => format!("{file}:{line}"),
                    (Some(file), _) => file.clone(),
                    (None, _) => "Unknown Source".to_string(),
                };
                o += &format!("      at {}.{}({loc})\n", f.class_name, f.method);
            }
            if frames < t.frames.len() {
                o += &format!("      … {} more\n", t.frames.len() - frames);
            }
        }
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heap_cli_formatting_helpers() {
        assert_eq!(group(0), "0");
        assert_eq!(group(1234567), "1,234,567");
        assert_eq!(fmt_bytes(512), "512 B");
        assert_eq!(fmt_bytes(2_401_384), "2.3 MB");
        assert_eq!(fmt_bytes(2_635_575_885), "2.5 GB");
        assert_eq!(utc(0), "1970-01-01 00:00:00 UTC");
        assert_eq!(utc(1_796_822_340_297), "2026-12-09 13:19:00 UTC");
    }
}
