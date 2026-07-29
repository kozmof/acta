use acta_core::*;
use acta_store::{ActaStore, JsonlStore, Session};
use std::{env, fs};

fn usage() -> ! {
    eprintln!("usage: acta heads <jsonl> | fold <jsonl> <session.json> [tip] | ablate <jsonl> <session.json> <target> [tip] | pivotality <jsonl> <id>");
    std::process::exit(2)
}

fn load_session(path: &str) -> Result<Session, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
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
            let session = load_session(a.get(3).map(String::as_str).unwrap_or_else(|| usage()))?;
            let tip = a
                .get(4)
                .map(|x| ActId(x.clone()))
                .or_else(|| s.heads().into_iter().next())
                .unwrap_or_else(ActId::root);
            println!(
                "{}",
                serde_json::to_string_pretty(&acta_store::replay_checked(&session, &s, &tip)?)?
            )
        }
        "ablate" => {
            let session = load_session(a.get(3).map(String::as_str).unwrap_or_else(|| usage()))?;
            session.verify_version()?;
            let target = ActId(a.get(4).cloned().unwrap_or_else(|| usage()));
            let tip = a
                .get(5)
                .map(|x| ActId(x.clone()))
                .or_else(|| s.heads().into_iter().next())
                .unwrap_or_else(ActId::root);
            let cone = structural_cone(&s, &s.ids(), &target);
            println!(
                "{}",
                serde_json::to_string_pretty(&project_ablated(&s, session.root(), &tip, &cone)?)?
            )
        }
        "pivotality" => {
            let id = ActId(a.get(3).cloned().unwrap_or_else(|| usage()));
            let x = s.get(&id).ok_or("unknown id")?;
            let Some(Artifact::Aggregate(v)) = &x.artifact else {
                return Err("not aggregate".into());
            };
            let siblings = v
                .siblings
                .iter()
                .map(|id| {
                    let artifact = s
                        .get(id)
                        .and_then(|actum| actum.artifact.clone())
                        .ok_or("missing sibling artifact")?;
                    Ok::<_, Box<dyn std::error::Error>>((id.clone(), artifact))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let analysis = acta_boundary::analyze_pivotality(v, &siblings)?;
            println!("{}", serde_json::to_string_pretty(&analysis.pivotal)?)
        }
        _ => usage(),
    }
    Ok(())
}
