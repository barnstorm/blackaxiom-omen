//! Headless OMEN CLI: run the `example:inquiry` reference scenario and reachability analysis (spec 25, 29).

use nexus::{json, Value};
use omen::{scenario, OmenDomain};

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str).unwrap_or("") {
        "scenario" => {
            let p1 = scenario::run_path_cooperation().map_err(|e| e.message)?;
            let p2 = scenario::run_path_substitute_witness().map_err(|e| e.message)?;
            let p3 = scenario::run_path_deadline_impossible().map_err(|e| e.message)?;
            println!("{}", json::encode(&Value::map([("cooperation", p1), ("substitute", p2), ("deadline", p3)])));
        }
        "analyze" => {
            let pack = scenario::inquiry_pack();
            let rep = OmenDomain::validate_content(&pack);
            let reach = OmenDomain::analyze_reachability(&pack.graphs["example:inquiry"], "example:close_inquiry", 1000);
            println!("valid={} manifest={} reachability={:?} states={}", rep.valid, rep.manifest_hash, reach.classification, reach.states_explored);
        }
        _ => println!("usage: omen scenario | omen analyze"),
    }
    Ok(())
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
