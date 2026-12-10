use super::*;
use crate::dominator::{compute_dominators, AnalysisOptions};
use crate::index::tests::index_of_bytes;
use crate::index::IndexOptions;
use crate::index::ObjKind;
use crate::testutil::fixture;
use crate::threads::thread_overview;

fn report(v: &str) -> ThreadLeakReport {
    let data = fixture(&format!("{v}-threads.hprof.gz"));
    let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
    let dt = compute_dominators(&ix, AnalysisOptions::default()).unwrap();
    let mut src: &[u8] = &data;
    let rows = thread_overview(&ix, &dt, Some(&mut src));
    thread_leaks(&ix, &dt, Some(&mut src), &rows)
}

#[test]
fn name_templates_replace_numbers() {
    assert_eq!(name_template("pool-12-thread-3"), ("pool-#-thread-#".into(), Some(12)));
    assert_eq!(name_template("http-nio-8080-exec-10"), ("http-nio-#-exec-#".into(), Some(8080)));
    assert_eq!(name_template("Timer-0"), ("Timer-#".into(), Some(0)));
    assert_eq!(name_template("main"), ("main".into(), None));
    assert_eq!(name_template("C2 CompilerThread0"), ("C# CompilerThread#".into(), Some(2)));
}

/// ThreadLeakWorkload: 30 single-thread pools, every third kept in POOLS
/// (pool-1, pool-4, … pool-28), the other 20 dropped; 3 dropped Timers.
#[test]
fn orphaned_executors_match_the_scenario() {
    for v in ["jdk21", "jdk8"] {
        let r = report(v);
        let pools: Vec<&ExecutorRow> = r.executors.iter().filter(|e| e.kind == ExecutorKind::ThreadPool).collect();
        assert_eq!(pools.len(), 30, "{v}");
        for e in &pools {
            let n = name_template(&e.worker_names[0]).1.unwrap();
            assert_eq!(e.orphaned, (n - 1) % 3 != 0, "{v} {:?}", e.worker_names);
            assert_eq!(e.executor.class_name, "java.util.concurrent.ThreadPoolExecutor");
            assert_eq!(e.thread_factory.as_deref(), Some("java.util.concurrent.Executors$DefaultThreadFactory"));
            assert_eq!(e.workers, 1);
        }
        let timers: Vec<&ExecutorRow> = r.executors.iter().filter(|e| e.kind == ExecutorKind::Timer).collect();
        assert_eq!(timers.len(), 3, "{v}");
        assert!(timers.iter().all(|e| e.orphaned && e.executor.class_name == "java.util.TaskQueue"), "{v}");
        // Orphaned first.
        assert!(r.executors[..23].iter().all(|e| e.orphaned) && r.executors[23..].iter().all(|e| !e.orphaned), "{v}");
        let t = r.templates.iter().find(|t| t.template == "pool-#-thread-#").unwrap();
        assert_eq!((t.threads, t.idle, t.first_numbers, t.max_per_first_number, t.executors, t.orphaned_executors), (30, 30, 30, 1, 30, 20), "{v}");
        let timer = r.templates.iter().find(|t| t.template == "jblock-timer-#").unwrap();
        assert_eq!((timer.threads, timer.executors, timer.orphaned_executors), (3, 3, 3), "{v}");
    }
}

