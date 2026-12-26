use std::io::{self, Read, Write};
use std::process::ExitCode;

use metatorio_foundry::Project;
use metatorio_solver::{LpSolver, lp_model::ResolutionError};

const USAGE: &str =
    "metatorio-foundry <project.json|-> [preview|catalog|microlp|highs|clarabel|soplex|generated]";

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let path = args.next().ok_or(USAGE)?;
    if path == "--help" || path == "-h" {
        println!("{USAGE}");
        return Ok(());
    }
    let mode = args
        .next()
        .unwrap_or_else(|| LpSolver::default().as_str().into());
    if args.next().is_some() {
        return Err(USAGE.into());
    }
    let bytes = if path == "-" {
        let mut bytes = Vec::new();
        io::stdin().lock().read_to_end(&mut bytes)?;
        bytes
    } else {
        std::fs::read(path)?
    };
    let project: Project =
        serde_json::from_slice(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes))?;
    drop(bytes);
    let compiled = project.compile()?;
    let mut out = io::stdout().lock();
    match mode.to_str().ok_or(USAGE)? {
        "preview" => serde_json::to_writer_pretty(&mut out, &compiled.preview())?,
        "catalog" => serde_json::to_writer_pretty(&mut out, &compiled.catalog()?)?,
        method => {
            let result = match method {
                "generated" => compiled.solve_generated(),
                name => compiled.solve(name.parse()?),
            };
            if matches!(result, Err(ResolutionError::Infeasible)) {
                for item in compiled.preview().missing_supplies {
                    eprintln!("missing supply: {item:?}");
                }
            }
            serde_json::to_writer_pretty(&mut out, &result?)?;
        }
    }
    writeln!(out)?;
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
