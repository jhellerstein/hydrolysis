//! Three-flag coordination analysis.
//! Flags: ordering_nondet, retry_nondet, batch_nondet.
//! See rules.yaml for the full anomaly model.

use std::collections::HashMap;
use crate::ir::{HydroIr, HydroNode, HydroRoot, CollectionKind, StreamOrder, StreamRetry};
use crate::report::{CoordinationReport, SinkResult, ProofStep, FailedGoal};
use crate::rules::{self, RuleTable};

// ─── Shared index ────────────────────────────────────────────────────────────

type SharedIndex<'a> = HashMap<u64, &'a HydroNode>;

fn build_shared_index(ir: &HydroIr) -> SharedIndex<'_> {
    let mut idx = SharedIndex::new();
    for root in ir { collect_shared(root.input(), &mut idx); }
    idx
}

fn collect_shared<'a>(node: &'a HydroNode, idx: &mut SharedIndex<'a>) {
    match node {
        HydroNode::Tee { inner, .. } | HydroNode::Partition { inner, .. } => {
            if let Some(ref n) = inner.node {
                idx.entry(inner.id).or_insert(n.as_ref());
                collect_shared(n, idx);
            }
        }
        _ => { for c in children(node) { collect_shared(c, idx); } }
    }
}

fn children(node: &HydroNode) -> Vec<&HydroNode> {
    match node {
        HydroNode::Placeholder | HydroNode::Source { .. } | HydroNode::SingletonSource { .. }
        | HydroNode::CycleSource { .. } | HydroNode::ExternalInput { .. } => vec![],
        HydroNode::Tee { .. } | HydroNode::Partition { .. } => vec![],
        HydroNode::Counter { input, .. } | HydroNode::Map { input, .. }
        | HydroNode::FlatMap { input, .. } | HydroNode::FlatMapStreamBlocking { input, .. }
        | HydroNode::Filter { input, .. } | HydroNode::FilterMap { input, .. }
        | HydroNode::Inspect { input, .. } | HydroNode::Enumerate { input, .. }
        | HydroNode::Unique { input, .. } | HydroNode::Sort { input, .. }
        | HydroNode::DeferTick { input, .. } | HydroNode::ResolveFutures { input, .. }
        | HydroNode::ResolveFuturesBlocking { input, .. }
        | HydroNode::ResolveFuturesOrdered { input, .. }
        | HydroNode::Fold { input, .. } | HydroNode::FoldKeyed { input, .. }
        | HydroNode::Reduce { input, .. } | HydroNode::ReduceKeyed { input, .. }
        | HydroNode::Scan { input, .. } | HydroNode::ScanAsyncBlocking { input, .. }
        | HydroNode::Network { input, .. } => vec![input],
        HydroNode::ReduceKeyedWatermark { input, watermark, .. } => vec![input, watermark],
        HydroNode::Cast { inner, .. } | HydroNode::BeginAtomic { inner, .. }
        | HydroNode::EndAtomic { inner, .. } | HydroNode::YieldConcat { inner, .. }
        | HydroNode::Batch { inner, .. } | HydroNode::ObserveNonDet { inner, .. } => vec![inner],
        HydroNode::Chain { first, second, .. } | HydroNode::ChainFirst { first, second, .. } => vec![first, second],
        HydroNode::Join { left, right, .. } | HydroNode::JoinHalf { left, right, .. }
        | HydroNode::JoinBounded { left, right, .. }
        | HydroNode::CrossProduct { left, right, .. }
        | HydroNode::CrossSingleton { left, right, .. } => vec![left, right],
        HydroNode::Difference { pos, neg, .. } | HydroNode::AntiJoin { pos, neg, .. } => vec![pos, neg],
    }
}

fn first_input(node: &HydroNode) -> Option<&HydroNode> { children(node).into_iter().next() }

// ─── Levels ──────────────────────────────────────────────────────────────────

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Level { Inconsistent, Local, ConvergentLattice, ConvergentSet, ConvergentMultiset, PerKeySeq, SeqConsistent }

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SeqConsistent => "SEQ_CONSISTENT",
            Self::PerKeySeq => "PER_KEY_SEQ_CONSISTENT",
            Self::ConvergentMultiset => "CONVERGENT_MULTISET",
            Self::ConvergentSet => "CONVERGENT_SET",
            Self::ConvergentLattice => "CONVERGENT_LATTICE",
            Self::Local => "LOCAL",
            Self::Inconsistent => "INCONSISTENT",
        }
    }
    fn min(self, other: Self) -> Self { if self <= other { self } else { other } }
}

