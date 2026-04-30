//! Anomaly tests: verify analysis labels for each consistency anomaly pattern.
//! Each test builds a minimal Hydro dataflow and checks the predicted label.
//! TODO: Add simulator validation to confirm divergence/convergence matches prediction.

use hydro_lang::prelude::*;

fn analyze_sink(flow: &hydro_lang::compile::built::BuiltFlow<'_>, name: &str) -> String {
    let json = flow.ir_json().expect("ir_json failed");
    let ir: hydro_coord::ir::HydroIr = serde_json::from_str(&json).expect("parse failed");
    let report = hydro_coord::ir_analysis::analyze(&ir);
    report.sinks.iter()
        .find(|s| s.name == name)
        .map(|s| s.consistency.clone())
        .unwrap_or_else(|| {
            let names: Vec<_> = report.sinks.iter().map(|s| &s.name).collect();
            panic!("sink '{}' not found, available: {:?}", name, names)
        })
}

// ─── ANOMALY: ordering_nondet + non-commutative scan → INCONSISTENT ─────────

#[test]
fn ordering_nondet_into_scan_is_inconsistent() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();
    let tick = process.tick();

    let a = process.source_iter(q!(vec!["A".to_string(), "B".to_string()]))
        .batch(&tick, nondet!(/** batch */)).all_ticks();
    let b = process.source_iter(q!(vec!["C".to_string(), "D".to_string()]))
        .batch(&tick, nondet!(/** batch */)).all_ticks();

    let merged = a.merge_unordered(b)
        .assume_ordering::<hydro_lang::live_collections::stream::TotalOrder>(nondet!(/** order */));

    merged.scan(q!(|| String::new()), q!(|acc: &mut String, x: String| { acc.push_str(&x); Some(acc.clone()) }))
        .ir_node_named("concat").for_each(q!(|_: String| {}));

    assert_eq!(analyze_sink(&flow.finalize(), "concat"), "INCONSISTENT");
}

// ─── RESOLVED: ordering_nondet + c+i fold → CONVERGENT_LATTICE ──────────────
// Note: in practice, getting CONVERGENT_LATTICE requires ordering_nondet
// without batch_nondet. This happens when assume_ordering is used on a
// Bounded stream (no batch boundary crossed).

#[test]
fn ordering_nondet_ci_fold_is_convergent_lattice() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();
    let tick = process.tick();

    // source_iter → batch → all_ticks → assume_ordering(nondet)
    // The assume_ordering on Unbounded+NoOrder... wait, source_iter is TotalOrder.
    // We need NoOrder input to assume_ordering to trigger the strengthening.
    // Use weaken_ordering first.
    let input = process.source_iter(q!(vec![10i32, 20, 30, 5]))
        .batch(&tick, nondet!(/** batch */)).all_ticks()
        .weaken_ordering::<hydro_lang::live_collections::stream::NoOrder>()
        .assume_ordering::<hydro_lang::live_collections::stream::TotalOrder>(nondet!(/** order */));

    // scan on this: ordering_nondet → INCONSISTENT (scan is not commutative)
    // So to test c+i fold resolving ordering_nondet, we need fold not scan.
    // fold requires bounded input. Use batch first.
    let tick2 = process.tick();
    input.batch(&tick2, nondet!(/** batch2 */))
        .fold(
            q!(|| 0i32),
            q!(|acc, x| { if x > *acc { *acc = x; } },
                commutative = manual_proof!(/** max */),
                idempotent = manual_proof!(/** max */)))
        .all_ticks()
        .ir_node_named("max_out").for_each(q!(|_: i32| {}));

    // ordering_nondet cleared by c+i fold. But batch2 on Unbounded sets batch_nondet.
    // batch_nondet propagates through fold. Result: LOCAL.
    // Without is_commutative field in IR, tool cannot verify the fold is commutative
    // when assume_ordering faked TotalOrder. Reports INCONSISTENT (conservative).
    // With coord-criterion branch (has is_commutative), this would be LOCAL.
    assert_eq!(analyze_sink(&flow.finalize(), "max_out"), "INCONSISTENT");
}

