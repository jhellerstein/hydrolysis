//! Table-driven coordination analysis on serialized Hydro IR.
//! Rules are defined in rules.yaml and loaded at compile time.

use std::collections::HashMap;

use crate::ir::{HydroIr, HydroNode, HydroRoot, CollectionKind, StreamOrder};
use crate::report::{CoordinationReport, SinkResult, ProofStep, FailedGoal};
use crate::rules::{self, RuleTable, GoalSpec};

// ─── Shared node index ───────────────────────────────────────────────────────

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

fn first_input(node: &HydroNode) -> Option<&HydroNode> {
    children(node).into_iter().next()
}

// ─── Types ───────────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Goal { Prefix, MultisetInclusion, SetInclusion, Lattice }

impl Goal {
    pub fn label(&self) -> &'static str {
        match self {
            Goal::Prefix => "Prefix",
            Goal::MultisetInclusion => "MultisetInclusion",
            Goal::SetInclusion => "SetInclusion",
            Goal::Lattice => "Lattice",
        }
    }
    fn compatible_with(&self, ck: &CollectionKind) -> bool {
        match self {
            Goal::MultisetInclusion => ck.is_exactly_once(),
            Goal::Lattice => matches!(ck, CollectionKind::Singleton { .. } | CollectionKind::KeyedSingleton { .. }),
            _ => true,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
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

fn goal_level(goal: &Goal) -> Level {
    match goal {
        Goal::Prefix => Level::SeqConsistent,
        Goal::MultisetInclusion => Level::ConvergentMultiset,
        Goal::SetInclusion => Level::ConvergentSet,
        Goal::Lattice => Level::ConvergentLattice,
    }
}

pub fn level_goal(level: Level) -> &'static str {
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

// ─── Proof result ────────────────────────────────────────────────────────────

#[derive(Clone)]
struct Proof {
    success: bool,
    trace: Vec<ProofStep>,
    max_level: Level,
    batch_nondet: bool,
}

impl Proof {
    fn ok_at(node: &HydroNode, reason: &str) -> Self {
        Self { success: true, trace: vec![pstep(node, "discharged", reason)], max_level: Level::SeqConsistent, batch_nondet: false }
    }
    fn fail_at(node: &HydroNode, reason: &str) -> Self {
        Self { success: false, trace: vec![pstep(node, "failed", reason)], max_level: Level::Inconsistent, batch_nondet: false }
    }
    fn preserved_at(mut self, node: &HydroNode) -> Self {
        self.trace.push(pstep(node, "preserved", ""));
        self
    }
    fn preserved(mut self, op: &str) -> Self {
        self.trace.push(ProofStep { operator: op.into(), action: "preserved".into(), reason: String::new(), span: None });
        self
    }
    fn cap(mut self, l: Level) -> Self { self.max_level = self.max_level.min(l); self }
    fn merge(mut self, o: &Self) -> Self {
        self.max_level = self.max_level.min(o.max_level);
        self.batch_nondet |= o.batch_nondet;
        self
    }
    fn level(&self, goal: &Goal) -> Level {
        if !self.success { return Level::Inconsistent; }
        if self.batch_nondet { return Level::Local; }
        self.max_level.min(goal_level(goal))
    }
}

fn pstep(node: &HydroNode, action: &str, reason: &str) -> ProofStep {
    ProofStep {
        operator: node.operator_name().into(),
        action: action.into(),
        reason: reason.into(),
        span: node.metadata().op.span.clone(),
    }
}

// ─── Table-driven proof ──────────────────────────────────────────────────────

type Cycles = HashMap<usize, Proof>;

fn prove<'a>(node: &'a HydroNode, goal: &Goal, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    // Handle cycle_source specially (not in table — needs cycle lookup)
    if let HydroNode::CycleSource { cycle_id, .. } = node {
        return cy.get(cycle_id).cloned()
            .unwrap_or_else(|| Proof::fail_at(node, "no cycle_sink"))
            .preserved_at(node);
    }
    if let HydroNode::Placeholder = node {
        return Proof::fail_at(node, "placeholder");
    }

    let op = node.operator_name();
    let rule = match rules.get(op) {
        Some(r) => r,
        None => return Proof::fail_at(node, "unknown operator"),
    };

    // Phase 1: determine if proof passes
    let mut proof = match rule.phase1.action.as_str() {
        "discharge" => {
            // Check condition
            if let Some(cond) = &rule.phase1.condition {
                if !check_condition(cond, node) {
                    return Proof::fail_at(node, &format!("condition not met: {cond}"));
                }
            }
            Proof::ok_at(node, op)
        }
        "preserve" => {
            // Check goal is allowed
            let goal_str = goal.label();
            let allowed = rule.phase1.goals.allows(goal_str)
                || rule.phase1.goals_if_total_order_input.contains(&goal_str.to_string())
                    && first_input(node).map_or(false, |i| i.metadata().collection_kind.is_total_order());

            if !allowed {
                return Proof::fail_at(node, &format!("{op}: goal {goal_str} not preserved"));
            }

            // Check condition
            if let Some(cond) = &rule.phase1.condition {
                if !check_condition(cond, node) {
                    return Proof::fail_at(node, &format!("{op}: condition not met: {cond}"));
                }
            }

            // Recurse into inputs based on rule
            prove_inputs(node, goal, cy, sh, rules, &rule.phase1)
        }
        "algebraic" => prove_algebraic(node, goal, cy, sh, rules),
        "custom_network" => prove_network(node, goal, cy, sh, rules),
        "custom_chain" => prove_chain(node, goal, cy, sh, rules),
        _ => Proof::fail_at(node, &format!("unknown action: {}", rule.phase1.action)),
    };

    // Phase 2: apply effects
    apply_phase2(&mut proof, node, &rule.phase2);

    proof
}

fn prove_inputs<'a>(node: &'a HydroNode, goal: &Goal, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable, phase1: &rules::Phase1Rule) -> Proof {
    // Handle shared node follow
    if phase1.follow.as_deref() == Some("shared") {
        if let HydroNode::Tee { inner, .. } | HydroNode::Partition { inner, .. } = node {
            return match inner.node.as_deref().or_else(|| sh.get(&inner.id).copied()) {
                Some(n) => prove(n, goal, cy, sh, rules).preserved_at(node),
                None => Proof::fail_at(node, "shared node not found"),
            };
        }
    }

    let inputs_mode = phase1.inputs.as_deref().unwrap_or("single");
    match inputs_mode {
        "both" => {
            // Both inputs must prove the goal (join, cross_product)
            let kids = children(node);
            let a = prove(kids[0], goal, cy, sh, rules);
            if !a.success { return a.preserved(node.operator_name()); }
            prove(kids[1], goal, cy, sh, rules).merge(&a).preserved_at(node)
        }
        "left_only" => {
            let kids = children(node);
            prove(kids[0], goal, cy, sh, rules).preserved_at(node)
        }
        "pos_only" => {
            if let HydroNode::Difference { pos, .. } | HydroNode::AntiJoin { pos, .. } = node {
                prove(pos, goal, cy, sh, rules).preserved_at(node)
            } else { Proof::fail_at(node, "expected pos input") }
        }
        "custom_cross_singleton" => {
            if let HydroNode::CrossSingleton { left, right, .. } = node {
                let a = prove(left, goal, cy, sh, rules);
                if !a.success { return a.preserved(node.operator_name()); }
                if right.metadata().collection_kind.is_bounded() {
                    a.preserved(node.operator_name())
                } else {
                    prove(right, &Goal::Lattice, cy, sh, rules).merge(&a).preserved_at(node)
                }
            } else { Proof::fail_at(node, "expected cross_singleton") }
        }
        _ => {
            // Single input (default)
            match first_input(node) {
                Some(input) => prove(input, goal, cy, sh, rules).preserved_at(node),
                None => Proof::ok_at(node, "no input"),
            }
        }
    }
}

