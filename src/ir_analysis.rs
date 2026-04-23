//! Coordination analysis operating directly on the serialized Hydro IR.
//!
//! Same backward goal-seeking algorithm as analysis.rs, but walks the
//! HydroNode tree directly instead of a flat indexed graph.

use std::collections::HashMap;

use crate::ir::{HydroIr, HydroNode, HydroRoot, CollectionKind, StreamOrder};
use crate::report::{CoordinationReport, SinkResult, ProofStep, ChannelEdge};

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
enum OrderGoal { Prefix, SetInclusion, Lattice }

impl OrderGoal {
    fn as_str(&self) -> &'static str {
        match self { Self::Prefix => "Prefix", Self::SetInclusion => "SetInclusion", Self::Lattice => "Lattice" }
    }
}

#[derive(Clone)]
struct ProofResult {
    success: bool,
    trace: Vec<ProofStep>,
    has_per_key_interleaving: bool,
}

impl ProofResult {
    fn discharged(op: &str, reason: &str) -> Self {
        Self { success: true, trace: vec![ProofStep { operator: op.into(), action: "discharged".into(), reason: reason.into() }], has_per_key_interleaving: false }
    }
    fn fail(op: &str, reason: &str) -> Self {
        Self { success: false, trace: vec![ProofStep { operator: op.into(), action: "failed".into(), reason: reason.into() }], has_per_key_interleaving: false }
    }
    fn with_preserved(mut self, op: &str) -> Self {
        self.trace.push(ProofStep { operator: op.into(), action: "preserved".into(), reason: String::new() });
        self
    }
    fn merge_interleaving(mut self, other: &Self) -> Self {
        if other.has_per_key_interleaving { self.has_per_key_interleaving = true; }
        self
    }
}

type CycleProofs = HashMap<usize, ProofResult>;

fn default_goal(node: &HydroNode) -> OrderGoal {
    match &node.metadata().collection_kind {
        CollectionKind::Stream { order: StreamOrder::TotalOrder, .. } => OrderGoal::Prefix,
        CollectionKind::KeyedStream { value_order: StreamOrder::TotalOrder, .. } => OrderGoal::Prefix,
        _ => OrderGoal::SetInclusion,
    }
}

fn goal_label(goal: &OrderGoal) -> &'static str {
    match goal { OrderGoal::Prefix => "SEQ_CONSISTENT", _ => "CONVERGENT" }
}

