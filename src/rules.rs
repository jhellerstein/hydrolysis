//! YAML-driven operator rules for coordination analysis.

use std::collections::HashMap;
use serde::Deserialize;

#[derive(Deserialize, Debug)]
pub struct OperatorRule {
    pub phase1: Phase1Rule,
    #[serde(default)]
    pub phase2: Phase2Rule,
    #[serde(default)]
    pub algebraic: Option<AlgebraicRules>,
}

#[derive(Deserialize, Debug)]
pub struct Phase1Rule {
    pub action: String,
    #[serde(default)]
    pub goals: GoalSpec,
    #[serde(default)]
    pub goals_if_total_order_input: Vec<String>,
    #[serde(default)]
    pub condition: Option<String>,
    #[serde(default)]
    pub inputs: Option<String>,
    #[serde(default)]
    pub follow: Option<String>,
}

#[derive(Deserialize, Debug, Default)]
#[serde(untagged)]
pub enum GoalSpec {
    #[default]
    None,
    All(String),
    List(Vec<String>),
}

impl GoalSpec {
    pub fn allows(&self, goal: &str) -> bool {
        match self {
            GoalSpec::None => false,
            GoalSpec::All(s) => s == "all",
            GoalSpec::List(v) => v.iter().any(|g| g == goal),
        }
    }
}

#[derive(Deserialize, Debug, Default)]
pub struct Phase2Rule {
    #[serde(default)]
    pub batch_nondet: Option<String>,
    #[serde(default)]
    pub cap_level: Option<String>,
    #[serde(default)]
    pub custom: Option<String>,
}

#[derive(Deserialize, Debug)]
pub struct AlgebraicRules {
    pub bounded: AlgebraicCase,
    pub unbounded_ci: AlgebraicCase,
    pub unbounded_c_exactlyonce: AlgebraicCase,
    pub unbounded_fail: AlgebraicCase,
}

#[derive(Deserialize, Debug)]
pub struct AlgebraicCase {
    pub action: String,
    #[serde(default)]
    pub cap_level: Option<String>,
    #[serde(default)]
    pub batch_nondet: Option<String>,
    #[serde(default)]
    pub reason: Option<String>,
}

pub type RuleTable = HashMap<String, OperatorRule>;

pub fn load_rules() -> RuleTable {
    let yaml = include_str!("../rules.yaml");
    serde_yaml::from_str(yaml).expect("failed to parse rules.yaml")
}