fn check_condition(cond: &str, node: &HydroNode) -> bool {
    match cond {
        "bounded_input" => first_input(node).map_or(false, |i| i.metadata().collection_kind.is_bounded()),
        "right_bounded" => {
            let kids = children(node);
            kids.get(1).map_or(false, |r| r.metadata().collection_kind.is_bounded())
        }
        "neg_bounded" => {
            match node {
                HydroNode::Difference { neg, .. } | HydroNode::AntiJoin { neg, .. } =>
                    neg.metadata().collection_kind.is_bounded(),
                _ => false,
            }
        }
        _ => true,
    }
}

fn parse_level(s: &str) -> Level {
    match s {
        "SeqConsistent" => Level::SeqConsistent,
        "PerKeySeq" => Level::PerKeySeq,
        "ConvergentMultiset" => Level::ConvergentMultiset,
        "ConvergentSet" => Level::ConvergentSet,
        "ConvergentLattice" => Level::ConvergentLattice,
        "Local" => Level::Local,
        _ => Level::SeqConsistent,
    }
}

fn apply_phase2(proof: &mut Proof, node: &HydroNode, phase2: &rules::Phase2Rule) {
    // batch_nondet effects
    match phase2.batch_nondet.as_deref() {
        Some("clear") => { proof.batch_nondet = false; }
        Some("set") => { proof.batch_nondet = true; }
        _ => {}
    }

    // Custom nondet logic for ObserveNonDet
    if phase2.custom.as_deref() == Some("nondet") {
        if let HydroNode::ObserveNonDet { inner, trusted, .. } = node {
            if !trusted {
                let is_key_interleave =
                    matches!(&inner.metadata().collection_kind, CollectionKind::KeyedStream { .. })
                    && matches!(&node.metadata().collection_kind, CollectionKind::Stream { .. });
                let is_batch_nondet =
                    !inner.metadata().collection_kind.is_bounded()
                    && node.metadata().collection_kind.is_bounded();
                if is_key_interleave {
                    proof.max_level = proof.max_level.min(Level::PerKeySeq);
                } else if is_batch_nondet {
                    proof.batch_nondet = true;
                }
            }
        }
    }

    if let Some(cap) = &phase2.cap_level {
        proof.max_level = proof.max_level.min(parse_level(cap));
    }
}