fn parse_level(s: &str) -> Level {
    match s {
        "ConvergentLattice" => Level::ConvergentLattice,
        "ConvergentMultiset" => Level::ConvergentMultiset,
        "ConvergentSet" => Level::ConvergentSet,
        "PerKeySeq" => Level::PerKeySeq,
        _ => Level::SeqConsistent,
    }
}

fn sink_type_level(ck: &CollectionKind) -> Level {
    match ck {
        CollectionKind::Stream { order: StreamOrder::TotalOrder, retry: StreamRetry::ExactlyOnce, .. } => Level::SeqConsistent,
        CollectionKind::Stream { order: StreamOrder::TotalOrder, retry: StreamRetry::AtLeastOnce, .. } => Level::ConvergentSet,
        CollectionKind::Stream { order: StreamOrder::NoOrder, retry: StreamRetry::ExactlyOnce, .. } => Level::ConvergentMultiset,
        CollectionKind::Stream { order: StreamOrder::NoOrder, retry: StreamRetry::AtLeastOnce, .. } => Level::ConvergentSet,
        CollectionKind::KeyedStream { value_order: StreamOrder::TotalOrder, value_retry: StreamRetry::ExactlyOnce, .. } => Level::SeqConsistent,
        CollectionKind::KeyedStream { value_order: StreamOrder::TotalOrder, value_retry: StreamRetry::AtLeastOnce, .. } => Level::ConvergentSet,
        CollectionKind::KeyedStream { value_order: StreamOrder::NoOrder, value_retry: StreamRetry::ExactlyOnce, .. } => Level::ConvergentMultiset,
        CollectionKind::KeyedStream { value_order: StreamOrder::NoOrder, value_retry: StreamRetry::AtLeastOnce, .. } => Level::ConvergentSet,
        CollectionKind::Singleton { .. } | CollectionKind::KeyedSingleton { .. } => Level::ConvergentLattice,
        CollectionKind::Optional { .. } => Level::ConvergentSet,
    }
}

pub fn level_label(level: Level) -> &'static str {
    match level {
        Level::SeqConsistent => "Prefix",
        Level::PerKeySeq => "Prefix (per-key)",
        Level::ConvergentMultiset => "MultisetInclusion",
        Level::ConvergentSet => "SetInclusion",
        Level::ConvergentLattice => "Lattice",
        Level::Local => "Local",
        Level::Inconsistent => "—",
    }
}

// ─── Three-flag proof state ──────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Proof {
    trace: Vec<ProofStep>,
    max_level: Level,
    ordering_nondet: bool,
    retry_nondet: bool,
    batch_nondet: bool,
    inconsistent: bool,       // fold failed due to unresolved ordering/retry nondet
    inconsistent_reason: Option<String>,
}

impl Proof {
    fn new() -> Self {
        Self { trace: vec![], max_level: Level::SeqConsistent,
            ordering_nondet: false, retry_nondet: false, batch_nondet: false,
            inconsistent: false, inconsistent_reason: None }
    }
    fn at(node: &HydroNode, action: &str, reason: &str) -> Self {
        Self { trace: vec![pstep(node, action, reason)], max_level: Level::SeqConsistent,
            ordering_nondet: false, retry_nondet: false, batch_nondet: false,
            inconsistent: false, inconsistent_reason: None }
    }
    fn fail(node: &HydroNode, reason: &str) -> Self {
        Self { trace: vec![pstep(node, "failed", reason)], max_level: Level::SeqConsistent,
            ordering_nondet: false, retry_nondet: false, batch_nondet: false,
            inconsistent: true, inconsistent_reason: Some(reason.to_string()) }
    }
    fn step(mut self, node: &HydroNode) -> Self {
        self.trace.push(pstep(node, "preserved", ""));
        self
    }
    fn cap(mut self, l: Level) -> Self { self.max_level = self.max_level.min(l); self }
    fn merge(mut self, o: &Self) -> Self {
        self.max_level = self.max_level.min(o.max_level);
        self.ordering_nondet |= o.ordering_nondet;
        self.retry_nondet |= o.retry_nondet;
        self.batch_nondet |= o.batch_nondet;
        if o.inconsistent { self.inconsistent = true; self.inconsistent_reason = o.inconsistent_reason.clone(); }
        self
    }
    fn level(&self, sink_level: Level) -> Level {
        if self.inconsistent { return Level::Inconsistent; }
        if self.batch_nondet { return Level::Local; }
        self.max_level.min(sink_level)
    }
}