/// jblock-tl-owner: 3 live values of 256 KiB and 5 stale entries of 64 KiB;
/// each pool worker one 96 KiB value of the same POOL_LOCAL.
#[test]
fn thread_locals_and_stale_entries_counted_exactly() {
    for v in ["jdk21", "jdk8"] {
        let tl = report(v).thread_locals;
        let owner = tl.threads.iter().find(|t| t.name.as_deref() == Some("jblock-tl-owner")).unwrap();
        assert_eq!((owner.entries, owner.stale_entries), (8, 5), "{v}");
        assert_eq!(owner.stale_bytes, 5 * 65_552, "{v}");
        assert_eq!(owner.retained_bytes, 3 * 262_160 + 5 * 65_552, "{v}");
        assert_eq!((tl.stale_entries, tl.stale_bytes), (5, 5 * 65_552), "{v}: no other stale entries");
        let pool_local = &tl.keys[0];
        assert_eq!((pool_local.threads, pool_local.entries, pool_local.retained_bytes), (30, 30, 30 * 98_320), "{v}");
        assert_eq!(pool_local.key.as_ref().map(|k| k.class_name.as_str()), Some("java.lang.ThreadLocal"));
        assert_eq!(pool_local.value_class.as_deref(), Some("byte[]"));
        let stale = tl.keys.iter().find(|k| k.key.is_none()).unwrap();
        assert_eq!((stale.threads, stale.entries), (1, 5), "{v}");
    }
}

#[test]
fn findings_on_the_scenario() {
    for (v, holder_pct) in [("jdk21", "17.54"), ("jdk8", "18.58")] {
        let r = report(v);
        let rules: Vec<(&str, &str)> = r.findings.iter().map(|f| (f.rule.as_str(), f.severity.as_str())).collect();
        assert_eq!(rules, [("HT01", "critical"), ("HT02", "warning"), ("HT04", "warning"), ("HT05", "warning")], "{v}: {:#?}", r.findings);
        assert!(r.findings[0].detail.starts_with("count=23;thread_pools=20;fork_join=0;timers=3;threads=23;"), "{}", r.findings[0].detail);
        assert_eq!(r.findings[0].objects.len(), 10);
        assert!(r.findings[1].detail.starts_with("template=pool-#-thread-#;pools=30;threads=30;idle=30;orphaned=20;"), "{}", r.findings[1].detail);
        assert!(r.findings[2].detail.starts_with("entries=5;bytes=327760;"), "{}", r.findings[2].detail);
        assert_eq!(r.findings[2].threads, ["jblock-tl-owner"]);
        assert!(r.findings[3].detail.starts_with("thread=jblock-holder;bytes=2097"), "{}", r.findings[3].detail);
        assert!(r.findings[3].detail.ends_with(&format!("share_pct={holder_pct}")), "{}", r.findings[3].detail);
    }
}

fn row(i: u32) -> ObjectRow {
    ObjectRow { index: i, object_id: 0x1000 + i as u64, class_name: "java.util.concurrent.ThreadPoolExecutor".into(), label: None, kind: ObjKind::Instance, shallow_bytes: 80, retained_bytes: 80, children: 0 }
}

fn executor(i: u32, orphaned: bool) -> ExecutorRow {
    ExecutorRow { kind: ExecutorKind::ThreadPool, executor: row(i), workers: 1, worker_names: vec![format!("pool-{i}-thread-1")], orphaned, thread_factory: None, workers_retained_bytes: 1000 }
}

fn template(threads: u32, idle: u32, pools: u32, per_pool: u32) -> TemplateGroup {
    TemplateGroup {
        template: "pool-#-thread-#".into(),
        threads,
        idle,
        states: Vec::new(),
        retained_bytes: 0,
        first_numbers: pools,
        max_per_first_number: per_pool,
        executors: pools,
        orphaned_executors: 0,
        samples: vec!["pool-1-thread-1".into()],
    }
}

fn rules(total: u64, templates: &[TemplateGroup], executors: &[ExecutorRow], tl: &ThreadLocalSummary, stack: &[(ObjectRow, Option<String>, u64)]) -> Vec<(String, String)> {
    findings(&RuleInput { total_bytes: total, templates, executors, thread_locals: tl, stack_bytes: stack }).into_iter().map(|f| (f.rule, f.severity)).collect()
}

fn pair(rule: &str, severity: &str) -> (String, String) {
    (rule.into(), severity.into())
}

