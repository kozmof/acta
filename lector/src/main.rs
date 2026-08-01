use acta_core::{apply_actum, diff_projection, parent_path, project, ActId, Projection};
use acta_store::{JsonlStore, Session};
use std::{env, fs};

fn usage() -> ! {
    eprintln!("usage: lector <trace.jsonl> <session.json> [branch-or-tip]");
    std::process::exit(2)
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    let trace_path = args.get(1).unwrap_or_else(|| usage());
    let session: Session =
        serde_json::from_slice(&fs::read(args.get(2).unwrap_or_else(|| usage()))?)?;
    let store = JsonlStore::open_with_root(trace_path, session.root().clone())?;
    let requested = args.get(3).map(String::as_str).unwrap_or("main");
    let tip = session
        .branches
        .get(requested)
        .cloned()
        .unwrap_or_else(|| ActId(requested.to_owned()));
    let path = parent_path(&store, &tip)?;
    println!("goal: {}", session.goal);
    println!("position: {tip}  acta: {}", path.len());
    let mut before = session.root().clone();
    for actum in path {
        // Fold forward one actum at a time. Only a replacement re-normalizes
        // the prefix, and `apply_actum` refuses exactly that case, so the
        // full refold is reserved for it instead of run once per position.
        let after = match apply_actum(&before, actum) {
            Ok(next) => next,
            Err(_) => project(&store, session.root(), &actum.id)?,
        };
        let status = if actum.artifact.is_some() {
            "ok"
        } else {
            "failed"
        };
        println!(
            "{}  parent={}  {:?}  {}\n  diff: {}",
            actum.id,
            actum.parent,
            actum.block_type(),
            status,
            serde_json::to_string(&diff_projection(&before, &after))?
        );
        before = after;
    }
    let projection: Projection = before;
    println!(
        "projection:\n{}",
        serde_json::to_string_pretty(&projection)?
    );
    println!(
        "branches:\n{}",
        serde_json::to_string_pretty(&session.branches)?
    );
    println!(
        "frontier:\n{}",
        serde_json::to_string_pretty(&session.frontier)?
    );
    Ok(())
}
