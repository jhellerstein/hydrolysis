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
    /// Goals that were tried but failed (stronger than the achieved goal).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub failed_goals: Vec<FailedGoal>,
}

#[derive(Serialize, Clone, Debug)]
pub struct FailedGoal {
    pub goal: String,
    pub would_achieve: String,
    pub blocked_by: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<String>,
}

#[derive(Serialize, Clone, Debug)]
pub struct ProofStep {
    pub operator: String,
    pub action: String,
    pub reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub span: Option<String>,
}

impl CoordinationReport {
    /// Print human-readable summary to stdout.
    pub fn print_summary(&self, verbose: bool) {
        for sink in &self.sinks {
            let status = if sink.proved { "✓" } else { "✗" };
            let needs_detail = verbose && (!sink.proved || sink.consistency == "LOCAL");

            if needs_detail {
                // Print trace with numbered lines
                for (i, step) in sink.trace.iter().enumerate() {
                    let reason = if step.reason.is_empty() {
                        String::new()
                    } else {
                        format!(" — {}", step.reason)
                    };
                    let span = step.span.as_deref().unwrap_or("");
                    if span.is_empty() {
                        println!("      ({}) {} {}{}", i + 1, step.operator, step.action, reason);
                    } else {
                        println!("      ({}) {} {}{}  {}", i + 1, step.operator, step.action, reason, span);
                    }
                }

                // Summary with references to the key operator
                let key_refs: Vec<String> = sink.trace.iter().enumerate()
                    .filter(|(_, s)| {
                        if sink.consistency == "LOCAL" {
                            s.operator == "observe_nondet"
                        } else {
                            s.action == "failed"
                        }
                    })
                    .map(|(i, _)| format!("({})", i + 1))
                    .collect();
                let ref_str = if key_refs.is_empty() { String::new() } else { format!(" [{}]", key_refs.join(", ")) };
                println!("  {status} {name}: {consistency}{ref_str}",
                    name = sink.name, consistency = sink.consistency);

                // Failed goals — reference trace line numbers where possible
                for fg in &sink.failed_goals {
                    let line_ref = fg.span.as_ref().and_then(|fspan| {
                        sink.trace.iter().enumerate()
                            .find(|(_, s)| s.span.as_ref() == Some(fspan))
                            .map(|(i, _)| format!("({})", i + 1))
                    });
                    let blocked = match &line_ref {
                        Some(r) => format!("{} {}", r, fg.blocked_by),
                        None => fg.blocked_by.clone(),
                    };
                    println!("      ↳ {goal} → {level}, blocked by: {blocked}",
                        goal = fg.goal, level = fg.would_achieve);
                }
                println!();
            } else {
                println!("  {status} {name}: {consistency} (goal: {goal})",
                    name = sink.name, consistency = sink.consistency, goal = sink.goal);
            }
        }
    }
}
