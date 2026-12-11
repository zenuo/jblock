//! HPROF heap dumps in the CLI: streaming summary (feat-088), dominator tree,
//! retained sizes by class and paths to GC roots (feat-094); text / JSON.

use std::collections::HashMap;
use std::fs::File;
use std::io::{self, BufReader, Read, Write};
use std::path::Path;

use jblock_heap::dominator::{compute_dominators, AnalysisOptions};
use jblock_heap::gz::{is_gzip, parse_gzip_header, GzInfo, GzReadAt, Member, MemberReader};
use jblock_heap::hprof::scan_read;
use jblock_heap::index::{build_index, IndexOptions};
use jblock_heap::inspect::thread_name;
use jblock_heap::report::{
    analysis_summary, dominator_page, path_to_root, retained_by_class, AnalysisSummary, ObjectRow, PathStep, RetainedRow,
};
use jblock_heap::source::{BlockCache, FileSource, ReadAt};
use jblock_heap::suspects::{leak_suspects, StackReason, SuspectKind, SuspectStack, SuspectsReport, DEFAULT_THRESHOLD_PERCENT, FULL_STACK_SUSPECTS};
use jblock_heap::threadleaks::{thread_leaks, ExecutorKind, ThreadLeakReport};
use jblock_heap::threads::{thread_details, thread_overview, ThreadDetails, ThreadRow};
use jblock_heap::summary::{HeapSummary, SummaryBuilder, SummaryOptions};

use super::{CliExit, CliOptions, OutputFormat, Section, Style};

/// Dominator / retained rows in JSON output unless `-n` says otherwise.
const JSON_ROWS: usize = 200;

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

/// How the dump is stored on disk; the member table allows random access to
/// HotSpot `-gz` dumps.
pub struct Storage {
    pub gz: Option<GzInfo>,
    members: Vec<Member>,
}

pub fn summarize_file(path: &Path) -> io::Result<(HeapSummary, Storage)> {
    let mut builder = SummaryBuilder::new(SummaryOptions::default());
    let head = read_head(File::open(path)?, 4096)?;
    if !is_gzip(&head) {
        let outcome = scan_read(File::open(path)?, CHUNK, &mut builder)?;
        return Ok((builder.finish(&outcome), Storage { gz: None, members: Vec::new() }));
    }
    let file = File::open(path)?;
    let compressed_bytes = file.metadata()?.len();
    let mut reader = MemberReader::new(BufReader::with_capacity(1 << 20, file));
    let outcome = scan_read(&mut reader, CHUNK, &mut builder)?;
    let info = GzInfo {
        compressed_bytes,
        members: reader.members().len() as u64,
        hotspot_block_size: parse_gzip_header(&head).and_then(|h| h.hotspot_block_size),
    };
    let members = reader.members().to_vec();
    Ok((builder.finish(&outcome), Storage { gz: Some(info), members }))
}

/// Results of the dominator analysis (feat-094).
#[derive(serde::Serialize)]
pub struct HeapAnalysis {
    pub summary: AnalysisSummary,
    pub dominators: Vec<ObjectRow>,
    pub retained: Vec<RetainedRow>,
    /// `--path`: the requested object and its path (`None` = not reachable / unknown id).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<PathResult>,
    /// Thread serial → `Thread.name`.
    pub thread_names: HashMap<u32, String>,
    /// Thread overview (feat-098), largest retained first.
    pub threads: Vec<ThreadRow>,
    /// Leak Suspects (feat-099).
    pub suspects: SuspectsReport,
    /// Thread-leak analysis (feat-100).
    pub thread_leaks: ThreadLeakReport,
    /// Frames with their locals: every thread in JSON, the shown ones with `-v`.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub thread_details: Vec<ThreadDetails>,
}

/// One dump in `-j` output, fields in this order: the web page recognizes a
/// heap report (feat-102) by `generator` and `version` at the start.
#[derive(serde::Serialize)]
struct HeapJson<'a> {
    generator: &'a str,
    #[serde(flatten)]
    summary: &'a HeapSummary,
    compressed: Option<&'a GzInfo>,
    #[serde(skip_serializing_if = "Option::is_none")]
    analysis: Option<&'a HeapAnalysis>,
}

