//! Table-driven coordination analysis. All semantics in rules.yaml.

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
        | HydroNode::Batch { inner, .. } | HydroNode::ObserveNonDet { inner, .. } | HydroNode::AssertIsConsistent { inner, .. } => vec![inner],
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
pub enum Level { Inconsistent, ConvergentLattice, ConvergentSet, ConvergentMultiset, PerKeySeq, SeqConsistent }

impl Level {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SeqConsistent => "SEQ_CONSISTENT",
            Self::PerKeySeq => "PER_KEY_SEQ_CONSISTENT",
            Self::ConvergentMultiset => "CONVERGENT_MULTISET",
            Self::ConvergentSet => "CONVERGENT_SET",
            Self::ConvergentLattice => "CONVERGENT_LATTICE",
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
        Level::Inconsistent => "—",
    }
}

// ─── Proof state ─────────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
struct Proof {
    trace: Vec<ProofStep>,
    max_level: Level,
    ordering_nondet: bool,
    retry_nondet: bool,
    batch_nondet: bool,
    inconsistent: bool,
    inconsistent_reason: Option<String>,
}

impl Proof {
    fn new() -> Self { Self { trace: vec![], max_level: Level::SeqConsistent, ordering_nondet: false, retry_nondet: false, batch_nondet: false, inconsistent: false, inconsistent_reason: None } }
    fn at(node: &HydroNode, action: &str, reason: &str) -> Self {
        Self { trace: vec![pstep(node, action, reason)], ..Self::new() }
    }
    fn fail(node: &HydroNode, reason: &str) -> Self {
        Self { trace: vec![pstep(node, "failed", reason)], inconsistent: true, inconsistent_reason: Some(reason.to_string()), ..Self::new() }
    }
    fn step(mut self, node: &HydroNode) -> Self { self.trace.push(pstep(node, "preserved", "")); self }
    fn cap(mut self, l: Level) -> Self { self.max_level = self.max_level.min(l); self }
    fn merge(mut self, o: &Self) -> Self {
        self.max_level = self.max_level.min(o.max_level);
        self.ordering_nondet |= o.ordering_nondet;
        self.retry_nondet |= o.retry_nondet;
        self.batch_nondet |= o.batch_nondet;
        if o.inconsistent && !self.inconsistent { self.inconsistent = true; self.inconsistent_reason = o.inconsistent_reason.clone(); }
        self
    }
    fn level(&self, sink_level: Level) -> Level {
        if self.inconsistent { return Level::Inconsistent; }
        self.max_level.min(sink_level)
    }
}

fn pstep(node: &HydroNode, action: &str, reason: &str) -> ProofStep {
    ProofStep { operator: node.operator_name().into(), action: action.into(), reason: reason.into(), span: node.metadata().op.span.clone() }
}

// ─── Analysis engine ─────────────────────────────────────────────────────────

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

    // Check precondition
    if let Some(cond) = &rule.condition {
        if !check_condition(cond, node) {
            return Proof::fail(node, &format!("condition not met: {cond}"));
        }
    }

    // Dispatch action
    let mut proof = match rule.action.as_str() {
        "discharge" => Proof::at(node, "discharged", op),
        "recurse" => match first_input(node) { Some(inp) => analyze_node(inp, cy, sh, rules).step(node), None => Proof::fail(node, "recurse: no input") },
        "recurse_both" => {
            let kids = children(node);
            let a = analyze_node(kids[0], cy, sh, rules);
            let b = analyze_node(kids[1], cy, sh, rules);
            b.merge(&a).step(node)
        }
        "recurse_left" => { let kids = children(node); analyze_node(kids[0], cy, sh, rules).step(node) }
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
                if right.metadata().collection_kind.is_bounded() { a.step(node) }
                else { analyze_node(right, cy, sh, rules).merge(&a).step(node) }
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

    // Apply rule effects (all from YAML)
    apply_rule_effects(&mut proof, node, rule);

    proof
}

