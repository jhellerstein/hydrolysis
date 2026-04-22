//! Output types for the coordination report.

use serde::Serialize;

#[derive(Serialize)]
pub struct CoordinationReport {
    pub sinks: Vec<SinkResult>,
}

#[derive(Serialize)]
pub struct SinkResult {
    pub name: String,
    pub goal: String,
    pub proved: bool,
    pub consistency: String,
    pub trace: Vec<ProofStep>,
    pub channels: Vec<ChannelEdge>,
}

#[derive(Serialize, Clone)]
pub struct ProofStep {
    pub operator: String,
    pub action: String,
    pub reason: String,
}

#[derive(Serialize, Clone)]
pub struct ChannelEdge {
    pub from: String,
    pub to: String,
    pub label: String,
}

impl CoordinationReport {
    /// Print human-readable summary to stderr.
    pub fn print_summary(&self) {
        for sink in &self.sinks {
            let status = if sink.proved { "✓" } else { "✗" };
            eprintln!(
                "  {status} {name}: {consistency} (goal: {goal})",
                name = sink.name,
                consistency = sink.consistency,
                goal = sink.goal,
            );
            if !sink.channels.is_empty() {
                for ch in &sink.channels {
                    eprintln!(
                        "      channel {from} → {to}: {label}",
                        from = ch.from,
                        to = ch.to,
                        label = ch.label,
                    );
                }
            }
        }
    }
}