#[derive(serde::Serialize)]
pub struct PathResult {
    pub object: String,
    pub steps: Option<Vec<PathStep>>,
}

/// Parse `0x7f3a…` or decimal object ids.
fn parse_object_id(s: &str) -> Option<u64> {
    let t = s.trim();
    match t.strip_prefix("0x").or_else(|| t.strip_prefix("0X")) {
        Some(hex) => u64::from_str_radix(hex, 16).ok(),
        None => t.parse().ok(),
    }
}

/// Random-access source for field names / strings, if the storage allows it.
fn random_access(path: &Path, storage: &Storage, size: u64) -> Option<Box<dyn ReadAt>> {
    let file = FileSource::open(path).ok()?;
    if storage.gz.is_none() {
        return Some(Box::new(BlockCache::new(file, 64 << 10, 256)));
    }
    GzReadAt::new(file, storage.members.clone(), size, 16).ok().map(|g| Box::new(g) as Box<dyn ReadAt>)
}

/// Reborrow the optional source for one call (the trait-object lifetime must
/// shrink, which `as_deref_mut` cannot do through `Option<&mut _>`).
fn reborrow(src: &mut Option<Box<dyn ReadAt>>) -> Option<&mut dyn ReadAt> {
    src.as_mut().map(|b| &mut **b as &mut dyn ReadAt)
}

/// Build the object index and dominator tree (two more passes over the dump).
pub fn analyze_file(path: &Path, storage: &Storage, summary: &HeapSummary, opts: &CliOptions) -> Result<HeapAnalysis, String> {
    let gz = storage.gz.is_some();
    let ix = build_index(
        |v| {
            if gz {
                scan_read(MemberReader::new(BufReader::with_capacity(1 << 20, File::open(path)?)), CHUNK, v)
            } else {
                scan_read(File::open(path)?, CHUNK, v)
            }
        },
        &IndexOptions { expected_objects: Some(summary.totals.objects), ..IndexOptions::default() },
    )
    .map_err(|e| e.to_string())?;
    let dt = compute_dominators(&ix, AnalysisOptions { keep_unreachable: opts.keep_unreachable }).map_err(|e| e.to_string())?;
    let mut src = random_access(path, storage, summary.file_bytes);
    // JSON is also the web page's report format for dumps too big for the
    // browser: more rows by default, and every thread's frames.
    let json = opts.output == OutputFormat::Json;
    let limit = opts.limit.unwrap_or(if json { JSON_ROWS } else { 20 }) as u32;
    let dominators = dominator_page(&ix, &dt, reborrow(&mut src), None, 0, limit).rows;
    let retained = retained_by_class(&ix, &dt).into_iter().take(limit as usize).collect();
    let path_result = opts.heap_path.as_deref().map(|raw| PathResult {
        object: raw.to_string(),
        steps: parse_object_id(raw).and_then(|id| ix.ids.index_of(id)).and_then(|i| path_to_root(&ix, &dt, reborrow(&mut src), i)),
    });
    let mut thread_names = HashMap::new();
    if let Some(s) = reborrow(&mut src) {
        for t in &summary.threads {
            if let Some(name) = ix.ids.index_of(t.object_id).and_then(|i| thread_name(&ix, s, i)) {
                thread_names.insert(t.serial, name);
            }
        }
    }
    let threads = thread_overview(&ix, &dt, reborrow(&mut src));
    let thread_details = if json {
        threads.iter().map(|t| thread_details(&ix, &dt, reborrow(&mut src), t.index)).collect()
    } else if opts.verbose {
        threads.iter().take(opts.limit.unwrap_or(usize::MAX)).map(|t| thread_details(&ix, &dt, reborrow(&mut src), t.index)).collect()
    } else {
        Vec::new()
    };
    let suspects = leak_suspects(&ix, &dt, reborrow(&mut src), opts.suspect_threshold.unwrap_or(DEFAULT_THRESHOLD_PERCENT));
    let leaks = thread_leaks(&ix, &dt, reborrow(&mut src), &threads);
    Ok(HeapAnalysis {
        summary: analysis_summary(&ix, &dt),
        dominators,
        retained,
        path: path_result,
        thread_names,
        threads,
        suspects,
        thread_leaks: leaks,
        thread_details,
    })
}