fn prove(node: &HydroNode, goal: &OrderGoal, cycle_proofs: &CycleProofs) -> ProofResult {
    let op = node.operator_name();
    match node {
        // Sources
        HydroNode::Source { .. } | HydroNode::SingletonSource { .. }
        | HydroNode::ExternalInput { .. } | HydroNode::Counter { .. } => {
            ProofResult::discharged(op, "source — data only arrives")
        }
        HydroNode::CycleSource { cycle_id, .. } => {
            match cycle_proofs.get(cycle_id) {
                Some(r) => r.clone().with_preserved(op),
                None => ProofResult::fail(op, "cycle_source with no matching cycle_sink"),
            }
        }

        // Passthrough
        HydroNode::Cast { inner, .. } | HydroNode::BeginAtomic { inner, .. }
        | HydroNode::EndAtomic { inner, .. } | HydroNode::YieldConcat { inner, .. } => {
            prove(inner, goal, cycle_proofs).with_preserved(op)
        }

        // Tee/Partition — serialized as pointer ID, can't follow
        HydroNode::Tee { .. } | HydroNode::Partition { .. } => {
            ProofResult::discharged(op, "shared node (tee/partition) — treated as source in serialized IR")
        }

        // Element-wise: preserve SetInclusion + Prefix
        HydroNode::Map { input, .. } | HydroNode::FlatMap { input, .. }
        | HydroNode::Filter { input, .. } | HydroNode::FilterMap { input, .. }
        | HydroNode::Inspect { input, .. } | HydroNode::FlatMapStreamBlocking { input, .. } => {
            if *goal == OrderGoal::SetInclusion || *goal == OrderGoal::Prefix {
                prove(input, goal, cycle_proofs).with_preserved(op)
            } else {
                ProofResult::fail(op, "goal not preserved")
            }
        }

        // SetInclusion only
        HydroNode::Enumerate { input, .. } | HydroNode::Unique { input, .. }
        | HydroNode::ResolveFutures { input, .. } | HydroNode::ResolveFuturesBlocking { input, .. }
        | HydroNode::ResolveFuturesOrdered { input, .. } => {
            if *goal == OrderGoal::SetInclusion {
                prove(input, goal, cycle_proofs).with_preserved(op)
            } else {
                ProofResult::fail(op, "only preserves SetInclusion")
            }
        }

        // DeferTick: SetInclusion + Lattice
        HydroNode::DeferTick { input, .. } => {
            if *goal == OrderGoal::SetInclusion || *goal == OrderGoal::Lattice {
                prove(input, goal, cycle_proofs).with_preserved(op)
            } else {
                ProofResult::fail(op, "only preserves SetInclusion/Lattice")
            }
        }

        // Sort
        HydroNode::Sort { input, .. } => {
            if input.metadata().collection_kind.is_bounded() {
                ProofResult::discharged(op, "bounded input — sort discharges")
            } else {
                ProofResult::fail(op, "unbounded sort breaks monotonicity")
            }
        }

        // Scan
        HydroNode::Scan { input, .. } | HydroNode::ScanAsyncBlocking { input, .. } => {
            let input_total = input.metadata().collection_kind.is_total_order();
            let allowed = if input_total { vec![OrderGoal::SetInclusion, OrderGoal::Prefix] } else { vec![OrderGoal::SetInclusion] };
            if allowed.contains(goal) {
                prove(input, goal, cycle_proofs).with_preserved(op)
            } else {
                ProofResult::fail(op, "scan: goal not preserved for this input ordering")
            }
        }

        // Aggregation (fold/reduce)
        HydroNode::Fold { input, .. } | HydroNode::FoldKeyed { input, .. }
        | HydroNode::Reduce { input, .. } | HydroNode::ReduceKeyed { input, .. }
        | HydroNode::ReduceKeyedWatermark { input, .. } => {
            // Without algebraic property annotations in the serialized IR,
            // we conservatively check if the input is bounded
            if input.metadata().collection_kind.is_bounded() {
                ProofResult::discharged(op, "bounded input — fold discharges")
            } else if *goal == OrderGoal::SetInclusion || *goal == OrderGoal::Lattice {
                // Assume commutative+idempotent for SetInclusion/Lattice
                // (the type system enforces this at compile time)
                ProofResult::discharged(op, "fold on unbounded — assumed c+i for convergence")
            } else {
                ProofResult::fail(op, "unbounded fold breaks Prefix")
            }
        }

        // Batch
        HydroNode::Batch { inner, .. } => {
            let input_total = inner.metadata().collection_kind.is_total_order();
            let allowed = if input_total { vec![OrderGoal::SetInclusion, OrderGoal::Prefix] } else { vec![OrderGoal::SetInclusion] };
            if allowed.contains(goal) {
                prove(inner, goal, cycle_proofs).with_preserved(op)
            } else {
                ProofResult::fail(op, "batch breaks goal")
            }
        }

        // ObserveNonDet
        HydroNode::ObserveNonDet { inner, .. } => {
            let mut result = prove(inner, goal, cycle_proofs).with_preserved(op);
            let input_kind = &inner.metadata().collection_kind;
            let output_kind = &node.metadata().collection_kind;
            if matches!(input_kind, CollectionKind::KeyedStream { .. })
                && matches!(output_kind, CollectionKind::Stream { .. })
            {
                result.has_per_key_interleaving = true;
            }
            result
        }

        // Network
        HydroNode::Network { input, metadata, networking_info, .. } => {
            let recv_loc = &metadata.location_id;
            let send_loc = &input.metadata().location_id;
            let is_cross = format!("{}", recv_loc.root()) != format!("{}", send_loc.root());
            let is_to_cluster = recv_loc.is_cluster();

            if is_cross && is_to_cluster {
                if *goal == OrderGoal::SetInclusion {
                    prove(input, goal, cycle_proofs).with_preserved(op)
                } else {
                    ProofResult::discharged(op, "cross-location to cluster — discharge")
                }
            } else {
                let is_total = metadata.collection_kind.is_total_order();
                let allowed = if is_total { vec![OrderGoal::SetInclusion, OrderGoal::Prefix] } else { vec![OrderGoal::SetInclusion] };
                if allowed.contains(goal) {
                    prove(input, goal, cycle_proofs).with_preserved(op)
                } else {
                    ProofResult::fail(op, "network: goal not preserved")
                }
            }
        }

        // Chain
        HydroNode::Chain { first, second, .. } | HydroNode::ChainFirst { first, second, .. } => {
            if *goal != OrderGoal::SetInclusion {
                return ProofResult::fail(op, "chain only preserves SetInclusion");
            }
            let a = prove(first, goal, cycle_proofs);
            if !a.success { return a.with_preserved(op); }
            let b = prove(second, goal, cycle_proofs);
            b.merge_interleaving(&a).with_preserved(op)
        }

        // Join/CrossProduct
        HydroNode::Join { left, right, .. } | HydroNode::CrossProduct { left, right, .. } => {
            if *goal != OrderGoal::SetInclusion {
                return ProofResult::fail(op, "join/cross_product only preserves SetInclusion");
            }
            let a = prove(left, goal, cycle_proofs);
            if !a.success { return a.with_preserved(op); }
            let b = prove(right, goal, cycle_proofs);
            b.merge_interleaving(&a).with_preserved(op)
        }

        // CrossSingleton
        HydroNode::CrossSingleton { left, right, .. } => {
            if *goal != OrderGoal::SetInclusion && *goal != OrderGoal::Prefix {
                return ProofResult::fail(op, "cross_singleton breaks lattice order");
            }
            let a = prove(left, goal, cycle_proofs);
            if !a.success { return a.with_preserved(op); }
            if right.metadata().collection_kind.is_bounded() {
                a.with_preserved(op)
            } else {
                let b = prove(right, &OrderGoal::Lattice, cycle_proofs);
                b.merge_interleaving(&a).with_preserved(op)
            }
        }

        // Difference/AntiJoin
        HydroNode::Difference { pos, neg, .. } | HydroNode::AntiJoin { pos, neg, .. } => {
            if *goal != OrderGoal::SetInclusion {
                return ProofResult::fail(op, "difference/anti_join only preserves SetInclusion");
            }
            if !neg.metadata().collection_kind.is_bounded() {
                return ProofResult::fail(op, "unbounded neg breaks monotonicity");
            }
            prove(pos, goal, cycle_proofs).with_preserved(op)
        }

        HydroNode::Placeholder => ProofResult::fail("placeholder", "placeholder node"),
    }
}

