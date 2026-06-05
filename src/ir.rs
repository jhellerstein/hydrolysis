#![allow(dead_code)]
//! Deserialization types mirroring Hydro's IR.
//!
//! These types match the JSON produced by `BuiltFlow::ir_json()` from
//! hydro_lang with `pr/serializable-ir`.

use serde::Deserialize;

/// Top-level IR: a list of roots (sinks).
pub type HydroIr = Vec<HydroRoot>;

/// Shared node reference (Tee/Partition). Serialized as either:
/// - `{"$shared": id, "node": <HydroNode>}` (first occurrence)
/// - `{"$shared_ref": id}` (subsequent references)
#[derive(Debug)]
pub struct SharedNode {
    pub id: u64,
    pub node: Option<Box<HydroNode>>,
}

impl<'de> Deserialize<'de> for SharedNode {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let v: serde_json::Value = Deserialize::deserialize(deserializer)?;
        if let Some(id) = v.get("$shared_ref").and_then(|v| v.as_u64()) {
            Ok(SharedNode { id, node: None })
        } else if let Some(id) = v.get("$shared").and_then(|v| v.as_u64()) {
            let node = v.get("node")
                .map(|n| serde_json::from_value::<HydroNode>(n.clone()))
                .transpose()
                .map_err(serde::de::Error::custom)?
                .map(Box::new);
            Ok(SharedNode { id, node })
        } else {
            Err(serde::de::Error::custom("expected $shared or $shared_ref"))
        }
    }
}

#[derive(Deserialize, Debug)]
pub enum HydroRoot {
    ForEach {
        f: ExprString,
        input: Box<HydroNode>,
        op_metadata: OpMetadata,
    },
    SendExternal {
        input: Box<HydroNode>,
        op_metadata: OpMetadata,
        #[serde(flatten)]
        _rest: serde_json::Value,
    },
    DestSink {
        input: Box<HydroNode>,
        op_metadata: OpMetadata,
        #[serde(flatten)]
        _rest: serde_json::Value,
    },
    CycleSink {
        cycle_id: usize,
        input: Box<HydroNode>,
        op_metadata: OpMetadata,
    },
    EmbeddedOutput {
        input: Box<HydroNode>,
        op_metadata: OpMetadata,
        #[serde(flatten)]
        _rest: serde_json::Value,
    },
    Null {
        input: Box<HydroNode>,
        op_metadata: OpMetadata,
    },
}

impl HydroRoot {
    pub fn input(&self) -> &HydroNode {
        match self {
            HydroRoot::ForEach { input, .. }
            | HydroRoot::SendExternal { input, .. }
            | HydroRoot::DestSink { input, .. }
            | HydroRoot::CycleSink { input, .. }
            | HydroRoot::EmbeddedOutput { input, .. }
            | HydroRoot::Null { input, .. } => input,
        }
    }

    pub fn kind(&self) -> &str {
        match self {
            HydroRoot::ForEach { .. } => "for_each",
            HydroRoot::SendExternal { .. } => "send_external",
            HydroRoot::DestSink { .. } => "dest_sink",
            HydroRoot::CycleSink { .. } => "cycle_sink",
            HydroRoot::EmbeddedOutput { .. } => "embedded_output",
            HydroRoot::Null { .. } => "null",
        }
    }

    pub fn cycle_id(&self) -> Option<usize> {
        match self {
            HydroRoot::CycleSink { cycle_id, .. } => Some(*cycle_id),
            _ => None,
        }
    }

    pub fn is_observable(&self) -> bool {
        !matches!(self, HydroRoot::CycleSink { .. })
    }
}

