mod analysis;
mod graph;
mod report;

use std::io::Read;

use clap::Parser;

/// Coordination analysis tool for Hydro IR.
///
/// Reads analysis JSON from a file (or stdin) and produces a coordination
/// report based on the Coordination Criterion (Hellerstein 2025).
#[derive(Parser)]
#[command(name = "hydro-coord", version)]
struct Cli {
    /// Input file (analysis JSON). Use "-" or omit for stdin.
    #[arg(default_value = "-")]
    input: String,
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

    let analysis_graph: graph::AnalysisGraph =
        serde_json::from_str(&json_str).expect("failed to parse analysis JSON");

    let indexed = graph::IndexedGraph::from_analysis(analysis_graph);
    let report = analysis::analyze(&indexed);

    // Human-readable summary to stderr
    eprintln!("Coordination Analysis Report:");
    report.print_summary();

    // JSON report to stdout
    let json_out = serde_json::to_string_pretty(&report).expect("failed to serialize report");
    println!("{json_out}");
}