fn apply_rule_effects(proof: &mut Proof, node: &HydroNode, rule: &rules::OperatorRule) {
    // Sensitivity: fail if nondet flag is present
    if let Some(sens) = &rule.sensitivity {
        if sens.ordering.as_deref() == Some("fail") && proof.ordering_nondet {
            proof.inconsistent = true;
            proof.inconsistent_reason = Some(format!("{}: ordering nondeterminism upstream", node.operator_name()));
        }
        if sens.retry.as_deref() == Some("fail") && proof.retry_nondet {
            proof.inconsistent = true;
            proof.inconsistent_reason = Some(format!("{}: retry nondeterminism upstream", node.operator_name()));
        }
        if sens.batch.as_deref() == Some("fail") && proof.batch_nondet {
            proof.inconsistent = true;
            proof.inconsistent_reason = Some(format!("{}: batch nondeterminism upstream", node.operator_name()));
        }
    }

    // Clears
    if let Some(clears) = &rule.clears {
        if clears.ordering == Some(true) { proof.ordering_nondet = false; }
        if clears.retry == Some(true) { proof.retry_nondet = false; }
        if clears.batch == Some(true) { proof.batch_nondet = false; }
    }

    // Sets
    if let Some(sets) = &rule.sets {
        if sets.batch.as_deref() == Some("unbounded_nonmonotone_input") {
            if let Some(inner) = first_input(node) {
                if !inner.metadata().collection_kind.is_bounded() && !inner.metadata().collection_kind.is_monotone() {
                    proof.batch_nondet = true;
                }
            }
        }
    }

    // Custom: ObserveNonDet
    if rule.custom.as_deref() == Some("nondet") {
        if let HydroNode::ObserveNonDet { inner, trusted, .. } = node {
            if !*trusted {
                let inner_ck = &inner.metadata().collection_kind;
                let outer_ck = &node.metadata().collection_kind;
                // KeyedStream→Stream: structural cap
                if matches!(inner_ck, CollectionKind::KeyedStream { .. })
                    && matches!(outer_ck, CollectionKind::Stream { .. }) {
                    proof.max_level = proof.max_level.min(Level::PerKeySeq);
                }
                // NoOrder→TotalOrder: ordering strengthened
                else if inner_ck.order() == Some(&StreamOrder::NoOrder)
                    && outer_ck.order() == Some(&StreamOrder::TotalOrder) {
                    proof.ordering_nondet = true;
                }
                // AtLeastOnce→ExactlyOnce: retry strengthened
                else if inner_ck.retry() == Some(&StreamRetry::AtLeastOnce)
                    && outer_ck.retry() == Some(&StreamRetry::ExactlyOnce) {
                    proof.retry_nondet = true;
                }
            }
        }
    }

    // Cap level
    if let Some(cap) = &rule.cap_level {
        proof.max_level = proof.max_level.min(parse_level(cap));
    }
}

// ─── Fold: algebraic dispatch (derives c/i from input type) ──────────────────

