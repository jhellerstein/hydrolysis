mod analysis;
mod graph;
mod ir;
mod ir_analysis;
mod report;

use std::io::Read;

use clap::Parser;

/// Coordination analysis tool for Hydro IR.
///
/// Reads analysis JSON or serialized IR from a file (or stdin) and produces
/// a coordination report based on the Coordination Criterion.
#[derive(Parser)]
#[command(name = "hydro-coord", version)]
struct Cli {
    /// Input file. Use "-" or omit for stdin.
    #[arg(default_value = "-")]
    input: String,

    /// Input format: "analysis" (analysis JSON) or "ir" (serialized IR).
    #[arg(long, default_value = "auto")]
    format: String,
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

    // Auto-detect format: IR is a JSON array of HydroRoot enums,
    // analysis JSON has a "nodes" key at the top level.
    let format = if cli.format == "auto" {
        if json_str.trim_start().starts_with('[') {
            "ir"
        } else {
            "analysis"
        }
    } else {
        &cli.format
    };

    let report = match format {
        "ir" => {
            let ir: ir::HydroIr = serde_json::from_str(&json_str)
                .expect("failed to parse serialized IR");
            ir_analysis::analyze(&ir)
        }
        "analysis" => {
            let analysis_graph: graph::AnalysisGraph =
                serde_json::from_str(&json_str).expect("failed to parse analysis JSON");
            let indexed = graph::IndexedGraph::from_analysis(analysis_graph);
            analysis::analyze(&indexed)
        }
        _ => {
            eprintln!("Unknown format: {}. Use 'ir' or 'analysis'.", format);
            std::process::exit(1);
        }
    };

    // Human-readable summary to stderr
    eprintln!("Coordination Analysis Report:");
    report.print_summary();

    // JSON report to stdout
    let json_out = serde_json::to_string_pretty(&report).expect("failed to serialize report");
    println!("{json_out}");
}