fn pstep(node: &HydroNode, action: &str, reason: &str) -> ProofStep {
    ProofStep { operator: node.operator_name().into(), action: action.into(),
        reason: reason.into(), span: node.metadata().op.span.clone() }
}

// ─── Analysis ────────────────────────────────────────────────────────────────

type Cycles = HashMap<usize, Proof>;

fn analyze_node<'a>(node: &'a HydroNode, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    if let HydroNode::CycleSource { cycle_id, .. } = node {
        return cy.get(cycle_id).cloned().unwrap_or_else(Proof::new).step(node);
    }
    if let HydroNode::Placeholder = node { return Proof::new(); }

    let op = node.operator_name();
    let rule = match rules.get(op) {
        Some(r) => r,
        None => return Proof::at(node, "unknown", op),
    };

    if let Some(cond) = &rule.condition {
        if !check_condition(cond, node) {
            return Proof::fail(node, &format!("condition not met: {cond}"));
        }
    }

    let mut proof = match rule.action.as_str() {
        "discharge" => Proof::at(node, "discharged", op),
        "recurse" => analyze_node(first_input(node).unwrap(), cy, sh, rules).step(node),
        "recurse_both" => {
            let kids = children(node);
            let a = analyze_node(kids[0], cy, sh, rules);
            let b = analyze_node(kids[1], cy, sh, rules);
            b.merge(&a).step(node)
        }
        "recurse_left" => {
            let kids = children(node);
            analyze_node(kids[0], cy, sh, rules).step(node)
        }
        "recurse_pos" => {
            if let HydroNode::Difference { pos, .. } | HydroNode::AntiJoin { pos, .. } = node {
                analyze_node(pos, cy, sh, rules).step(node)
            } else { Proof::new() }
        }
        "follow_shared" => {
            if let HydroNode::Tee { inner, .. } | HydroNode::Partition { inner, .. } = node {
                match inner.node.as_deref().or_else(|| sh.get(&inner.id).copied()) {
                    Some(n) => analyze_node(n, cy, sh, rules).step(node),
                    None => Proof::fail(node, "shared node not found"),
                }
            } else { Proof::new() }
        }
        "algebraic" => analyze_fold(node, cy, sh, rules),
        "cross_singleton" => {
            if let HydroNode::CrossSingleton { left, right, .. } = node {
                let a = analyze_node(left, cy, sh, rules);
                if right.metadata().collection_kind.is_bounded() {
                    a.step(node)
                } else {
                    let b = analyze_node(right, cy, sh, rules);
                    b.merge(&a).step(node)
                }
            } else { Proof::new() }
        }
        "chain" => {
            let kids = children(node);
            let a = analyze_node(kids[0], cy, sh, rules);
            let b = analyze_node(kids[1], cy, sh, rules);
            b.merge(&a).step(node)
        }
        _ => Proof::at(node, "unknown_action", &rule.action),
    };

    // Phase 2: apply nondet effects from rules
    if let Some(p2) = &rule.phase2 {
        // ordering_nondet
        match p2.ordering_nondet.as_deref() {
            Some("clear") => { proof.ordering_nondet = false; }
            Some("fail") if proof.ordering_nondet => {
                proof.inconsistent = true;
                proof.inconsistent_reason = Some(format!("{}: ordering nondeterminism upstream (not commutative)", op));
            }
            _ => {}
        }
        // retry_nondet
        match p2.retry_nondet.as_deref() {
            Some("clear") => { proof.retry_nondet = false; }
            Some("fail") if proof.retry_nondet => {
                proof.inconsistent = true;
                proof.inconsistent_reason = Some(format!("{}: retry nondeterminism upstream (not idempotent)", op));
            }
            _ => {}
        }
        // batch_nondet
        match p2.batch_nondet.as_deref() {
            Some("clear") => { proof.batch_nondet = false; }
            Some("fail") if proof.batch_nondet => {
                proof.inconsistent = true;
                proof.inconsistent_reason = Some(format!("{}: batch nondeterminism upstream (not associative)", op));
            }
            _ => {}
        }
        // Custom: ObserveNonDet
        if p2.custom.as_deref() == Some("nondet") {
            apply_observe_nondet(&mut proof, node);
        }
        if p2.custom.as_deref() == Some("batch") {
            // Batch with Unbounded input: batch boundaries are nondeterministic
            if let Some(inner) = first_input(node) {
                if !inner.metadata().collection_kind.is_bounded() {
                    proof.batch_nondet = true;
                }
            }
        }
        // Level cap
        if let Some(cap) = &p2.cap_level {
            proof = proof.cap(parse_level(cap));
        }
    }

    proof
}

