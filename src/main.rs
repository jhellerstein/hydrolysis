#![allow(dead_code, clippy::collapsible_if)]
mod ir;
mod ir_analysis;
mod rules;
mod report;

use std::io::Read;

use clap::Parser;

/// Coordination analysis tool for Hydro IR.
///
/// Reads serialized IR from a file (or stdin) and produces a coordination
/// report based on the Coordination Criterion.
#[derive(Parser)]
#[command(name = "hydro-coord", version)]
struct Cli {
    /// Input file (serialized IR JSON). Use "-" or omit for stdin.
    #[arg(default_value = "-")]
    input: String,

    /// Output as JSON instead of human-readable summary.
    #[arg(long)]
    json: bool,

    /// Show proof trace for each sink (why it got its label).
    #[arg(long, short)]
    verbose: bool,
}

fn main() {
    let cli = Cli::parse();

    let json_str = if cli.input == "-" {
        let mut buf = String::new();
        std::io::stdin().read_to_string(&mut buf).expect("failed to read stdin");
        buf
    } else {
        std::fs::read_to_string(&cli.input).expect("failed to read input file")
    };

    let ir: ir::HydroIr = serde_json::from_str(&json_str)
        .expect("failed to parse serialized IR");

    let report = ir_analysis::analyze(&ir);

    if cli.json {
        let out = serde_json::to_string_pretty(&report).expect("failed to serialize report");
        println!("{out}");
    } else {
        report.print_summary(cli.verbose);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn rules_load() {
        let rules = crate::rules::load_rules();
        assert!(rules.contains_key("map"));
        assert!(rules.contains_key("fold"));
        assert!(rules.contains_key("scan"));
        assert!(rules.contains_key("network"));
        assert_eq!(rules["map"].phase1.action, "preserve");
        assert!(rules["map"].phase1.goals.allows("Prefix"));
        assert!(rules["map"].phase1.goals.allows("Lattice"));
        assert_eq!(rules["scan"].phase2.batch_nondet.as_deref(), Some("clear"));
    }
}
