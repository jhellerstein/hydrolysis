//! Backward goal-seeking coordination analysis.
//!
//! For each observable sink, walks backward through the IR graph carrying a
//! proof goal (Prefix / SetInclusion / Lattice). Each operator either
//! discharges, preserves, or breaks the goal.

use std::collections::{HashMap, HashSet};

use crate::graph::{IndexedGraph, Node};
use crate::report::{ChannelEdge, CoordinationReport, ProofStep, SinkResult};

// ---------------------------------------------------------------------------
// Goals and labels
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum OrderGoal {
    Prefix,
    SetInclusion,
    Lattice,
}

impl OrderGoal {
    fn as_str(&self) -> &'static str {
        match self {
            OrderGoal::Prefix => "Prefix",
            OrderGoal::SetInclusion => "SetInclusion",
            OrderGoal::Lattice => "Lattice",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsistencyLabel {
    SeqConsistent,
    PerKeySeqConsistent,
    Convergent,
    Local,
    Inconsistent,
}

impl ConsistencyLabel {
    fn as_str(&self) -> &'static str {
        match self {
            Self::SeqConsistent => "SEQ_CONSISTENT",
            Self::PerKeySeqConsistent => "PER_KEY_SEQ_CONSISTENT",
            Self::Convergent => "CONVERGENT",
            Self::Local => "LOCAL",
            Self::Inconsistent => "INCONSISTENT",
        }
    }

    fn strength(&self) -> u8 {
        match self {
            Self::SeqConsistent => 4,
            Self::PerKeySeqConsistent => 3,
            Self::Convergent => 2,
            Self::Local => 1,
            Self::Inconsistent => 0,
        }
    }
}

fn goal_label(goal: &OrderGoal) -> ConsistencyLabel {
    match goal {
        OrderGoal::Prefix => ConsistencyLabel::SeqConsistent,
        OrderGoal::SetInclusion | OrderGoal::Lattice => ConsistencyLabel::Convergent,
    }
}

// ---------------------------------------------------------------------------
// Proof result
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ProofResult {
    success: bool,
    trace: Vec<ProofStep>,
    has_per_key_interleaving: bool,
}

impl ProofResult {
    fn discharged(op: &str, reason: &str) -> Self {
        Self {
            success: true,
            trace: vec![ProofStep {
                operator: op.to_string(),
                action: "discharged".into(),
                reason: reason.into(),
            }],
            has_per_key_interleaving: false,
        }
    }

    fn fail(op: &str, reason: &str) -> Self {
        Self {
            success: false,
            trace: vec![ProofStep {
                operator: op.to_string(),
                action: "failed".into(),
                reason: reason.into(),
            }],
            has_per_key_interleaving: false,
        }
    }

    fn with_preserved(mut self, op: &str) -> Self {
        self.trace.push(ProofStep {
            operator: op.to_string(),
            action: "preserved".into(),
            reason: String::new(),
        });
        self
    }