fn apply_observe_nondet(proof: &mut Proof, node: &HydroNode) {
    if let HydroNode::ObserveNonDet { inner, trusted, .. } = node {
        if *trusted { return; }

        let inner_ck = &inner.metadata().collection_kind;
        let outer_ck = &node.metadata().collection_kind;

        // KeyedStream→Stream: key interleaving (structural cap, not nondet)
        if matches!(inner_ck, CollectionKind::KeyedStream { .. })
            && matches!(outer_ck, CollectionKind::Stream { .. }) {
            proof.max_level = proof.max_level.min(Level::PerKeySeq);
            return;
        }

        // Detect type strengthening (the gap between reality and claimed type)
        let inner_order = inner_ck.order();
        let outer_order = outer_ck.order();
        let inner_retry = inner_ck.retry();
        let outer_retry = outer_ck.retry();
        let inner_bounded = inner_ck.is_bounded();
        let outer_bounded = outer_ck.is_bounded();

        // NoOrder → TotalOrder: ordering strengthened
        if inner_order == Some(&StreamOrder::NoOrder) && outer_order == Some(&StreamOrder::TotalOrder) {
            proof.ordering_nondet = true;
        }

        // AtLeastOnce → ExactlyOnce: retry strengthened
        if inner_retry == Some(&StreamRetry::AtLeastOnce) && outer_retry == Some(&StreamRetry::ExactlyOnce) {
            proof.retry_nondet = true;
        }

        // Unbounded → Bounded: batch boundary nondeterminism
        if !inner_bounded && outer_bounded {
            proof.batch_nondet = true;
        }
    }
}

fn analyze_fold<'a>(node: &'a HydroNode, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    let input = first_input(node).unwrap();
    // Derive algebraic properties from input type (Hydro type system enforces these)
    let input_ck = &input.metadata().collection_kind;
    let c = input_ck.order() == Some(&StreamOrder::NoOrder); // NoOrder input → must be commutative
    let i = input_ck.retry() == Some(&StreamRetry::AtLeastOnce); // AtLeastOnce → must be idempotent
    let mut input_proof = analyze_node(input, cy, sh, rules);

    // Check for unresolved nondet that this fold can't handle
    if input_proof.ordering_nondet && !c {
        return Proof::fail(node, "non-commutative fold with ordering nondeterminism upstream");
    }
    if input_proof.retry_nondet && !i {
        return Proof::fail(node, "non-idempotent fold with retry nondeterminism upstream");
    }

    // Commutative fold clears ordering_nondet
    if c { input_proof.ordering_nondet = false; }
    // Idempotent fold clears retry_nondet
    if i { input_proof.retry_nondet = false; }
    // batch_nondet always propagates (fold is tick-local, not associative)

    // Level cap based on algebraic properties
    if c && i {
        input_proof = input_proof.cap(Level::ConvergentLattice);
    } else if c && input.metadata().collection_kind.is_exactly_once() {
        input_proof = input_proof.cap(Level::ConvergentMultiset);
    }

    input_proof.trace.push(pstep(node, "discharged", if c && i { "c+i fold" } else if c { "commutative fold" } else { "fold" }));
    input_proof
}

fn check_condition(cond: &str, node: &HydroNode) -> bool {
    match cond {
        "bounded_input" => first_input(node).map_or(false, |i| i.metadata().collection_kind.is_bounded()),
        "right_bounded" => children(node).get(1).map_or(false, |r| r.metadata().collection_kind.is_bounded()),
        "neg_bounded" => match node {
            HydroNode::Difference { neg, .. } | HydroNode::AntiJoin { neg, .. } => neg.metadata().collection_kind.is_bounded(),
            _ => false,
        },
        _ => true,
    }
}