#[test]
fn rule_thresholds() {
    let none = ThreadLocalSummary::default();
    // HT01: one orphaned executor is a warning, ten critical; referenced ones never count.
    assert_eq!(rules(1 << 30, &[], &[executor(1, true), executor(2, false)], &none, &[]), [pair("HT01", "warning")]);
    let ten: Vec<ExecutorRow> = (0..10).map(|i| executor(i, true)).collect();
    assert_eq!(rules(1 << 30, &[], &ten, &none, &[]), [pair("HT01", "critical")]);
    assert!(rules(1 << 30, &[], &[executor(1, false)], &none, &[]).is_empty());
    // HT02: ≥ 20 pools of ≤ 2 threads.
    assert_eq!(rules(1 << 30, &[template(40, 0, 20, 2)], &[], &none, &[]), [pair("HT02", "warning")]);
    assert!(rules(1 << 30, &[template(19, 0, 19, 1), template(60, 0, 20, 3)], &[], &none, &[]).is_empty());
    // `worker-#`: numbered threads, not pools — unless they work for that many executors.
    let workers = |executors: u32| TemplateGroup { template: "worker-#".into(), executors, ..template(32, 0, 32, 1) };
    assert!(rules(1 << 30, &[workers(0)], &[], &none, &[]).is_empty());
    assert_eq!(rules(1 << 30, &[workers(32)], &[], &none, &[]), [pair("HT02", "warning")]);
    // HT03: ≥ 100 threads of one template, ≥ 90% idle; warning from 500 idle.
    assert_eq!(rules(1 << 30, &[template(100, 90, 1, 100)], &[], &none, &[]), [pair("HT03", "info")]);
    assert!(rules(1 << 30, &[template(99, 99, 1, 99), template(100, 89, 1, 100)], &[], &none, &[]).is_empty());
    assert_eq!(rules(1 << 30, &[template(500, 500, 1, 500)], &[], &none, &[]), [pair("HT03", "warning")]);
    // HT04: stale values ≥ 1% of the heap or ≥ 10 MB.
    let stale = |bytes: u64| ThreadLocalSummary { stale_entries: 1, stale_bytes: bytes, ..ThreadLocalSummary::default() };
    assert_eq!(rules(1000, &[], &[], &stale(10), &[]), [pair("HT04", "warning")]);
    assert!(rules(1001, &[], &[], &stale(10), &[]).is_empty());
    assert_eq!(rules(1 << 40, &[], &[], &stale(10 << 20), &[]), [pair("HT04", "warning")]);
    // HT05: a thread's own stack locals ≥ 10% of the heap.
    let stack = |bytes: u64| vec![(row(7), Some("worker".to_string()), bytes)];
    assert_eq!(rules(1000, &[], &[], &none, &stack(100)), [pair("HT05", "warning")]);
    assert!(rules(1000, &[], &[], &none, &stack(99)).is_empty());
}

/// The orphan check does not follow a Reference's referent.
#[test]
fn references_mark_their_referent() {
    let data = fixture("jdk8-threads.hprof.gz");
    let ix = index_of_bytes(&data, &IndexOptions::default()).unwrap();
    let finalizer = ix.symbols.class_id_by_raw_name("java/lang/ref/Finalizer").and_then(|c| ix.ids.index_of(c)).unwrap();
    let finalizers: Vec<u32> = (0..ix.len()).filter(|&i| ix.class_of(i) == Some(finalizer)).collect();
    assert!(!finalizers.is_empty());
    for &f in &finalizers {
        let referent = ix.referent(f).expect("finalizers have a referent");
        assert_eq!(ix.outbound(f).last(), Some(&referent));
        assert!(!ix.strong_outbound(f).contains(&referent) || ix.outbound(f).iter().filter(|&&t| t == referent).count() > 1);
    }
    assert_eq!(ix.kind(finalizers[0]), ObjKind::Instance);
    assert_eq!(ix.referent(ix.class_of(finalizers[0]).unwrap()), None);
}
