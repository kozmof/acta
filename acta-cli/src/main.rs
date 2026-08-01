use acta_boundary::{OpenAiCompatibleBackend, StandardLlmBlocks, TokenPricing};
use acta_core::{
    diff_projection, project_ablated, structural_cone, ActId, Artifact, BlockType, TraceView,
};
use acta_engine::{Budget, ExecutablePipeline, InMemoryProposeCache, PipelineNode, Scheduler};
use acta_store::{ActaStore, JsonlStore, Session};
use serde::Deserialize;
use std::{env, fs, sync::Arc, time::Duration};

fn usage() -> ! {
    eprintln!("usage:\n  acta heads <jsonl> <session.json>\n  acta fold <jsonl> <session.json> [tip]\n  acta ablate <jsonl> <session.json> <target> [tip]\n  acta visibility-ablate <jsonl> <session.json> <tip> <target> <new-branch>\n  acta diff <jsonl> <session.json> <from> <to>\n  acta branch <session.json> <name> <position>\n  acta pivotality <jsonl> <session.json> <id>\n  acta run <jsonl> <session.json> <pipeline.json> [branch]\n\nrun and visibility-ablate use ACTA_API_KEY, ACTA_MODEL, ACTA_ENDPOINT, and optional ACTA_INPUT_MICROS_PER_MILLION_TOKENS / ACTA_OUTPUT_MICROS_PER_MILLION_TOKENS");
    std::process::exit(2)
}

#[derive(Deserialize)]
struct PipelineFile {
    nodes: Vec<BlockType>,
    max_acta: u64,
    wall_clock_ms: u64,
    #[serde(default)]
    cost_ceiling_micros: u64,
    #[serde(default)]
    max_retries: usize,
}

fn load_session(path: &str) -> Result<Session, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn save_session(path: &str, session: &Session) -> Result<(), Box<dyn std::error::Error>> {
    fs::write(path, serde_json::to_vec_pretty(session)?)?;
    Ok(())
}
fn open_trace(path: &str, session: &Session) -> Result<JsonlStore, acta_store::StoreError> {
    JsonlStore::open_with_root(path, session.root().clone())
}
fn id(value: Option<&String>) -> ActId {
    ActId(value.cloned().unwrap_or_else(|| usage()))
}
fn producer() -> Result<StandardLlmBlocks<OpenAiCompatibleBackend>, Box<dyn std::error::Error>> {
    let endpoint = env::var("ACTA_ENDPOINT")
        .unwrap_or_else(|_| "https://api.openai.com/v1/chat/completions".into());
    let key = env::var("ACTA_API_KEY").map_err(|_| "ACTA_API_KEY is required")?;
    let model = env::var("ACTA_MODEL").map_err(|_| "ACTA_MODEL is required")?;
    let input_rate = env::var("ACTA_INPUT_MICROS_PER_MILLION_TOKENS")
        .unwrap_or_else(|_| "0".into())
        .parse()?;
    let output_rate = env::var("ACTA_OUTPUT_MICROS_PER_MILLION_TOKENS")
        .unwrap_or_else(|_| "0".into())
        .parse()?;
    let backend =
        OpenAiCompatibleBackend::new(endpoint, key, model).with_token_pricing(TokenPricing {
            input_micros_per_million: input_rate,
            output_micros_per_million: output_rate,
        });
    Ok(StandardLlmBlocks::new(backend, 16_384))
}