// ─── Name resolution ─────────────────────────────────────────────────────────

fn find_sink_name(root: &HydroRoot, ir: &HydroIr, sh: &SharedIndex) -> Option<String> {
    if let Some(t) = find_tag(root.input(), sh) { return Some(t); }
    if let Some(cid) = find_cycle_id(root.input()) {
        for r in ir {
            if let HydroRoot::CycleSink { cycle_id, input, .. } = r {
                if *cycle_id == cid { return find_tag(input, sh); }
            }
        }
    }
    None
}

fn find_tag(node: &HydroNode, sh: &SharedIndex) -> Option<String> {
    if node.metadata().tag.is_some() { return node.metadata().tag.clone(); }
    match node {
        HydroNode::Tee { inner, .. } | HydroNode::Partition { inner, .. } =>
            find_tag(inner.node.as_deref().or_else(|| sh.get(&inner.id).copied())?, sh),
        _ => children(node).into_iter().find_map(|c| find_tag(c, sh)),
    }
}

fn find_cycle_id(node: &HydroNode) -> Option<usize> {
    match node {
        HydroNode::CycleSource { cycle_id, .. } => Some(*cycle_id),
        _ => children(node).into_iter().find_map(find_cycle_id),
    }
}

// ─── Helpers for CollectionKind ──────────────────────────────────────────────

trait CollectionKindExt {
    fn retry(&self) -> Option<&StreamRetry>;
}

impl CollectionKindExt for CollectionKind {
    fn retry(&self) -> Option<&StreamRetry> {
        match self {
            CollectionKind::Stream { retry, .. } => Some(retry),
            CollectionKind::KeyedStream { value_retry, .. } => Some(value_retry),
            _ => None,
        }
    }
}

// ─── Entry point ─────────────────────────────────────────────────────────────

pub fn analyze(ir: &HydroIr) -> CoordinationReport {
    let sh = build_shared_index(ir);
    let rules = rules::load_rules();

    // Cycle fixpoint
    let mut cy = Cycles::new();
    for root in ir {
        if let HydroRoot::CycleSink { cycle_id, .. } = root {
            cy.insert(*cycle_id, Proof::new());
        }
    }
    loop {
        let mut changed = false;
        for root in ir {
            if let HydroRoot::CycleSink { cycle_id, input, .. } = root {
                let p = analyze_node(input, &cy, &sh, &rules);
                let old = cy.get(cycle_id);
                let state_changed = old.map_or(true, |o|
                    o.batch_nondet != p.batch_nondet ||
                    o.ordering_nondet != p.ordering_nondet ||
                    o.retry_nondet != p.retry_nondet ||
                    o.inconsistent != p.inconsistent);
                if state_changed { changed = true; }
                cy.insert(*cycle_id, p);
            }
        }
        if !changed { break; }
    }

    // Sinks
    let mut sinks = Vec::new();
    for root in ir {
        if !root.is_observable() { continue; }
        let name = find_sink_name(root, ir, &sh).unwrap_or_else(|| root.kind().to_string());
        let sink_ck = &root.input().metadata().collection_kind;
        let sink_lvl = sink_type_level(sink_ck);

        let proof = analyze_node(root.input(), &cy, &sh, &rules);
        let level = proof.level(sink_lvl);

        let mut trace = proof.trace;
        trace.reverse();

        let failed_goals = if level < sink_lvl {
            let reason = if proof.inconsistent {
                proof.inconsistent_reason.unwrap_or_else(|| "unknown".into())
            } else if proof.batch_nondet {
                "unresolved batch nondeterminism (nondet!() on batch)".into()
            } else {
                "capped by fold".into()
            };
            let span = trace.iter()
                .find(|s| s.action == "failed" || s.operator == "observe_nondet")
                .and_then(|s| s.span.clone());
            vec![FailedGoal {
                goal: level_label(sink_lvl).to_string(),
                would_achieve: sink_lvl.as_str().to_string(),
                blocked_by: reason,
                span,
            }]
        } else { vec![] };

        sinks.push(SinkResult {
            name,
            goal: level_label(level).to_string(),
            proved: !proof.inconsistent,
            consistency: level.as_str().to_string(),
            trace,
            failed_goals,
        });
    }

    CoordinationReport { sinks }
}