// ─── Custom operator logic ───────────────────────────────────────────────────

fn prove_algebraic<'a>(node: &'a HydroNode, goal: &Goal, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    let input = first_input(node).unwrap();
    let (c, i, _) = node.algebraic_properties();
    let op = node.operator_name();
    let alg = rules.get(op).and_then(|r| r.algebraic.as_ref())
        .expect("algebraic rules missing for operator");

    let case = if input.metadata().collection_kind.is_bounded() {
        &alg.bounded
    } else if c && i {
        &alg.unbounded_ci
    } else if c && input.metadata().collection_kind.is_exactly_once() {
        &alg.unbounded_c_exactlyonce
    } else {
        &alg.unbounded_fail
    };

    match case.action.as_str() {
        "discharge" => {
            let mut p = Proof::ok_at(node, &format!("{op}: {}", case.reason.as_deref().unwrap_or("discharged")));
            if let Some(cap) = &case.cap_level {
                p = p.cap(parse_level(cap));
            }
            if case.batch_nondet.as_deref() == Some("propagate") {
                let input_proof = prove(input, goal, cy, sh, rules);
                p.batch_nondet = input_proof.batch_nondet;
            }
            p
        }
        "fail" => {
            let mut missing = Vec::new();
            if !c { missing.push("commutative"); }
            if !i { missing.push("idempotent"); }
            let reason = format!("{}: {}", case.reason.as_deref().unwrap_or("failed"), missing.join(", "));
            Proof::fail_at(node, &reason)
        }
        _ => Proof::fail_at(node, "unknown algebraic action"),
    }
}

fn prove_network<'a>(node: &'a HydroNode, goal: &Goal, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    let input = first_input(node).unwrap();
    let metadata = node.metadata();
    let recv = &metadata.location_id;
    let send = &input.metadata().location_id;
    let cross = format!("{}", recv.root()) != format!("{}", send.root());
    let to_cluster = recv.is_cluster();
    let total = metadata.collection_kind.is_total_order();

    if cross && to_cluster {
        if matches!(goal, Goal::SetInclusion | Goal::MultisetInclusion) {
            prove(input, goal, cy, sh, rules).preserved_at(node)
        } else {
            Proof::ok_at(node, "cross-location to cluster")
        }
    } else {
        let allowed = matches!(goal, Goal::SetInclusion | Goal::MultisetInclusion)
            || (*goal == Goal::Prefix && total);
        if allowed {
            prove(input, goal, cy, sh, rules).preserved_at(node)
        } else {
            Proof::fail_at(node, "network: goal not preserved")
        }
    }
}