#[tokio::main(flavor = "current_thread")]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<_> = env::args().collect();
    let cmd = args.get(1).map(String::as_str).unwrap_or_else(|| usage());
    if cmd == "branch" {
        let path = args.get(2).map(String::as_str).unwrap_or_else(|| usage());
        let mut session = load_session(path)?;
        session.branch(
            args.get(3).cloned().unwrap_or_else(|| usage()),
            id(args.get(4)),
        )?;
        return save_session(path, &session);
    }
    let trace_path = args.get(2).map(String::as_str).unwrap_or_else(|| usage());
    let session_path = args.get(3).map(String::as_str).unwrap_or_else(|| usage());
    let mut session = load_session(session_path)?;
    let mut store = open_trace(trace_path, &session)?;
    match cmd {
        "heads" => println!("{}", serde_json::to_string_pretty(&store.heads())?),
        "fold" => {
            let tip = args
                .get(4)
                .map(|v| ActId(v.clone()))
                .or_else(|| session.branches.get("main").cloned())
                .unwrap_or_else(ActId::root);
            println!(
                "{}",
                serde_json::to_string_pretty(&acta_store::replay_checked(&session, &store, &tip)?)?
            );
        }
        "ablate" => {
            session.verify_version()?;
            let target = id(args.get(4));
            let tip = args
                .get(5)
                .map(|v| ActId(v.clone()))
                .or_else(|| session.branches.get("main").cloned())
                .unwrap_or_else(ActId::root);
            let cone = structural_cone(&store, &store.ids(), &target);
            println!(
                "{}",
                serde_json::to_string_pretty(&project_ablated(
                    &store,
                    session.root(),
                    &tip,
                    &cone
                )?)?
            );
        }
        "visibility-ablate" => {
            let tip = id(args.get(4));
            let target = id(args.get(5));
            let branch = args.get(6).map(String::as_str).unwrap_or_else(|| usage());
            let budget = Budget::bounded(1_000, 0, Duration::from_secs(300))?;
            let cache = InMemoryProposeCache::default();
            let backend = Arc::new(producer()?);
            // Acta are already durable in the trace, so the session index is
            // persisted whether or not the run succeeded: dropping it on error
            // would leave committed acta that no branch can address.
            let outcome = Scheduler::new(&mut store, &mut session, backend, &cache)?
                .run_visibility_ablation(&tip, &target, branch, &budget, 1)
                .await;
            save_session(session_path, &session)?;
            println!("{}", serde_json::to_string_pretty(&outcome?.reproposed)?);
        }
        "diff" => {
            let before = acta_store::replay_checked(&session, &store, &id(args.get(4)))?;
            let after = acta_store::replay_checked(&session, &store, &id(args.get(5)))?;
            println!(
                "{}",
                serde_json::to_string_pretty(&diff_projection(&before, &after))?
            );
        }
        "pivotality" => {
            let aggregate_id = id(args.get(4));
            let actum = store.get(&aggregate_id).ok_or("unknown id")?;
            let Some(Artifact::Aggregate(value)) = &actum.artifact else {
                return Err("not aggregate".into());
            };
            let siblings = value
                .siblings
                .iter()
                .map(|sibling_id| {
                    let artifact = store
                        .get(sibling_id)
                        .and_then(|item| item.artifact.as_ref())
                        .ok_or("missing sibling artifact")?;
                    Ok::<_, Box<dyn std::error::Error>>((sibling_id, artifact))
                })
                .collect::<Result<Vec<_>, _>>()?;
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &acta_boundary::analyze_pivotality(value, &siblings)?.pivotal
                )?
            );
        }
        "run" => {
            let config: PipelineFile =
                serde_json::from_slice(&fs::read(args.get(4).unwrap_or_else(|| usage()))?)?;
            let pipeline = ExecutablePipeline {
                nodes: config.nodes.into_iter().map(PipelineNode::Block).collect(),
                budget: Budget::bounded(
                    config.max_acta,
                    config.cost_ceiling_micros,
                    Duration::from_millis(config.wall_clock_ms),
                )?,
                max_retries: config.max_retries,
            };
            let branch = args.get(5).map(String::as_str).unwrap_or("main");
            let cache = InMemoryProposeCache::default();
            let backend = Arc::new(producer()?);
            let outcome = Scheduler::new(&mut store, &mut session, backend, &cache)?
                .run(branch, &pipeline)
                .await;
            save_session(session_path, &session)?;
            let report = outcome?;
            println!(
                "branch={} tip={} successful={} failed={} cost_micros={}",
                report.branch,
                report.tip,
                report.successful_acta,
                report.failed_acta,
                report.cost_micros
            );
        }
        _ => usage(),
    }
    Ok(())
}
