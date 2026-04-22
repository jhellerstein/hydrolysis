//! Deserialization types matching the analysis JSON format from hydro_lang.

#![allow(dead_code)]

use std::collections::HashMap;

use serde::Deserialize;

/// The top-level analysis graph.
#[derive(Deserialize)]
pub struct AnalysisGraph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
    pub roots: Vec<Root>,
    pub locations: Vec<Location>,
}

#[derive(Deserialize, Clone)]
pub struct Node {
    pub id: usize,
    pub operator: String,
    #[serde(rename = "locationId")]
    pub location_id: String,
    #[serde(rename = "collectionKind")]
    pub collection_kind: CollectionKind,
    #[serde(rename = "algebraicProperties")]
    pub algebraic_properties: Option<AlgebraicProperties>,
    #[serde(rename = "networkingInfo")]
    pub networking_info: Option<NetworkingInfo>,
    #[serde(rename = "cycleId")]
    pub cycle_id: Option<usize>,
    pub tag: Option<String>,
    #[serde(default)]
    pub closures: Vec<String>,
}

#[derive(Deserialize, Clone)]
pub struct CollectionKind {
    pub variant: String,
    pub bounded: bool,
    pub order: Option<String>,
}

#[derive(Deserialize, Clone)]
pub struct AlgebraicProperties {
    pub commutative: bool,
    pub idempotent: bool,
    pub associative: bool,
}

#[derive(Deserialize, Clone)]
pub struct NetworkingInfo {
    pub fault: String,
    pub durable: bool,
    #[serde(rename = "gapFree")]
    pub gap_free: bool,
}

#[derive(Deserialize)]
pub struct Edge {
    pub source: usize,
    pub target: usize,
    pub label: Option<String>,
}

#[derive(Deserialize)]
pub struct Root {
    pub kind: String,
    #[serde(rename = "inputNodeId")]
    pub input_node_id: usize,
    #[serde(rename = "cycleId")]
    pub cycle_id: Option<usize>,
    pub tag: Option<String>,
}

#[derive(Deserialize)]
pub struct Location {
    pub key: String,
    #[serde(rename = "type")]
    pub location_type: String,
    pub name: Option<String>,
}

/// Indexed graph for efficient traversal.
pub struct IndexedGraph {
    pub nodes: HashMap<usize, Node>,
    /// For each node, its incoming edges: (source_node_id, label).
    pub incoming: HashMap<usize, Vec<(usize, Option<String>)>>,
    pub roots: Vec<Root>,
    pub locations: HashMap<String, Location>,
}

impl IndexedGraph {
    pub fn from_analysis(g: AnalysisGraph) -> Self {
        let nodes: HashMap<usize, Node> = g.nodes.into_iter().map(|n| (n.id, n)).collect();
        let mut incoming: HashMap<usize, Vec<(usize, Option<String>)>> = HashMap::new();
        for edge in &g.edges {
            incoming
                .entry(edge.target)
                .or_default()
                .push((edge.source, edge.label.clone()));
        }
        let locations: HashMap<String, Location> =
            g.locations.into_iter().map(|l| (l.key.clone(), l)).collect();
        Self {
            nodes,
            incoming,
            roots: g.roots,
            locations,
        }
    }

    pub fn node(&self, id: usize) -> &Node {
        &self.nodes[&id]
    }

    /// Get the input node IDs for a given node, preserving label info.
    pub fn inputs(&self, id: usize) -> &[(usize, Option<String>)] {
        self.incoming.get(&id).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Get the single input node ID (for single-input operators).
    pub fn single_input(&self, id: usize) -> Option<usize> {
        let inputs = self.inputs(id);
        if inputs.len() == 1 {
            Some(inputs[0].0)
        } else {
            None
        }
    }

    /// Get labeled inputs.
    pub fn labeled_input(&self, id: usize, label: &str) -> Option<usize> {
        self.inputs(id)
            .iter()
            .find(|(_, l)| l.as_deref() == Some(label))
            .map(|(src, _)| *src)
    }

    /// Is this location a cluster (dynamic or static)?
    pub fn is_cluster_location(&self, loc_id: &str) -> bool {
        self.locations
            .get(loc_id)
            .map(|l| l.location_type == "Cluster" || l.location_type == "StaticCluster")
            .unwrap_or(false)
    }

    /// Is this location a static cluster?
    pub fn is_static_cluster(&self, loc_id: &str) -> bool {
        self.locations
            .get(loc_id)
            .map(|l| l.location_type == "StaticCluster")
            .unwrap_or(false)
    }
}
