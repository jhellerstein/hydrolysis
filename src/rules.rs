//! YAML-driven operator rules.

use std::collections::HashMap;
use serde::Deserialize;

#[derive(Deserialize, Debug)]
pub struct OperatorRule {
    pub action: String,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub sensitivity: Option<Sensitivity>,
    #[serde(default)]
    pub clears: Option<Clears>,
    #[serde(default)]
    pub sets: Option<Sets>,
    #[serde(default)]
    pub cap_level: Option<String>,
    #[serde(default)]
    pub custom: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
pub struct Sensitivity {
    #[serde(default)]
    pub ordering: Option<String>,
    #[serde(default)]
    pub retry: Option<String>,
    #[serde(default)]
    pub batch: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
pub struct Clears {
    #[serde(default)]
    pub ordering: Option<bool>,
    #[serde(default)]
    pub retry: Option<bool>,
    #[serde(default)]
    pub batch: Option<bool>,
}

#[derive(Deserialize, Debug, Default)]
pub struct Sets {
    #[serde(default)]
    pub batch: Option<String>,
}

pub type RuleTable = HashMap<String, OperatorRule>;

pub fn load_rules() -> RuleTable {
    let yaml = include_str!("../rules.yaml");
    serde_yaml::from_str(yaml).expect("failed to parse rules.yaml")
}