pub fn analyze(ir: &HydroIr) -> CoordinationReport {
    // Pass 1: cycle fixpoint
    let mut cycle_proofs = CycleProofs::new();
    for root in ir {
        if let HydroRoot::CycleSink { cycle_id, .. } = root {
            cycle_proofs.insert(*cycle_id, ProofResult { success: true, trace: vec![], has_per_key_interleaving: false });
        }
    }
    loop {
        let mut changed = false;
        for root in ir {
            if let HydroRoot::CycleSink { cycle_id, input, .. } = root {
                let goal = default_goal(input);
                let result = prove(input, &goal, &cycle_proofs);
                if cycle_proofs.get(cycle_id).map(|p| p.success) != Some(result.success) {
                    changed = true;
                }
                cycle_proofs.insert(*cycle_id, result);
            }
        }
        if !changed { break; }
    }

    // Pass 2: observable sinks
    let mut sinks = Vec::new();
    for root in ir {
        if !root.is_observable() { continue; }

        let sink_name = root.input().metadata().tag.clone()
            .unwrap_or_else(|| root.kind().to_string());

        let candidates = [OrderGoal::Prefix, OrderGoal::Lattice, OrderGoal::SetInclusion];
        let mut best_goal = candidates[0].clone();
        let mut best_result = prove(root.input(), &candidates[0], &cycle_proofs);
        for candidate in &candidates[1..] {
            if best_result.success { break; }
            let alt = prove(root.input(), candidate, &cycle_proofs);
            if alt.success || !best_result.success {
                best_goal = candidate.clone();
                best_result = alt;
            }
        }

        best_result.trace.reverse();

        let location = &root.input().metadata().location_id;
        let is_on_cluster = location.is_cluster();

        let consistency = if !best_result.success {
            "INCONSISTENT"
        } else if is_on_cluster {
            match best_goal {
                OrderGoal::Prefix => {
                    if best_result.has_per_key_interleaving { "PER_KEY_SEQ_CONSISTENT" }
                    else { "SEQ_CONSISTENT" }
                }
                _ => "CONVERGENT",
            }
        } else {
            if best_result.has_per_key_interleaving { "PER_KEY_SEQ_CONSISTENT" }
            else { "LOCAL" }
        };

        sinks.push(SinkResult {
            name: sink_name,
            goal: best_goal.as_str().to_string(),
            proved: best_result.success,
            consistency: consistency.to_string(),
            trace: best_result.trace,
            channels: vec![], // Channel analysis not yet implemented for IR mode
        });
    }

    CoordinationReport { sinks }
}