fn analyze_fold<'a>(node: &'a HydroNode, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    let input = first_input(node).unwrap();

    // Hydro's fold internally inserts ObserveNonDet nodes to assert commutativity
    // (NoOrder→TotalOrder) and idempotency (AtLeastOnce→ExactlyOnce). These are
    // the fold's own type-system enforcement — not real nondeterminism sources.
    // We look through them to find the "real" input type and derive c/i from it.
    //
    // We only skip ObserveNonDet nodes that strengthen ordering or retry (the two
    // patterns the fold inserts). We stop at structural conversions (e.g.,
    // KeyedStream→Stream) which represent real architectural choices.
    let mut real_input = input;
    while let HydroNode::ObserveNonDet { inner, .. } = real_input {
        let inner_ck = &inner.metadata().collection_kind;
        let outer_ck = &real_input.metadata().collection_kind;
        let is_ordering_assertion =
            inner_ck.order() == Some(&StreamOrder::NoOrder)
            && outer_ck.order() == Some(&StreamOrder::TotalOrder);
        let is_retry_assertion =
            inner_ck.retry() == Some(&StreamRetry::AtLeastOnce)
            && outer_ck.retry() == Some(&StreamRetry::ExactlyOnce);
        if is_ordering_assertion || is_retry_assertion {
            real_input = inner;
        } else {
            break;
        }
    }
    let real_input_ck = &real_input.metadata().collection_kind;
    let c = real_input_ck.order() == Some(&StreamOrder::NoOrder);
    let i = real_input_ck.retry() == Some(&StreamRetry::AtLeastOnce);
    let mut proof = analyze_node(input, cy, sh, rules);

    // Sensitivity: batch_nondet at fold without c+i → INCONSISTENT
    // Only c+i (lattice) folds are associative and tolerate batch_nondet.
    // NOTE: on ExactlyOnce input, i cannot be derived from types alone.
    // This is a known limitation — needs is_idempotent IR field.
    if proof.batch_nondet && !(c && i) {
        proof.inconsistent = true;
        proof.inconsistent_reason = Some(format!("{}: batch nondeterminism at non-c+i fold (c={}, i={})", node.operator_name(), c, i));
    }
    // Sensitivity: ordering/retry (same as scan)
    if proof.ordering_nondet && !c {
        proof.inconsistent = true;
        proof.inconsistent_reason = Some(format!("{}: ordering nondeterminism at non-commutative fold", node.operator_name()));
    }
    if proof.retry_nondet && !i {
        proof.inconsistent = true;
        proof.inconsistent_reason = Some(format!("{}: retry nondeterminism at non-idempotent fold", node.operator_name()));
    }

    // Clears: a commutative fold absorbs ordering nondeterminism,
    // an idempotent fold absorbs retry nondeterminism,
    // a c+i fold absorbs batch nondeterminism (lattice merge is associative).
    if c { proof.ordering_nondet = false; }
    if i { proof.retry_nondet = false; }
    if c && i { proof.batch_nondet = false; }

    // Cap level
    if c && i {
        proof = proof.cap(Level::ConvergentLattice);
    } else if c && real_input_ck.is_exactly_once() {
        proof = proof.cap(Level::ConvergentMultiset);
    }

    proof.trace.push(pstep(node, "discharged", if c && i { "c+i fold" } else if c { "commutative fold" } else { "fold" }));
    proof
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
    match node { HydroNode::CycleSource { cycle_id, .. } => Some(*cycle_id), _ => children(node).into_iter().find_map(find_cycle_id) }
}

// ─── Entry point ─────────────────────────────────────────────────────────────

pub fn analyze(ir: &HydroIr) -> CoordinationReport {
    let sh = build_shared_index(ir);
    let rules = rules::load_rules();

    // Cycle fixpoint: iterate until nondet flags stabilize.
    // Flags propagate monotonically (false→true only), so this converges
    // in at most N iterations where N = number of cycles.
    let mut cy = Cycles::new();
    for root in ir {
        if let HydroRoot::CycleSink { cycle_id, .. } = root { cy.insert(*cycle_id, Proof::new()); }
    }
    let max_iterations = cy.len() + 1;
    for _ in 0..max_iterations {
        let mut changed = false;
        for root in ir {
            if let HydroRoot::CycleSink { cycle_id, input, .. } = root {
                let p = analyze_node(input, &cy, &sh, &rules);
                let old = cy.get(cycle_id);
                if old.map_or(true, |o| o.inconsistent != p.inconsistent || o.batch_nondet != p.batch_nondet
                    || o.ordering_nondet != p.ordering_nondet || o.retry_nondet != p.retry_nondet) { changed = true; }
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

        let failed_goals = if level == Level::Inconsistent {
            vec![FailedGoal {
                goal: level_label(sink_lvl).to_string(),
                would_achieve: sink_lvl.as_str().to_string(),
                blocked_by: proof.inconsistent_reason.unwrap_or_else(|| "unknown".into()),
                span: trace.iter().find(|s| s.action == "failed").and_then(|s| s.span.clone()),
            }]
        } else { vec![] };

        sinks.push(SinkResult {
            name, goal: level_label(level).to_string(), proved: !proof.inconsistent,
            consistency: level.as_str().to_string(), trace, failed_goals,
        });
    }

    CoordinationReport { sinks }
}