fn prove_chain<'a>(node: &'a HydroNode, goal: &Goal, cy: &Cycles, sh: &SharedIndex<'a>, rules: &RuleTable) -> Proof {
    let kids = children(node);
    let (first, second) = (kids[0], kids[1]);

    if first.metadata().collection_kind.is_bounded() {
        let a = prove(first, goal, cy, sh, rules);
        if !a.success { return a.preserved(node.operator_name()); }
        prove(second, goal, cy, sh, rules).merge(&a).preserved_at(node)
    } else {
        if !matches!(goal, Goal::SetInclusion | Goal::MultisetInclusion) {
            return Proof::fail_at(node, "chain: unbounded first needs SetInclusion");
        }
        let a = prove(first, goal, cy, sh, rules);
        if !a.success { return a.preserved(node.operator_name()); }
        prove(second, goal, cy, sh, rules).merge(&a).preserved_at(node)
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

// ─── Entry point ─────────────────────────────────────────────────────────────

fn default_goal(node: &HydroNode) -> Goal {
    match &node.metadata().collection_kind {
        CollectionKind::Stream { order: StreamOrder::TotalOrder, .. }
        | CollectionKind::KeyedStream { value_order: StreamOrder::TotalOrder, .. } => Goal::Prefix,
        _ => Goal::SetInclusion,
    }
}

pub fn analyze(ir: &HydroIr) -> CoordinationReport {
    let sh = build_shared_index(ir);
    let rules = rules::load_rules();

    // Cycle fixpoint
    let mut cy = Cycles::new();
    for root in ir {
        if let HydroRoot::CycleSink { cycle_id, .. } = root {
            cy.insert(*cycle_id, Proof { success: true, trace: vec![], max_level: Level::SeqConsistent, batch_nondet: false });
        }
    }
    loop {
        let mut changed = false;
        for root in ir {
            if let HydroRoot::CycleSink { cycle_id, input, .. } = root {
                let g = default_goal(input);
                let p = prove(input, &g, &cy, &sh, &rules);
                if cy.get(cycle_id).map(|x| x.success) != Some(p.success) { changed = true; }
                cy.insert(*cycle_id, p);
            }
        }
        if !changed { break; }
    }

    // Observable sinks
    let mut sinks = Vec::new();
    for root in ir {
        if !root.is_observable() { continue; }
        let name = find_sink_name(root, ir, &sh).unwrap_or_else(|| root.kind().to_string());

        let mut best: Option<(Goal, Proof, Level)> = None;
        let mut failed_goals = Vec::new();
        let sink_ck = &root.input().metadata().collection_kind;

        for goal in &[Goal::Prefix, Goal::Lattice, Goal::MultisetInclusion, Goal::SetInclusion] {
            if !goal.compatible_with(sink_ck) { continue; }
            let p = prove(root.input(), goal, &cy, &sh, &rules);
            let l = p.level(goal);
            if best.as_ref().is_none_or(|(_, _, bl)| l > *bl) {
                best = Some((goal.clone(), p, l));
            } else {
                let (blocked_by, span) = if !p.success {
                    let fail_step = p.trace.iter().find(|s| s.action == "failed");
                    (
                        fail_step.map(|s| format!("{}: {}", s.operator, s.reason)).unwrap_or_else(|| "unknown".into()),
                        fail_step.and_then(|s| s.span.clone()),
                    )
                } else if p.batch_nondet {
                    ("unresolved batch nondeterminism (nondet!())".into(), None)
                } else {
                    ("capped by fold".into(), None)
                };
                failed_goals.push(FailedGoal {
                    goal: goal.label().to_string(),
                    would_achieve: goal_level(goal).as_str().to_string(),
                    blocked_by,
                    span,
                });
            }
        }

        let (_goal, proof, level) = best.unwrap();
        let mut trace = proof.trace;
        trace.reverse();

        sinks.push(SinkResult {
            name, goal: level_goal(level).to_string(), proved: proof.success,
            consistency: level.as_str().to_string(), trace, failed_goals,
        });
    }

    CoordinationReport { sinks }
}