/// Heap sections shown when the user did not pass `--section`.
fn heap_sections(opts: &CliOptions) -> Vec<Section> {
    if opts.sections == Section::defaults() {
        vec![
            Section::Summary,
            Section::Suspects,
            Section::Histogram,
            Section::Retained,
            Section::Dominators,
            Section::Arrays,
            Section::Threads,
            Section::ThreadLeaks,
        ]
    } else {
        opts.sections.clone()
    }
}

/// The dominator analysis costs two more passes and ~58 B/object; run it only
/// when something shows its results.
fn wants_analysis(opts: &CliOptions) -> bool {
    let s = heap_sections(opts);
    [Section::Suspects, Section::Dominators, Section::Retained, Section::Threads, Section::ThreadLeaks].iter().any(|x| s.contains(x)) || opts.heap_path.is_some()
}

pub fn run_heap<W: Write, E: Write>(opts: &CliOptions, out: &mut W, err: &mut E) -> CliExit {
    let mut summaries = Vec::with_capacity(opts.files.len());
    let mut exit = CliExit::Ok;
    for path in &opts.files {
        let label = path.display().to_string();
        let (summary, storage) = match summarize_file(path) {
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
        let analysis = if wants_analysis(opts) && summary.totals.objects > 0 {
            match analyze_file(path, &storage, &summary, opts) {
                Ok(a) => Some(a),
                Err(e) => {
                    let _ = writeln!(err, "warning: {label}: dominator analysis failed: {e}");
                    exit = CliExit::Problems;
                    None
                }
            }
        } else {
            None
        };
        if let Some(p) = analysis.as_ref().and_then(|a| a.path.as_ref()) {
            if p.steps.is_none() {
                let _ = writeln!(err, "warning: {label}: object {} is not in the dump or not reachable from a GC root", p.object);
                exit = CliExit::Problems;
            }
        }
        summaries.push((label, summary, storage.gz, analysis));
    }
    if opts.quiet {
        return exit;
    }
    let written = match opts.output {
        OutputFormat::Json => {
            let generator = format!("jblock {}", env!("CARGO_PKG_VERSION"));
            let docs: Vec<HeapJson> = summaries
                .iter()
                .map(|(_, s, gz, a)| HeapJson { generator: &generator, summary: s, compressed: gz.as_ref(), analysis: a.as_ref() })
                .collect();
            let r = if docs.len() == 1 {
                serde_json::to_writer_pretty(&mut *out, &docs[0])
            } else {
                serde_json::to_writer_pretty(&mut *out, &docs)
            };
            r.map_err(io::Error::from).and_then(|()| writeln!(out))
        }
        OutputFormat::Text => {
            let style = Style::from_opts(opts);
            let text: String = summaries
                .iter()
                .map(|(label, s, gz, a)| render_heap_text(s, gz.as_ref(), a.as_ref(), label, opts, &style))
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

fn object_label(r: &ObjectRow) -> String {
    match &r.label {
        Some(l) if r.class_name == "java.lang.Class" => format!("class {l}"),
        Some(l) => format!("{} \"{}\"", r.class_name, l.replace('\n', "\\n")),
        None => r.class_name.clone(),
    }
}

/// MAT's names for stack roots: `<java local>`, `<jni local>`, …
fn local_kind(k: jblock_heap::hprof::RootKind) -> &'static str {
    use jblock_heap::hprof::RootKind::*;
    match k {
        JavaFrame => "java local",
        JniLocal => "jni local",
        NativeStack => "native stack",
        ThreadBlock => "thread block",
        _ => "root",
    }
}

fn frame_location(f: &jblock_heap::symbols::FrameInfo) -> String {
    match (&f.source_file, f.line) {
        (_, -3) => "Native Method".to_string(),
        (Some(file), line) if line > 0 => format!("{file}:{line}"),
        (Some(file), _) => file.clone(),
        (None, _) => "Unknown Source".to_string(),
    }
}

/// Thread overview (MAT's Thread Overview); `-v` adds frames with their locals.
fn render_thread_overview(o: &mut String, a: &HeapAnalysis, opts: &CliOptions, style: &Style) {
    let shown = opts.limit.unwrap_or(20).min(a.threads.len());
    *o += &format!(
        "\n{}  {} by retained size, top {shown}{}\n",
        style.bold("THREADS"),
        a.threads.len(),
        if opts.verbose { "" } else { "  (-v: frames with their local variables)" }
    );
    let total = a.summary.total_bytes;
    *o += &format!("  {:>6}  {:>10}  {:>8}  {:>13}  {:<13}  {:<6}  Name\n", "%", "Retained", "Shallow", "Largest local", "State", "Daemon");
    for t in &a.threads[..shown] {
        let state = t.state.map_or("—".to_string(), |s| kebab(&s).replace('-', "_").to_uppercase());
        let name = t.name.clone().unwrap_or_else(|| "?".into());
        let root = if t.serial.is_none() { "  (no thread root)" } else { "" };
        *o += &format!(
            "  {:>5.1}%  {:>10}  {:>8}  {:>13}  {:<13}  {:<6}  {name}  0x{:x}{root}\n",
            pct(t.retained_bytes, total),
            fmt_bytes(t.retained_bytes),
            fmt_bytes(t.shallow_bytes),
            if t.max_local_retained > 0 { fmt_bytes(t.max_local_retained) } else { "—".into() },
            state,
            match t.daemon {
                Some(true) => "daemon",
                Some(false) => "",
                None => "?",
            },
            t.object_id
        );
    }
    for d in &a.thread_details {
        *o += &format!("\n  {}  0x{:x}\n", d.thread.name.as_deref().unwrap_or("?"), d.thread.object_id);
        for f in &d.frames {
            if let Some(fr) = &f.frame {
                *o += &format!("      at {}.{}({})\n", fr.class_name, fr.method, frame_location(fr));
            }
            for l in &f.locals {
                *o += &local_line(l, total, "          ");
            }
        }
        for l in &d.other_locals {
            *o += &local_line(l, total, "      ");
        }
    }
}

/// `12.34%`, right-aligned for the metric columns on the left.
fn share(part: u64, total: u64) -> String {
    format!("{:.2}%", pct(part, total))
}

/// One line per hop of a path from a GC root (root first); retained size and
/// share of the heap on the left, the reference chain indented after them.
fn render_path_steps(o: &mut String, steps: &[PathStep], total: u64, indent: &str) {
    for (k, st) in steps.iter().enumerate() {
        let r = st.object.retained_bytes;
        let obj = format!("{}  0x{:x}", object_label(&st.object), st.object.object_id);
        let metrics = format!("{indent}{:>7}  {:>9}  ", share(r, total), fmt_bytes(r));
        if k == 0 {
            let kinds: Vec<String> = st.root_kinds.iter().map(kebab).collect();
            *o += &format!("{metrics}[{}] {obj}\n", kinds.join(", "));
        } else {
            *o += &format!("{metrics}{}↳ {} → {obj}\n", " ".repeat(k.min(12)), st.via.as_deref().unwrap_or("?"));
        }
    }
}

fn pct(part: u64, total: u64) -> f64 {
    if total > 0 {
        100.0 * part as f64 / total as f64
    } else {
        0.0
    }
}

/// A stack local: share and retained size first.
fn local_line(l: &jblock_heap::threads::LocalRow, total: u64, indent: &str) -> String {
    held_local_line(l, total, indent, false)
}

/// A stack local; `◀ suspect` when it is the one holding the suspect.
fn held_local_line(l: &jblock_heap::threads::LocalRow, total: u64, indent: &str, held: bool) -> String {
    format!(
        "{indent}{:>7}  {:>9}  <{}> {}  0x{:x}{}\n",
        share(l.object.retained_bytes, total),
        fmt_bytes(l.object.retained_bytes),
        local_kind(l.kind),
        object_label(&l.object),
        l.object.object_id,
        if held { "  ◀ suspect" } else { "" }
    )
}

/// Why a stack is shown with a suspect.
fn stack_reason(r: StackReason) -> &'static str {
    match r {
        StackReason::Suspect => "the suspect thread",
        StackReason::Path => "on the path from a GC root",
        StackReason::Local => "a local variable refers to the suspect",
    }
}

/// A thread's complete stack under a suspect; `▶` marks frames holding it.
fn render_suspect_stack(o: &mut String, st: &SuspectStack, total: u64, style: &Style) {
    let t = &st.thread;
    *o += &format!(
        "     {} {} 0x{:x} ({}) · {} frame(s){}\n",
        style.bold("stack of"),
        t.name.as_deref().unwrap_or("?"),
        t.object_id,
        stack_reason(st.reason),
        st.frames.len(),
        if st.marked.is_empty() { String::new() } else { format!(" · ▶ {} frame(s) hold the suspect", st.marked.len()) }
    );
    if st.frames.is_empty() {
        *o += "       (no stack trace: the thread is not running)\n";
    }
    for f in &st.frames {
        let mark = if st.marked.contains(&f.depth) { "▶" } else { " " };
        let at = f.frame.as_ref().map_or("?".to_string(), |fr| format!("{}.{}({})", fr.class_name, fr.method, frame_location(fr)));
        *o += &format!("     {mark} at {at}\n");
        for l in &f.locals {
            *o += &held_local_line(l, total, "         ", st.held.contains(&l.object.index));
        }
    }
    for l in &st.other_locals {
        *o += &held_local_line(l, total, "       ", true);
    }
}

/// Leak Suspects, as in Eclipse MAT's report: one paragraph per suspect, the
/// share and size first; the largest suspects with complete thread stacks.
fn render_suspects(o: &mut String, r: &SuspectsReport, style: &Style) {
    *o += &format!(
        "\n{}  {} retaining more than {}% of the heap ({})\n",
        style.bold("LEAK SUSPECTS"),
        r.suspects.len(),
        r.threshold_percent,
        fmt_bytes(r.threshold_bytes)
    );
    if r.suspects.is_empty() {
        *o += "  none\n";
    }
    let total = r.total_bytes;
    for (n, s) in r.suspects.iter().enumerate() {
        let loader = s.loader.as_ref().map_or("<bootstrap>".to_string(), |l| format!("{} 0x{:x}", l.class_name, l.object_id));
        let what = match s.kind {
            SuspectKind::Class => format!("{} instances of {}, loaded by {loader}", group(s.count), s.class_name),
            SuspectKind::Thread => format!(
                "thread {} ({} 0x{:x}) with its local variables",
                s.thread.as_ref().and_then(|t| t.thread.name.as_deref()).unwrap_or("?"),
                s.class_name,
                s.subject.object_id
            ),
            SuspectKind::Object => format!("{}  0x{:x}, loaded by {loader}", object_label(&s.subject), s.subject.object_id),
        };
        let head = format!("{}. {:>7}  {:>9}", n + 1, share(s.retained_bytes, total), fmt_bytes(s.retained_bytes));
        *o += &format!("\n  {}  {what}\n", style.bold(&head));
        if let Some(a) = &s.accumulation {
            let verb = if s.kind == SuspectKind::Class { "most are referenced from" } else { "accumulated in" };
            *o += &format!(
                "     {verb}  {}  {}  {}  0x{:x}\n",
                share(a.retained_bytes, total),
                fmt_bytes(a.retained_bytes),
                object_label(a),
                a.object_id
            );
        }
        if !s.consumers.is_empty() {
            let top: Vec<String> = s.consumers.iter().take(3).map(|c| format!("{} {} ×{}", fmt_bytes(c.shallow_bytes), c.class_name, group(c.objects))).collect();
            *o += &format!("     holds  {}\n", top.join(" · "));
        }
        if !s.stacks.is_empty() {
            for st in &s.stacks {
                render_suspect_stack(o, st, total, style);
            }
        } else if let Some(t) = &s.thread {
            for f in &t.frames {
                if let Some(fr) = &f.frame {
                    *o += &format!("     at {}.{}({})\n", fr.class_name, fr.method, frame_location(fr));
                }
                for l in &f.locals {
                    *o += &local_line(l, total, "         ");
                }
            }
        } else if n < FULL_STACK_SUSPECTS {
            *o += "     no thread stack refers to it: see the path from a GC root\n";
        }
        if !s.path.is_empty() {
            *o += "     path from a GC root:\n";
            render_path_steps(o, &s.path, total, "       ");
        }
    }
}

/// Title and fix of a thread-leak rule (HT01–HT05, design doc §4.5).
fn thread_rule_text(rule: &str) -> (&'static str, &'static str) {
    match rule {
        "HT01" => (
            "executors no longer referenced by the application (orphaned)",
            "keep one shared executor, or close it when done (try-with-resources on JDK 19+, shutdown() in finally)",
        ),
        "HT02" => ("a new thread pool per call", "create the pool once and reuse it; do not call Executors.new… per request"),
        "HT03" => ("many idle threads of one name template", "lower the pool size / keep-alive, or allowCoreThreadTimeOut(true)"),
        "HT04" => ("stale ThreadLocal entries (key collected, value still held)", "call ThreadLocal.remove() when done, especially on pooled threads"),
        "HT05" => ("a thread's stack locals keep much of the heap alive", "check the frames below; process data in chunks or drop references early"),
        _ => ("", ""),
    }
}

/// `bytes=123;share_pct=2.5` → `bytes 123 B · share 2.5%`.
fn humanize_heap_detail(detail: &str) -> String {
    detail
        .split(';')
        .filter_map(|kv| kv.split_once('='))
        .map(|(k, v)| match (k, k.strip_suffix("_pct")) {
            ("bytes", _) => format!("retained {}", v.parse().map_or_else(|_| v.to_string(), fmt_bytes)),
            (_, Some(base)) => format!("{} {v}%", base.replace('_', " ")),
            _ => format!("{} {v}", k.replace('_', " ")),
        })
        .collect::<Vec<_>>()
        .join(" · ")
}

/// Thread-leak findings, name templates, executors and ThreadLocals (feat-100).
fn render_thread_leaks(o: &mut String, r: &ThreadLeakReport, opts: &CliOptions, style: &Style) {
    let limit = opts.limit.unwrap_or(10);
    *o += &format!("\n{}  {} finding(s)\n", style.bold("THREAD LEAKS"), r.findings.len());
    if !r.fields_read {
        *o += "  (the dump could not be re-read: executors and ThreadLocals are unknown)\n";
    }
    if r.findings.is_empty() {
        *o += "  ✓ no thread-leak problems found\n";
    }
    for f in &r.findings {
        let (title, fix) = thread_rule_text(&f.rule);
        // Share of the heap and retained size first, when the rule has them.
        let kv = |key: &str| f.detail.split(';').filter_map(|p| p.split_once('=')).find(|(k, _)| *k == key).map(|(_, v)| v.to_string());
        let share = kv("share_pct").map_or(String::new(), |v| format!("{v}%"));
        let bytes = kv("bytes").and_then(|v| v.parse().ok()).map_or(String::new(), fmt_bytes);
        *o += &format!(
            "  {} {} {:<8} {share:>7}  {bytes:>9}  {title}\n      {}\n",
            style.sev_mark(&f.severity),
            f.rule,
            f.severity,
            humanize_heap_detail(&f.detail)
        );
        if !f.threads.is_empty() {
            *o += &format!("      threads: {}\n", f.threads.join(", "));
        }
        *o += &format!("      fix: {fix}\n");
    }
    if !r.templates.is_empty() {
        *o += &format!("\n  {}\n", style.bold("Thread name templates"));
        *o += &format!("  {:>10}  {:>7}  {:>5}  {:>5}  {:>9}  {:>8}  Template\n", "Retained", "Threads", "Idle", "Pools", "Executors", "Orphaned");
        for t in r.templates.iter().take(limit) {
            *o += &format!(
                "  {:>10}  {:>7}  {:>5}  {:>5}  {:>9}  {:>8}  {}\n",
                fmt_bytes(t.retained_bytes),
                t.threads,
                t.idle,
                t.first_numbers,
                t.executors,
                t.orphaned_executors,
                t.template
            );
        }
    }
    if !r.executors.is_empty() {
        let orphaned = r.executors.iter().filter(|e| e.orphaned).count();
        *o += &format!("\n  {}  {} ({orphaned} orphaned)\n", style.bold("Executors"), r.executors.len());
        for e in r.executors.iter().take(limit) {
            let kind = match e.kind {
                ExecutorKind::ThreadPool => "thread pool",
                ExecutorKind::ForkJoin => "fork-join",
                ExecutorKind::Timer => "timer",
            };
            *o += &format!(
                "  {:>10}  {:<8}  {:<11}  {} worker(s)  {}  0x{:x}  {}{}\n",
                fmt_bytes(e.workers_retained_bytes),
                if e.orphaned { "ORPHANED" } else { "" },
                kind,
                e.workers,
                e.executor.class_name,
                e.executor.object_id,
                e.worker_names.join(", "),
                e.thread_factory.as_deref().map_or(String::new(), |f| format!("  factory {f}"))
            );
        }
    }
    let tl = &r.thread_locals;
    if tl.entries > 0 {
        *o += &format!(
            "\n  {}  {} values ({}) in {} threads · {} stale ({})\n",
            style.bold("ThreadLocals"),
            group(tl.entries as u64),
            fmt_bytes(tl.retained_bytes),
            tl.threads.len(),
            group(tl.stale_entries as u64),
            fmt_bytes(tl.stale_bytes)
        );
        for k in tl.keys.iter().take(limit) {
            let key = k.key.as_ref().map_or("(stale: key collected)".to_string(), |r| format!("{}  0x{:x}", r.class_name, r.object_id));
            *o += &format!(
                "  {:>10}  {:>5} value(s) in {:>4} thread(s)  {key}{}\n",
                fmt_bytes(k.retained_bytes),
                k.entries,
                k.threads,
                k.value_class.as_deref().map_or(String::new(), |c| format!("  → {c}"))
            );
        }
    }
}

fn render_analysis(o: &mut String, a: &HeapAnalysis, sections: &[Section], style: &Style) {
    let s = &a.summary;
    if sections.contains(&Section::Retained) && !a.retained.is_empty() {
        *o += &format!("\n{}  top {} by retained size (no double counting within a class)\n", style.bold("RETAINED BY CLASS"), a.retained.len());
        *o += &format!("  {:>6}  {:>10}  {:>10}  {:>12}  Class\n", "%", "Retained", "Shallow", "Objects");
        for r in &a.retained {
            let pct = pct(r.retained_bytes, s.total_bytes);
            *o += &format!("  {:>5.1}%  {:>10}  {:>10}  {:>12}  {}\n", pct, fmt_bytes(r.retained_bytes), fmt_bytes(r.shallow_bytes), group(r.count), r.class_name);
        }
    }
    if sections.contains(&Section::Dominators) {
        let unreachable = if s.keep_unreachable {
            format!("{} unreachable objects ({}) kept", group(s.unreachable_objects), fmt_bytes(s.unreachable_bytes))
        } else {
            format!("{} unreachable objects ({}) discarded", group(s.unreachable_objects), fmt_bytes(s.unreachable_bytes))
        };
        *o += &format!(
            "\n{}  top {} of {} top-level objects · analyzed heap {} · {unreachable}\n",
            style.bold("DOMINATOR TREE"),
            a.dominators.len(),
            group(s.top_level as u64),
            fmt_bytes(s.total_bytes)
        );
        *o += &format!("  {:>6}  {:>10}  {:>10}  {:>9}  Object\n", "%", "Retained", "Shallow", "Children");
        for r in &a.dominators {
            *o += &format!(
                "  {:>5.1}%  {:>10}  {:>10}  {:>9}  {}  0x{:x}\n",
                pct(r.retained_bytes, s.total_bytes),
                fmt_bytes(r.retained_bytes),
                fmt_bytes(r.shallow_bytes),
                group(r.children as u64),
                object_label(r),
                r.object_id
            );
        }
    }
    if let Some(p) = &a.path {
        *o += &format!("\n{}  {}\n", style.bold("PATH TO GC ROOT"), p.object);
        match &p.steps {
            None => *o += "  not in the dump, or not reachable from a GC root\n",
            Some(steps) => render_path_steps(o, steps, s.total_bytes, "  "),
        }
    }
}

pub fn render_heap_text(
    s: &HeapSummary,
    gz: Option<&GzInfo>,
    analysis: Option<&HeapAnalysis>,
    label: &str,
    opts: &CliOptions,
    style: &Style,
) -> String {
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
        o += &format!("compressed: {} · {layout} · {} member(s)\n", fmt_bytes(g.compressed_bytes), group(g.members));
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

    if let (true, Some(a)) = (sections.contains(&Section::Suspects), analysis) {
        render_suspects(&mut o, &a.suspects, style);
    }

    if sections.contains(&Section::Histogram) {
        let n = opts.limit.unwrap_or(20).min(s.histogram.len());
        o += &format!("\n{}  top {n} of {} by shallow size\n", style.bold("CLASS HISTOGRAM"), group(s.histogram.len() as u64));
        o += &format!("  {:>6}  {:>10}  {:>12}  Class\n", "%", "Shallow", "Instances");
        for r in &s.histogram[..n] {
            o += &format!("  {:>5.1}%  {:>10}  {:>12}  {}\n", pct(r.shallow_bytes, s.totals.shallow_bytes), fmt_bytes(r.shallow_bytes), group(r.count), r.class_name);
        }
    }

    if let Some(a) = analysis {
        render_analysis(&mut o, a, &sections, style);
    }

    if sections.contains(&Section::Arrays) && !s.largest_arrays.is_empty() {
        let n = opts.limit.unwrap_or(10).min(s.largest_arrays.len());
        let rows = &s.largest_arrays[..n];
        let w = rows.iter().map(|a| a.class_name.chars().count()).max().unwrap_or(5).clamp(5, 60);
        o += &format!("\n{}  top {n}\n", style.bold("LARGEST ARRAYS"));
        o += &format!("  {:>6}  {:>10}  {:>12}  {:<w$}  Object\n", "%", "Shallow", "Length", "Array");
        for a in rows {
            o += &format!(
                "  {:>5.1}%  {:>10}  {:>12}  {:<w$}  0x{:x}\n",
                pct(a.shallow_bytes, s.totals.shallow_bytes),
                fmt_bytes(a.shallow_bytes),
                group(a.length as u64),
                a.class_name,
                a.object_id
            );
        }
    }

    if let (true, Some(a)) = (sections.contains(&Section::ThreadLeaks), analysis) {
        render_thread_leaks(&mut o, &a.thread_leaks, opts, style);
    }

    if let (true, Some(a)) = (sections.contains(&Section::Threads), analysis) {
        render_thread_overview(&mut o, a, opts, style);
    } else if sections.contains(&Section::Threads) && !s.threads.is_empty() {
        let shown = opts.limit.unwrap_or(usize::MAX).min(s.threads.len());
        o += &format!("\n{}  {}{}\n", style.bold("THREADS"), s.threads.len(), if opts.verbose { "" } else { "  (top 5 frames each; -v for all)" });
        for t in &s.threads[..shown] {
            let name = analysis.and_then(|a| a.thread_names.get(&t.serial)).map_or(String::new(), |n| format!("\"{n}\" · "));
            o += &format!(
                "  {name}serial {} · object 0x{:x} · {} frames · {} local refs\n",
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