#[derive(Deserialize, Debug)]
pub enum HydroNode {
    Placeholder,
    Source { source: serde_json::Value, metadata: Metadata },
    SingletonSource { value: ExprString, #[serde(default)] first_tick_only: bool, metadata: Metadata },
    CycleSource { cycle_id: usize, metadata: Metadata },
    ExternalInput { metadata: Metadata, #[serde(flatten)] _rest: serde_json::Value },
    Counter { input: Box<HydroNode>, metadata: Metadata, #[serde(flatten)] _rest: serde_json::Value },

    // Passthrough
    Cast { inner: Box<HydroNode>, metadata: Metadata },
    BeginAtomic { inner: Box<HydroNode>, metadata: Metadata },
    EndAtomic { inner: Box<HydroNode>, metadata: Metadata },
    YieldConcat { inner: Box<HydroNode>, metadata: Metadata },
    Batch { inner: Box<HydroNode>, metadata: Metadata },

    // Shared (serialized as {"$shared": id, "node": ...} or {"$shared_ref": id})
    Tee { inner: SharedNode, metadata: Metadata },
    Partition { inner: SharedNode, metadata: Metadata, #[serde(flatten)] _rest: serde_json::Value },

    // Nondet
    ObserveNonDet { inner: Box<HydroNode>, trusted: bool, metadata: Metadata },
    AssertIsConsistent { inner: Box<HydroNode>, trusted: bool, metadata: Metadata },

    // Element-wise
    Map { f: ExprString, input: Box<HydroNode>, metadata: Metadata },
    FlatMap { f: ExprString, input: Box<HydroNode>, metadata: Metadata },
    FlatMapStreamBlocking { f: ExprString, input: Box<HydroNode>, metadata: Metadata },
    Filter { f: ExprString, input: Box<HydroNode>, metadata: Metadata },
    FilterMap { f: ExprString, input: Box<HydroNode>, metadata: Metadata },
    Inspect { f: ExprString, input: Box<HydroNode>, metadata: Metadata },
    Enumerate { input: Box<HydroNode>, metadata: Metadata, #[serde(flatten)] _rest: serde_json::Value },
    Unique { input: Box<HydroNode>, metadata: Metadata },
    Sort { input: Box<HydroNode>, metadata: Metadata },
    DeferTick { input: Box<HydroNode>, metadata: Metadata },

    // Futures
    ResolveFutures { input: Box<HydroNode>, metadata: Metadata },
    ResolveFuturesBlocking { input: Box<HydroNode>, metadata: Metadata },
    ResolveFuturesOrdered { input: Box<HydroNode>, metadata: Metadata },

    // Two-input
    Chain { first: Box<HydroNode>, second: Box<HydroNode>, metadata: Metadata },
    ChainFirst { first: Box<HydroNode>, second: Box<HydroNode>, metadata: Metadata },
    Join { left: Box<HydroNode>, right: Box<HydroNode>, metadata: Metadata },
    JoinHalf { left: Box<HydroNode>, right: Box<HydroNode>, metadata: Metadata },
    JoinBounded { left: Box<HydroNode>, right: Box<HydroNode>, metadata: Metadata },
    CrossProduct { left: Box<HydroNode>, right: Box<HydroNode>, metadata: Metadata },
    CrossSingleton { left: Box<HydroNode>, right: Box<HydroNode>, metadata: Metadata },
    Difference { pos: Box<HydroNode>, neg: Box<HydroNode>, metadata: Metadata },
    AntiJoin { pos: Box<HydroNode>, neg: Box<HydroNode>, metadata: Metadata },

    // Aggregation
    Fold { init: ExprString, acc: ExprString, input: Box<HydroNode>, #[serde(default)] is_commutative: bool, #[serde(default)] is_idempotent: bool, #[serde(default)] is_associative: bool, metadata: Metadata },
    FoldKeyed { init: ExprString, acc: ExprString, input: Box<HydroNode>, #[serde(default)] is_commutative: bool, #[serde(default)] is_idempotent: bool, #[serde(default)] is_associative: bool, metadata: Metadata },
    Reduce { f: ExprString, input: Box<HydroNode>, #[serde(default)] is_commutative: bool, #[serde(default)] is_idempotent: bool, #[serde(default)] is_associative: bool, metadata: Metadata },
    ReduceKeyed { f: ExprString, input: Box<HydroNode>, #[serde(default)] is_commutative: bool, #[serde(default)] is_idempotent: bool, #[serde(default)] is_associative: bool, metadata: Metadata },
    ReduceKeyedWatermark { f: ExprString, input: Box<HydroNode>, watermark: Box<HydroNode>, #[serde(default)] is_commutative: bool, #[serde(default)] is_idempotent: bool, #[serde(default)] is_associative: bool, metadata: Metadata },
    Scan { init: ExprString, acc: ExprString, input: Box<HydroNode>, metadata: Metadata },
    ScanAsyncBlocking { init: ExprString, acc: ExprString, input: Box<HydroNode>, metadata: Metadata },

    // Network
    Network {
        input: Box<HydroNode>,
        metadata: Metadata,
        networking_info: NetworkingInfo,
        #[serde(flatten)]
        _rest: serde_json::Value,
    },
}

impl HydroNode {
    pub fn metadata(&self) -> &Metadata {
        match self {
            HydroNode::Placeholder => panic!("Placeholder has no metadata"),
            HydroNode::Source { metadata, .. }
            | HydroNode::SingletonSource { metadata, .. }
            | HydroNode::CycleSource { metadata, .. }
            | HydroNode::ExternalInput { metadata, .. }
            | HydroNode::Counter { metadata, .. }
            | HydroNode::Cast { metadata, .. }
            | HydroNode::BeginAtomic { metadata, .. }
            | HydroNode::EndAtomic { metadata, .. }
            | HydroNode::YieldConcat { metadata, .. }
            | HydroNode::Batch { metadata, .. }
            | HydroNode::Tee { metadata, .. }
            | HydroNode::Partition { metadata, .. }
            | HydroNode::ObserveNonDet { metadata, .. }
            | HydroNode::AssertIsConsistent { metadata, .. }
            | HydroNode::Map { metadata, .. }
            | HydroNode::FlatMap { metadata, .. }
            | HydroNode::FlatMapStreamBlocking { metadata, .. }
            | HydroNode::Filter { metadata, .. }
            | HydroNode::FilterMap { metadata, .. }
            | HydroNode::Inspect { metadata, .. }
            | HydroNode::Enumerate { metadata, .. }
            | HydroNode::Unique { metadata, .. }
            | HydroNode::Sort { metadata, .. }
            | HydroNode::DeferTick { metadata, .. }
            | HydroNode::ResolveFutures { metadata, .. }
            | HydroNode::ResolveFuturesBlocking { metadata, .. }
            | HydroNode::ResolveFuturesOrdered { metadata, .. }
            | HydroNode::Chain { metadata, .. }
            | HydroNode::ChainFirst { metadata, .. }
            | HydroNode::Join { metadata, .. }
            | HydroNode::JoinHalf { metadata, .. }
            | HydroNode::JoinBounded { metadata, .. }
            | HydroNode::CrossProduct { metadata, .. }
            | HydroNode::CrossSingleton { metadata, .. }
            | HydroNode::Difference { metadata, .. }
            | HydroNode::AntiJoin { metadata, .. }
            | HydroNode::Fold { metadata, .. }
            | HydroNode::FoldKeyed { metadata, .. }
            | HydroNode::Reduce { metadata, .. }
            | HydroNode::ReduceKeyed { metadata, .. }
            | HydroNode::ReduceKeyedWatermark { metadata, .. }
            | HydroNode::Scan { metadata, .. }
            | HydroNode::ScanAsyncBlocking { metadata, .. }
            | HydroNode::Network { metadata, .. } => metadata,
        }
    }

    pub fn operator_name(&self) -> &str {
        match self {
            HydroNode::Placeholder => "placeholder",
            HydroNode::Source { .. } => "source",
            HydroNode::SingletonSource { .. } => "singleton_source",
            HydroNode::CycleSource { .. } => "cycle_source",
            HydroNode::ExternalInput { .. } => "external_input",
            HydroNode::Counter { .. } => "counter",
            HydroNode::Cast { .. } => "cast",
            HydroNode::BeginAtomic { .. } => "begin_atomic",
            HydroNode::EndAtomic { .. } => "end_atomic",
            HydroNode::YieldConcat { .. } => "yield_concat",
            HydroNode::Batch { .. } => "batch",
            HydroNode::Tee { .. } => "tee",
            HydroNode::Partition { .. } => "partition",
            HydroNode::ObserveNonDet { .. } => "observe_nondet",
            HydroNode::AssertIsConsistent { .. } => "assert_is_consistent",
            HydroNode::Map { .. } => "map",
            HydroNode::FlatMap { .. } => "flat_map",
            HydroNode::FlatMapStreamBlocking { .. } => "flat_map_stream_blocking",
            HydroNode::Filter { .. } => "filter",
            HydroNode::FilterMap { .. } => "filter_map",
            HydroNode::Inspect { .. } => "inspect",
            HydroNode::Enumerate { .. } => "enumerate",
            HydroNode::Unique { .. } => "unique",
            HydroNode::Sort { .. } => "sort",
            HydroNode::DeferTick { .. } => "defer_tick",
            HydroNode::ResolveFutures { .. } => "resolve_futures",
            HydroNode::ResolveFuturesBlocking { .. } => "resolve_futures_blocking",
            HydroNode::ResolveFuturesOrdered { .. } => "resolve_futures_ordered",
            HydroNode::Chain { .. } => "chain",
            HydroNode::ChainFirst { .. } => "chain_first",
            HydroNode::Join { .. } => "join",
            HydroNode::JoinHalf { .. } => "join_half",
            HydroNode::JoinBounded { .. } => "join_bounded",
            HydroNode::CrossProduct { .. } => "cross_product",
            HydroNode::CrossSingleton { .. } => "cross_singleton",
            HydroNode::Difference { .. } => "difference",
            HydroNode::AntiJoin { .. } => "anti_join",
            HydroNode::Fold { .. } => "fold",
            HydroNode::FoldKeyed { .. } => "fold_keyed",
            HydroNode::Reduce { .. } => "reduce",
            HydroNode::ReduceKeyed { .. } => "reduce_keyed",
            HydroNode::ReduceKeyedWatermark { .. } => "reduce_keyed_watermark",
            HydroNode::Scan { .. } => "scan",
            HydroNode::ScanAsyncBlocking { .. } => "scan_async_blocking",
            HydroNode::Network { .. } => "network",
        }
    }

    pub fn algebraic_properties(&self) -> (bool, bool, bool) {
        match self {
            HydroNode::Fold { is_commutative, is_idempotent, is_associative, .. }
            | HydroNode::FoldKeyed { is_commutative, is_idempotent, is_associative, .. }
            | HydroNode::Reduce { is_commutative, is_idempotent, is_associative, .. }
            | HydroNode::ReduceKeyed { is_commutative, is_idempotent, is_associative, .. }
            | HydroNode::ReduceKeyedWatermark { is_commutative, is_idempotent, is_associative, .. } => {
                (*is_commutative, *is_idempotent, *is_associative)
            }
            _ => (false, false, false),
        }
    }
}

#[derive(Deserialize, Debug)]
pub struct Metadata {
    pub location_id: LocationId,
    pub collection_kind: CollectionKind,
    pub cardinality: Option<usize>,
    pub tag: Option<String>,
    pub op: OpMetadata,
}

#[derive(Deserialize, Debug)]
pub struct OpMetadata {
    pub span: Option<String>,
    pub cpu_usage: Option<f64>,
    pub network_recv_cpu_usage: Option<f64>,
    pub id: Option<usize>,
}

#[derive(Deserialize, Debug, Clone)]
pub struct ExternalPortId(pub usize);

#[derive(Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub struct LocationKey {
    pub idx: u32,
    pub version: u32,
}

impl std::fmt::Display for LocationKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}v{}", self.idx, self.version)
    }
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq, Hash)]
pub enum LocationId {
    Process(LocationKey),
    Cluster(LocationKey),
    Tick(usize, Box<LocationId>),
    Atomic(Box<LocationId>),
}

impl LocationId {
    pub fn root(&self) -> &LocationId {
        match self {
            LocationId::Tick(_, inner) | LocationId::Atomic(inner) => inner.root(),
            other => other,
        }
    }

    pub fn is_cluster(&self) -> bool {
        matches!(self.root(), LocationId::Cluster(_))
    }
}

impl std::fmt::Display for LocationId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LocationId::Process(k) => write!(f, "Process({})", k),
            LocationId::Cluster(k) => write!(f, "Cluster({})", k),
            LocationId::Tick(id, inner) => write!(f, "Tick({}, {})", id, inner),
            LocationId::Atomic(inner) => write!(f, "Atomic({})", inner),
        }
    }
}

#[derive(Deserialize, Debug, Clone)]
pub enum CollectionKind {
    Stream {
        bound: BoundKind,
        order: StreamOrder,
        retry: StreamRetry,
        element_type: String,
    },
    Singleton {
        bound: SingletonBoundKind,
        element_type: String,
    },
    Optional {
        bound: BoundKind,
        element_type: String,
    },
    KeyedStream {
        bound: BoundKind,
        value_order: StreamOrder,
        value_retry: StreamRetry,
        key_type: String,
        value_type: String,
    },
    KeyedSingleton {
        bound: KeyedSingletonBoundKind,
        key_type: String,
        value_type: String,
    },
}

impl CollectionKind {
    pub fn is_bounded(&self) -> bool {
        matches!(
            self,
            CollectionKind::Stream { bound: BoundKind::Bounded, .. }
            | CollectionKind::Singleton { bound: SingletonBoundKind::Bounded, .. }
            | CollectionKind::Optional { bound: BoundKind::Bounded, .. }
            | CollectionKind::KeyedStream { bound: BoundKind::Bounded, .. }
            | CollectionKind::KeyedSingleton { bound: KeyedSingletonBoundKind::Bounded, .. }
        )
    }


    pub fn is_monotone(&self) -> bool {
        matches!(
            self,
            CollectionKind::Singleton { bound: SingletonBoundKind::Monotonic, .. }
            | CollectionKind::KeyedSingleton { bound: KeyedSingletonBoundKind::MonotonicValue, .. }
        )
    }
    pub fn order(&self) -> Option<&StreamOrder> {
        match self {
            CollectionKind::Stream { order, .. } => Some(order),
            CollectionKind::KeyedStream { value_order, .. } => Some(value_order),
            _ => None,
        }
    }

    pub fn is_total_order(&self) -> bool {
        self.order() == Some(&StreamOrder::TotalOrder)
    }

    pub fn is_exactly_once(&self) -> bool {
        match self {
            CollectionKind::Stream { retry, .. } => *retry == StreamRetry::ExactlyOnce,
            CollectionKind::KeyedStream { value_retry, .. } => *value_retry == StreamRetry::ExactlyOnce,
            // Singletons/Optionals don't have retry semantics — treat as exactly-once
            _ => true,
        }
    }

    pub fn retry(&self) -> Option<&StreamRetry> {
        match self {
            CollectionKind::Stream { retry, .. } => Some(retry),
            CollectionKind::KeyedStream { value_retry, .. } => Some(value_retry),
            _ => None,
        }
    }
}

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum BoundKind { Bounded, Unbounded }

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum StreamOrder { TotalOrder, NoOrder }

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum StreamRetry { ExactlyOnce, AtLeastOnce }

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum SingletonBoundKind { Bounded, Unbounded, Monotonic }

#[derive(Deserialize, Debug, Clone, PartialEq, Eq)]
pub enum KeyedSingletonBoundKind { Bounded, Unbounded, MonotonicValue, BoundedValue }

#[derive(Deserialize, Debug, Clone)]
pub enum NetworkingInfo {
    Tcp { fault: TcpFault },
}

#[derive(Deserialize, Debug, Clone)]
pub enum TcpFault { FailStop, Lossy, LossyDelayedForever }

/// Deserializes a closure expression from either a plain string or {"expr": "...", "singleton_refs": [...]}.
#[derive(Debug, Clone)]
pub struct ExprString(pub String);

impl<'de> Deserialize<'de> for ExprString {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let v: serde_json::Value = Deserialize::deserialize(deserializer)?;
        match v {
            serde_json::Value::String(s) => Ok(ExprString(s)),
            serde_json::Value::Object(map) => {
                let expr = map.get("expr")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                Ok(ExprString(expr))
            }
            _ => Ok(ExprString(String::new())),
        }
    }
}
