mod ir;
mod ir_analysis;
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

    eprintln!("Coordination Analysis Report:");
    report.print_summary();

    let json_out = serde_json::to_string_pretty(&report).expect("failed to serialize report");
    println!("{json_out}");
}
