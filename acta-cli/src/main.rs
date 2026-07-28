use acta_core::*;
use acta_store::{ActaStore, JsonlStore};
use std::env;
fn usage() -> ! {
    eprintln!("usage: acta heads <jsonl> | fold <jsonl> <goal> [tip] | ablate <jsonl> <goal> <target> [tip] | pivotality <jsonl> <id>");
    std::process::exit(2)
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let a: Vec<_> = env::args().collect();
    let (cmd, path) = (
        a.get(1).map(String::as_str).unwrap_or_else(|| usage()),
        a.get(2).unwrap_or_else(|| usage()),
    );
    let s = JsonlStore::open(path)?;
    match cmd {
        "heads" => println!("{}", serde_json::to_string_pretty(&s.heads())?),
        "fold" => {
            let goal = a.get(3).cloned().unwrap_or_default();
            let tip = a
                .get(4)
                .map(|x| ActId(x.clone()))
                .or_else(|| s.heads().into_iter().next())
                .unwrap_or_else(ActId::root);
            println!(
                "{}",
                serde_json::to_string_pretty(&project(&s, &Projection::new(goal), &tip)?)?
            )
        }
        "ablate" => {
            let goal = a.get(3).cloned().unwrap_or_default();
            let target = ActId(a.get(4).cloned().unwrap_or_else(|| usage()));
            let tip = a
                .get(5)
                .map(|x| ActId(x.clone()))
                .or_else(|| s.heads().into_iter().next())
                .unwrap_or_else(ActId::root);
            let cone = structural_cone(&s, &s.ids(), &target);
            println!(
                "{}",
                serde_json::to_string_pretty(&project_ablated(
                    &s,
                    &Projection::new(goal),
                    &tip,
                    &cone
                )?)?
            )
        }
        "pivotality" => {
            let id = ActId(a.get(3).cloned().unwrap_or_else(|| usage()));
            let x = s.get(&id).ok_or("unknown id")?;
            let Some(Artifact::Aggregate(v)) = x.artifact else {
                return Err("not aggregate".into());
            };
            println!("{}", serde_json::to_string_pretty(&vote_pivotality(&v))?)
        }
        _ => usage(),
    }
    Ok(())
}
