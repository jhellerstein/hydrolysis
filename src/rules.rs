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
    #[serde(default)]
    pub batch_nondet: Option<String>,
    #[serde(default)]
    pub custom: Option<String>,
    #[serde(default)]
    pub cap_level: Option<String>,
}

pub type RuleTable = HashMap<String, OperatorRule>;

pub fn load_rules() -> RuleTable {
    let yaml = include_str!("../rules.yaml");
    serde_yaml::from_str(yaml).expect("failed to parse rules.yaml")
}