    fn merge_interleaving(mut self, other: &ProofResult) -> Self {
        self.has_per_key_interleaving =
            self.has_per_key_interleaving || other.has_per_key_interleaving;
        self
    }
}

// ---------------------------------------------------------------------------
// Proof cache
// ---------------------------------------------------------------------------

type ProofCache = HashMap<(usize, OrderGoal), ProofResult>;
type CycleProofs = HashMap<usize, ProofResult>;

// ---------------------------------------------------------------------------
// Core backward walk
// ---------------------------------------------------------------------------

fn prove(
    graph: &IndexedGraph,
    node_id: usize,
    goal: &OrderGoal,
    cycle_proofs: &CycleProofs,
    cache: &mut ProofCache,
) -> ProofResult {
    let cache_key = (node_id, goal.clone());
    if let Some(cached) = cache.get(&cache_key) {
        return cached.clone();
    }

    let node = graph.node(node_id);
    let op = node.operator.as_str();

    let result = prove_inner(graph, node_id, node, op, goal, cycle_proofs, cache);

    cache.insert(cache_key, result.clone());
    result
}

fn prove_inner(
    graph: &IndexedGraph,
    node_id: usize,
    node: &Node,
    op: &str,
    goal: &OrderGoal,
    cycle_proofs: &CycleProofs,
    cache: &mut ProofCache,
) -> ProofResult {
    match op {
        // Sources — discharge
        "source" | "singleton_source" | "external_input" | "counter" => {
            ProofResult::discharged(op, "source — data only arrives")
        }

        // CycleSource — inherit from cycle proof
        "cycle_source" => {
            if let Some(cycle_id) = node.cycle_id {
                match cycle_proofs.get(&cycle_id) {
                    Some(r) => r.clone().with_preserved(op),
                    None => ProofResult::fail(op, "cycle_source with no matching cycle_sink"),
                }
            } else {
                ProofResult::fail(op, "cycle_source missing cycle_id")
            }
        }

        // Passthrough
        "cast" | "begin_atomic" | "end_atomic" | "yield_concat" | "tee" | "partition" => {
            let input = graph.single_input(node_id);
            match input {
                Some(inp) => prove(graph, inp, goal, cycle_proofs, cache).with_preserved(op),
                None => ProofResult::discharged(op, "passthrough with no input"),
            }
        }

        // Element-wise: preserve SetInclusion + Prefix
        "map" | "flat_map" | "filter" | "filter_map" | "inspect"
        | "flat_map_stream_blocking" => {
            preserve_or_fail(graph, node_id, op, goal, &[OrderGoal::SetInclusion, OrderGoal::Prefix], cycle_proofs, cache)
        }

        // SetInclusion only
        "enumerate" | "unique" | "resolve_futures" | "resolve_futures_blocking"
        | "resolve_futures_ordered" => {
            preserve_or_fail(graph, node_id, op, goal, &[OrderGoal::SetInclusion], cycle_proofs, cache)
        }

        // DeferTick: SetInclusion + Lattice
        "defer_tick" => {
            preserve_or_fail(graph, node_id, op, goal, &[OrderGoal::SetInclusion, OrderGoal::Lattice], cycle_proofs, cache)
        }

        // Aggregation
        "fold" | "fold_keyed" | "reduce" | "reduce_keyed" | "reduce_keyed_watermark" => {
            prove_aggregation(graph, node_id, node, op, goal, cycle_proofs, cache)
        }

        // Sort
        "sort" => {
            let input_id = graph.single_input(node_id);
            let input_bounded = input_id
                .map(|i| graph.node(i).collection_kind.bounded)
                .unwrap_or(false);
            if input_bounded {
                ProofResult::discharged(op, "bounded input — sort discharges")
            } else {
                ProofResult::fail(op, "unbounded sort breaks monotonicity")
            }
        }

        // Scan
        "scan" | "scan_async_blocking" => {
            let input_id = graph.single_input(node_id);
            let input_total_order = input_id
                .map(|i| graph.node(i).collection_kind.order.as_deref() == Some("TotalOrder"))
                .unwrap_or(false);
            let allowed: &[OrderGoal] = if input_total_order {
                &[OrderGoal::SetInclusion, OrderGoal::Prefix]
            } else {
                &[OrderGoal::SetInclusion]
            };
            preserve_or_fail(graph, node_id, op, goal, allowed, cycle_proofs, cache)
        }

        // Network
        "network" => prove_network(graph, node_id, node, op, goal, cycle_proofs, cache),

        // JoinBounded: probe (left) preserves, build (right) must be bounded
        "join_bounded" => {
            let probe_id = graph.labeled_input(node_id, "left");
            let build_id = graph.labeled_input(node_id, "right");
            match (probe_id, build_id) {
                (Some(probe), Some(build)) => {
                    let p = prove(graph, probe, goal, cycle_proofs, cache);
                    if !p.success {
                        return p.with_preserved(op);
                    }
                    if graph.node(build).collection_kind.bounded {
                        ProofResult::discharged(op, "build input is bounded")
                            .merge_interleaving(&p)
                    } else {
                        ProofResult::fail(op, "unbounded build input breaks monotonicity")
                    }
                }
                _ => ProofResult::fail(op, "join_bounded missing labeled inputs"),
            }
        }

        // Chain/ChainFirst
        "chain" | "chain_first" => {
            let first_id = graph.labeled_input(node_id, "first");
            let second_id = graph.labeled_input(node_id, "second");
            match (first_id, second_id) {
                (Some(first), Some(second)) => {
                    let first_bounded = graph.node(first).collection_kind.bounded;
                    if first_bounded {
                        // Both branches must prove the goal
                        let a = prove(graph, first, goal, cycle_proofs, cache);
                        if !a.success {
                            return a.with_preserved(op);
                        }
                        let b = prove(graph, second, goal, cycle_proofs, cache);
                        b.merge_interleaving(&a).with_preserved(op)
                    } else {
                        // SetInclusion only
                        if *goal != OrderGoal::SetInclusion {
                            return ProofResult::fail(op, "unbounded first in chain breaks non-SetInclusion goal");
                        }
                        let a = prove(graph, first, goal, cycle_proofs, cache);
                        if !a.success {
                            return a.with_preserved(op);
                        }
                        let b = prove(graph, second, goal, cycle_proofs, cache);
                        b.merge_interleaving(&a).with_preserved(op)
                    }
                }
                _ => ProofResult::fail(op, "chain missing labeled inputs"),
            }
        }

        // Join/CrossProduct: both branches SetInclusion
        "join" | "cross_product" => {
            if *goal != OrderGoal::SetInclusion {
                return ProofResult::fail(op, "join/cross_product only preserves SetInclusion");
            }
            prove_two_branch(graph, node_id, op, goal, "left", "right", cycle_proofs, cache)
        }

        // CrossSingleton
        "cross_singleton" => {
            let left_id = graph.labeled_input(node_id, "left");
            let right_id = graph.labeled_input(node_id, "right");
            match (left_id, right_id) {
                (Some(left), Some(right)) => {
                    if *goal != OrderGoal::SetInclusion && *goal != OrderGoal::Prefix {
                        return ProofResult::fail(op, "cross_singleton breaks lattice order");
                    }
                    let a = prove(graph, left, goal, cycle_proofs, cache);
                    if !a.success {
                        return a.with_preserved(op);
                    }
                    if graph.node(right).collection_kind.bounded {
                        a.with_preserved(op)
                    } else {
                        let b = prove(graph, right, &OrderGoal::Lattice, cycle_proofs, cache);
                        b.merge_interleaving(&a).with_preserved(op)
                    }
                }
                _ => ProofResult::fail(op, "cross_singleton missing labeled inputs"),
            }
        }

        // Difference/AntiJoin
        "difference" | "anti_join" => {
            if *goal != OrderGoal::SetInclusion {
                return ProofResult::fail(op, "difference/anti_join only preserves SetInclusion");
            }
            let pos_id = graph.labeled_input(node_id, "pos");
            let neg_id = graph.labeled_input(node_id, "neg");
            match (pos_id, neg_id) {
                (Some(pos), Some(neg)) => {
                    if !graph.node(neg).collection_kind.bounded {
                        return ProofResult::fail(op, "unbounded neg input breaks monotonicity");
                    }
                    prove(graph, pos, goal, cycle_proofs, cache).with_preserved(op)
                }
                _ => ProofResult::fail(op, "difference/anti_join missing labeled inputs"),
            }
        }

        // Batch
        "batch" => {
            let input_id = graph.single_input(node_id);
            let input_total_order = input_id
                .map(|i| graph.node(i).collection_kind.order.as_deref() == Some("TotalOrder"))
                .unwrap_or(false);
            let allowed: &[OrderGoal] = if input_total_order {
                &[OrderGoal::SetInclusion, OrderGoal::Prefix]
            } else {
                &[OrderGoal::SetInclusion]
            };
            if !allowed.contains(goal) {
                return ProofResult::fail(op, "batch breaks goal");
            }
            match input_id {
                Some(inp) => prove(graph, inp, goal, cycle_proofs, cache).with_preserved(op),
                None => ProofResult::discharged(op, "batch with no input"),
            }
        }

        // ObserveNonDet: passthrough + detect per-key interleaving
        "observe_nondet" => {
            let input_id = graph.single_input(node_id);
            let mut result = match input_id {
                Some(inp) => prove(graph, inp, goal, cycle_proofs, cache).with_preserved(op),
                None => ProofResult::discharged(op, "observe_nondet with no input"),
            };
            // Detect per-key interleaving: input is KeyedStream, output is Stream
            if let Some(inp) = input_id {
                let input_kind = &graph.node(inp).collection_kind.variant;
                let output_kind = &node.collection_kind.variant;
                if input_kind == "KeyedStream" && output_kind == "Stream" {
                    result.has_per_key_interleaving = true;
                }
            }
            result
        }

        // Unknown operator — fail
        _ => ProofResult::fail(op, "unknown operator"),
    }
}

fn preserve_or_fail(
    graph: &IndexedGraph,
    node_id: usize,
    op: &str,
    goal: &OrderGoal,
    allowed: &[OrderGoal],
    cycle_proofs: &CycleProofs,
    cache: &mut ProofCache,
) -> ProofResult {
    if !allowed.contains(goal) {
        return ProofResult::fail(op, "goal not preserved by this operator");
    }
    match graph.single_input(node_id) {
        Some(inp) => prove(graph, inp, goal, cycle_proofs, cache).with_preserved(op),
        None => ProofResult::discharged(op, "no input"),
    }
}

fn prove_aggregation(
    graph: &IndexedGraph,
    node_id: usize,
    node: &Node,
    op: &str,
    goal: &OrderGoal,
    cycle_proofs: &CycleProofs,
    cache: &mut ProofCache,
) -> ProofResult {
    let props = node.algebraic_properties.as_ref();
    let is_comm = props.map(|p| p.commutative).unwrap_or(false);
    let is_idemp = props.map(|p| p.idempotent).unwrap_or(false);
    let is_assoc = props.map(|p| p.associative).unwrap_or(false);

    // Commutative + idempotent discharges SetInclusion and Lattice
    if is_comm && is_idemp && *goal != OrderGoal::Prefix {
        return ProofResult::discharged(op, "commutative + idempotent fold (lattice join)");
    }

    // Bounded input discharges any goal
    let input_id = graph.single_input(node_id);
    let input_bounded = input_id
        .map(|i| graph.node(i).collection_kind.bounded)
        .unwrap_or(false);
    if input_bounded {
        return ProofResult::discharged(op, "bounded input — finite aggregation");
    }

    // Prefix goal with associative fold: preserve to input
    if *goal == OrderGoal::Prefix && is_assoc {
        return match input_id {
            Some(inp) => prove(graph, inp, goal, cycle_proofs, cache).with_preserved(op),
            None => ProofResult::discharged(op, "no input"),
        };
    }

    ProofResult::fail(
        op,
        "unbounded input without lattice join proof (requires commutative + idempotent)",
    )
}

fn prove_network(
    graph: &IndexedGraph,
    node_id: usize,
    node: &Node,
    op: &str,
    goal: &OrderGoal,
    cycle_proofs: &CycleProofs,
    cache: &mut ProofCache,
) -> ProofResult {
    let recv_loc = &node.location_id;
    let input_id = graph.single_input(node_id);
    let send_loc = input_id.map(|i| &graph.node(i).location_id);

    let is_cross_location = send_loc.map(|s| s != recv_loc).unwrap_or(false);
    let is_to_cluster = graph.is_cluster_location(recv_loc);

    if is_cross_location && is_to_cluster {
        let is_static = graph.is_static_cluster(recv_loc);
        let ni = node.networking_info.as_ref();
        let is_durable = ni.map(|n| n.durable).unwrap_or(false);
        let is_gap_free = ni.map(|n| n.gap_free).unwrap_or(false);
        let no_late_joiners = is_static || is_durable;
        let complete_delivery = no_late_joiners && is_gap_free;

        if complete_delivery {
            return ProofResult::discharged(op, "complete delivery to cluster");
        }
        // Only SetInclusion preserved for incomplete delivery
        if *goal != OrderGoal::SetInclusion {
            return ProofResult::fail(op, "incomplete delivery breaks non-SetInclusion goal");
        }
        match input_id {
            Some(inp) => prove(graph, inp, goal, cycle_proofs, cache).with_preserved(op),
            None => ProofResult::discharged(op, "network with no input"),
        }
    } else {
        // Same-location or non-cluster: preserve based on output ordering
        let is_total = node.collection_kind.order.as_deref() == Some("TotalOrder");
        let allowed: &[OrderGoal] = if is_total {
            &[OrderGoal::SetInclusion, OrderGoal::Prefix]
        } else {
            &[OrderGoal::SetInclusion]
        };
        preserve_or_fail(graph, node_id, op, goal, allowed, cycle_proofs, cache)
    }
}

fn prove_two_branch(
    graph: &IndexedGraph,
    node_id: usize,
    op: &str,
    goal: &OrderGoal,
    left_label: &str,
    right_label: &str,
    cycle_proofs: &CycleProofs,
    cache: &mut ProofCache,
) -> ProofResult {
    let left_id = graph.labeled_input(node_id, left_label);
    let right_id = graph.labeled_input(node_id, right_label);
    match (left_id, right_id) {
        (Some(left), Some(right)) => {
            let a = prove(graph, left, goal, cycle_proofs, cache);
            if !a.success {
                return a.with_preserved(op);
            }
            let b = prove(graph, right, goal, cycle_proofs, cache);
            b.merge_interleaving(&a).with_preserved(op)
        }
        _ => ProofResult::fail(op, "missing labeled inputs"),
    }
}

// ---------------------------------------------------------------------------
// Channel analysis
// ---------------------------------------------------------------------------

fn analyze_channels(
    graph: &IndexedGraph,
    root_input_id: usize,
    cycle_proofs: &CycleProofs,
) -> Vec<ChannelEdge> {
    let mut edges = Vec::new();
    let mut visited: HashSet<(String, String)> = HashSet::new();
    let mut visited_cycles: HashSet<usize> = HashSet::new();
    walk_channels(
        graph,
        root_input_id,
        cycle_proofs,
        &mut edges,
        &mut visited,
        &mut visited_cycles,
    );
    edges
}

fn walk_channels(
    graph: &IndexedGraph,
    node_id: usize,
    cycle_proofs: &CycleProofs,
    edges: &mut Vec<ChannelEdge>,
    visited: &mut HashSet<(String, String)>,
    visited_cycles: &mut HashSet<usize>,
) {
    let node = graph.node(node_id);
    let op = node.operator.as_str();

    if op == "network" {
        let recv_loc = &node.location_id;
        if let Some(input_id) = graph.single_input(node_id) {
            let send_loc = &graph.node(input_id).location_id;
            if send_loc != recv_loc {
                let edge_key = (send_loc.clone(), recv_loc.clone());
                if !visited.contains(&edge_key) {
                    visited.insert(edge_key);

                    // Prove sending side with candidate goals
                    let mut best_label = ConsistencyLabel::Inconsistent;
                    let mut best_goal = OrderGoal::SetInclusion;
                    for candidate in &[OrderGoal::Prefix, OrderGoal::Lattice, OrderGoal::SetInclusion] {
                        let mut cache = ProofCache::new();
                        let result = prove(graph, input_id, candidate, cycle_proofs, &mut cache);
                        if result.success {
                            let label = goal_label(candidate);
                            if label.strength() > best_label.strength() {
                                best_label = label;
                                best_goal = candidate.clone();
                            }
                        }
                    }

                    // Adjust for delivery properties
                    let is_static = graph.is_static_cluster(recv_loc);
                    let ni = node.networking_info.as_ref();
                    let is_durable = ni.map(|n| n.durable).unwrap_or(false);
                    let is_gap_free = ni.map(|n| n.gap_free).unwrap_or(false);
                    let no_late_joiners = is_static || is_durable;
                    let complete_delivery = no_late_joiners && is_gap_free;

                    let label = if complete_delivery {
                        goal_label(&best_goal)
                    } else {
                        best_label
                    };

                    edges.push(ChannelEdge {
                        from: send_loc.clone(),
                        to: recv_loc.clone(),
                        label: label.as_str().to_string(),
                    });
                }
                // Continue upstream
                walk_channels(graph, input_id, cycle_proofs, edges, visited, visited_cycles);
                return;
            }
        }
    }

    if op == "cycle_source" {
        if let Some(cycle_id) = node.cycle_id {
            if !visited_cycles.insert(cycle_id) {
                return;
            }
            // Find matching cycle_sink and walk its input
            for root in &graph.roots {
                if root.kind == "cycle_sink" && root.cycle_id == Some(cycle_id) {
                    walk_channels(graph, root.input_node_id, cycle_proofs, edges, visited, visited_cycles);
                    return;
                }
            }
        }
        return;
    }

    // Walk all inputs
    for &(input_id, _) in graph.inputs(node_id) {
        walk_channels(graph, input_id, cycle_proofs, edges, visited, visited_cycles);
    }
}

// ---------------------------------------------------------------------------
// Default goal for collection kind
// ---------------------------------------------------------------------------

fn default_goal(node: &Node) -> OrderGoal {
    match node.collection_kind.variant.as_str() {
        "Stream" => {
            if node.collection_kind.order.as_deref() == Some("TotalOrder") {
                OrderGoal::Prefix
            } else {
                OrderGoal::SetInclusion
            }
        }
        "KeyedStream" => {
            if node.collection_kind.order.as_deref() == Some("TotalOrder") {
                OrderGoal::Prefix
            } else {
                OrderGoal::SetInclusion
            }
        }
        "Singleton" | "Optional" | "KeyedSingleton" => OrderGoal::Lattice,
        _ => OrderGoal::SetInclusion,
    }
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

pub fn analyze(graph: &IndexedGraph) -> CoordinationReport {
    // Pass 1: cycle analysis with fixpoint
    let mut cycle_proofs = CycleProofs::new();
    for root in &graph.roots {
        if root.kind == "cycle_sink" {
            if let Some(cycle_id) = root.cycle_id {
                cycle_proofs.insert(
                    cycle_id,
                    ProofResult {
                        success: true,
                        trace: vec![],
                        has_per_key_interleaving: false,
                    },
                );
            }
        }
    }
    loop {
        let mut changed = false;
        for root in &graph.roots {
            if root.kind == "cycle_sink" {
                if let Some(cycle_id) = root.cycle_id {
                    let input_node = graph.node(root.input_node_id);
                    let cycle_goal = default_goal(input_node);
                    let mut cache = ProofCache::new();
                    let result =
                        prove(graph, root.input_node_id, &cycle_goal, &cycle_proofs, &mut cache);
                    let prev_success = cycle_proofs.get(&cycle_id).map(|p| p.success);
                    if prev_success != Some(result.success) {
                        changed = true;
                    }
                    cycle_proofs.insert(cycle_id, result);
                }
            }
        }
        if !changed {
            break;
        }
    }

    // Pass 2: analyze observable sinks
    let mut sinks = Vec::new();
    for root in &graph.roots {
        if root.kind == "cycle_sink" {
            continue;
        }

        let sink_name = root
            .tag
            .clone()
            .unwrap_or_else(|| root.kind.clone());

        // Try candidate goals, pick strongest passing
        let candidates = [OrderGoal::Prefix, OrderGoal::Lattice, OrderGoal::SetInclusion];
        let mut best_goal = candidates[0].clone();
        let mut best_result = {
            let mut cache = ProofCache::new();
            prove(graph, root.input_node_id, &candidates[0], &cycle_proofs, &mut cache)
        };
        for candidate in &candidates[1..] {
            if best_result.success {
                break;
            }
            let mut cache = ProofCache::new();
            let alt = prove(graph, root.input_node_id, candidate, &cycle_proofs, &mut cache);
            if alt.success || !best_result.success {
                best_goal = candidate.clone();
                best_result = alt;
            }
        }

        // Reverse trace so it reads source→sink
        best_result.trace.reverse();

        // Channel analysis
        let channels = analyze_channels(graph, root.input_node_id, &cycle_proofs);

        // Consistency label
        let input_node = graph.node(root.input_node_id);
        let location = &input_node.location_id;
        let is_on_cluster = graph.is_cluster_location(location);

        let consistency = if !best_result.success {
            ConsistencyLabel::Inconsistent
        } else if is_on_cluster {
            match best_goal {
                OrderGoal::Prefix => {
                    if best_result.has_per_key_interleaving {
                        ConsistencyLabel::PerKeySeqConsistent
                    } else {
                        ConsistencyLabel::SeqConsistent
                    }
                }
                OrderGoal::SetInclusion | OrderGoal::Lattice => ConsistencyLabel::Convergent,
            }
        } else {
            // Single process
            match best_goal {
                OrderGoal::Prefix => {
                    if best_result.has_per_key_interleaving {
                        ConsistencyLabel::PerKeySeqConsistent
                    } else {
                        // Check if any upstream channel exists (multi-location)
                        if channels.is_empty() {
                            ConsistencyLabel::Local
                        } else {
                            ConsistencyLabel::SeqConsistent
                        }
                    }
                }
                OrderGoal::SetInclusion | OrderGoal::Lattice => {
                    if channels.is_empty() {
                        ConsistencyLabel::Local
                    } else {
                        ConsistencyLabel::Convergent
                    }
                }
            }
        };

        sinks.push(SinkResult {
            name: sink_name,
            goal: best_goal.as_str().to_string(),
            proved: best_result.success,
            consistency: consistency.as_str().to_string(),
            trace: best_result.trace,
            channels,
        });
    }

    CoordinationReport { sinks }
}