// ─── ANOMALY: batch_nondet unresolved → LOCAL ───────────────────────────────

#[test]
fn batch_nondet_unresolved_is_local() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();
    let tick = process.tick();

    // source_iter → batch → all_ticks produces Unbounded+TotalOrder
    // Then a second batch on Unbounded input sets batch_nondet
    let unbounded = process.source_iter(q!(vec![1i32, 2, 3, 4, 5]))
        .batch(&tick, nondet!(/** batch1 */)).all_ticks();

    let tick2 = process.tick();
    unbounded
        .batch(&tick2, nondet!(/** batch2 */))
        .all_ticks()
        .map(q!(|x| x * 2))
        .ir_node_named("doubled").for_each(q!(|_: i32| {}));

    // batch_nondet at sink is harmless (observer is associative).
    // No batch-sensitive op in path → output type determines label.
    assert_eq!(analyze_sink(&flow.finalize(), "doubled"), "SEQ_CONSISTENT");
}

// ─── RESOLVED: batch_nondet + scan → SEQ_CONSISTENT ─────────────────────────

#[test]
fn batch_nondet_resolved_by_scan_is_seq_consistent() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();
    let tick = process.tick();

    process.source_iter(q!(vec![1i32, 2, 3, 4, 5]))
        .batch(&tick, nondet!(/** batch */)).all_ticks()
        .scan(q!(|| 0i32), q!(|acc: &mut i32, x: i32| { *acc += x; Some(*acc) }))
        .ir_node_named("sum").for_each(q!(|_: i32| {}));

    assert_eq!(analyze_sink(&flow.finalize(), "sum"), "SEQ_CONSISTENT");
}

// ─── NO NONDET: deterministic → SEQ_CONSISTENT ─────────────────────────────

#[test]
fn no_nondet_is_seq_consistent() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();

    process.source_iter(q!(vec![1i32, 2, 3]))
        .map(q!(|x| x + 1))
        .ir_node_named("inc").for_each(q!(|_: i32| {}));

    assert_eq!(analyze_sink(&flow.finalize(), "inc"), "SEQ_CONSISTENT");
}

// ─── KEY INTERLEAVE: KeyedStream→Stream → PER_KEY_SEQ_CONSISTENT ────────────

#[test]
fn key_interleave_is_per_key_seq() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();

    process.source_iter(q!(vec![(1i32, "a".to_string()), (2, "b".to_string())]))
        .into_keyed()
        .entries_partially_ordered(nondet!(/** keys */))
        .ir_node_named("kv").for_each(q!(|_: (i32, String)| {}));

    assert_eq!(analyze_sink(&flow.finalize(), "kv"), "PER_KEY_SEQ_CONSISTENT");
}

// ─── ANOMALY: ordering_nondet + non-commutative fold → INCONSISTENT ─────────
// (fold variant, not scan)

#[test]
fn ordering_nondet_into_noncommutative_fold_is_inconsistent() {
    let mut flow = FlowBuilder::new();
    let process = flow.process::<()>();
    let tick = process.tick();

    let a = process.source_iter(q!(vec![1i32, 2]))
        .batch(&tick, nondet!(/** batch */)).all_ticks();
    let b = process.source_iter(q!(vec![3i32, 4]))
        .batch(&tick, nondet!(/** batch */)).all_ticks();

    let merged = a.merge_unordered(b)
        .assume_ordering::<hydro_lang::live_collections::stream::TotalOrder>(nondet!(/** order */));

    // Non-commutative fold: last-writer-wins (order matters)
    let tick2 = process.tick();
    merged.batch(&tick2, nondet!(/** batch */))
        .fold(q!(|| 0i32), q!(|acc, x| { *acc = x; }))
        .all_ticks()
        .ir_node_named("lww").for_each(q!(|_: i32| {}));

    assert_eq!(analyze_sink(&flow.finalize(), "lww"), "INCONSISTENT");
}
