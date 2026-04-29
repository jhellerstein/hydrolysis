//! YAML-driven operator rules for coordination analysis.

use std::collections::HashMap;
use serde::Deserialize;

#[derive(Deserialize, Debug)]
pub struct OperatorRule {
    pub action: String,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub phase2: Option<Phase2>,
}

#[derive(Deserialize, Debug)]
pub struct Phase2 {
    /// Effect on ordering_nondet: "clear", "fail", or absent (propagate)
    #[serde(default)]
    pub ordering_nondet: Option<String>,
    /// Effect on retry_nondet: "clear", "fail", or absent (propagate)
    #[serde(default)]
    pub retry_nondet: Option<String>,
    /// Effect on batch_nondet: "clear", "fail", or absent (propagate)
    #[serde(default)]
    pub batch_nondet: Option<String>,
    /// Cap max_level
    #[serde(default)]
    pub cap_level: Option<String>,
    /// Custom logic identifier (only "nondet" for ObserveNonDet)
    #[serde(default)]
    pub custom: Option<String>,
}

pub type RuleTable = HashMap<String, OperatorRule>;

pub fn load_rules() -> RuleTable {
    let yaml = include_str!("../rules.yaml");
    serde_yaml::from_str(yaml).expect("failed to parse rules.yaml")
}
