use acta_boundary::{OpenAiCompatibleBackend, StandardLlmBlocks, TokenPricing};
use acta_core::{
    diff_projection, project_ablated, structural_cone, ActId, Artifact, BlockType, TraceView,
};
use acta_engine::{
    Budget, ExecutablePipeline, InMemoryProposeCache, PipelineGraph, PipelineGraphNode,
    PipelineNode, Scheduler,
};
use acta_store::{ActaStore, JsonlStore, Session};
use serde::Deserialize;
use std::{collections::BTreeSet, env, fs, sync::Arc, time::Duration};

fn usage() -> ! {
    eprintln!("usage:\n  acta heads <jsonl> <session.json>\n  acta fold <jsonl> <session.json> [tip]\n  acta ablate <jsonl> <session.json> <target> [tip]\n  acta visibility-ablate <jsonl> <session.json> <tip> <target> <new-branch>\n  acta diff <jsonl> <session.json> <from> <to>\n  acta branch <session.json> <name> <position>\n  acta pivotality <jsonl> <session.json> <id>\n  acta run <jsonl> <session.json> <pipeline.json> [branch]\n\nrun and visibility-ablate use ACTA_API_KEY, ACTA_MODEL, ACTA_ENDPOINT, and optional ACTA_INPUT_MICROS_PER_MILLION_TOKENS / ACTA_OUTPUT_MICROS_PER_MILLION_TOKENS");
    std::process::exit(2)
}

#[derive(Deserialize)]
struct PipelineFile {
    #[serde(default)]
    nodes: Vec<PipelineNodeFile>,
    #[serde(default)]
    graph: Vec<PipelineGraphNodeFile>,
    max_acta: u64,
    wall_clock_ms: u64,
    #[serde(default)]
    cost_ceiling_micros: u64,
    #[serde(default)]
    max_retries: usize,
    #[serde(default)]
    goto_iterations: Option<u64>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum PipelineNodeFile {
    Block(BlockType),
    Structured(StructuredPipelineNode),
}

#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
enum StructuredPipelineNode {
    Block {
        block: BlockType,
    },
    Injected {
        block: BlockType,
        artifact: serde_json::Value,
    },
    FanOut {
        block: BlockType,
        samples: usize,
        strategy: acta_core::Strategy,
    },
    FanOutPipeline {
        nodes: Vec<PipelineNodeFile>,
        samples: usize,
        strategy: acta_core::Strategy,
    },
    SubPipeline {
        nodes: Vec<PipelineNodeFile>,
    },
}

impl PipelineNodeFile {
    fn into_node(self) -> Result<PipelineNode, serde_json::Error> {
        Ok(match self {
            Self::Block(block) => PipelineNode::Block(block),
            Self::Structured(StructuredPipelineNode::Block { block }) => PipelineNode::Block(block),
            Self::Structured(StructuredPipelineNode::Injected { block, artifact }) => {
                PipelineNode::InjectedBlock {
                    block,
                    raw: serde_json::to_string(&artifact)?,
                }
            }
            Self::Structured(StructuredPipelineNode::FanOut {
                block,
                samples,
                strategy,
            }) => PipelineNode::FanOut {
                block,
                samples,
                strategy,
            },
            Self::Structured(StructuredPipelineNode::FanOutPipeline {
                nodes,
                samples,
                strategy,
            }) => PipelineNode::FanOutPipeline {
                nodes: convert_nodes(nodes)?,
                samples,
                strategy,
            },
            Self::Structured(StructuredPipelineNode::SubPipeline { nodes }) => {
                PipelineNode::SubPipeline(convert_nodes(nodes)?)
            }
        })
    }
}

impl PipelineNodeFile {
    fn requires_model(&self) -> bool {
        match self {
            Self::Structured(StructuredPipelineNode::Injected { .. }) => false,
            Self::Structured(StructuredPipelineNode::SubPipeline { nodes }) => {
                nodes.iter().any(Self::requires_model)
            }
            _ => true,
        }
    }
}

fn convert_nodes(nodes: Vec<PipelineNodeFile>) -> Result<Vec<PipelineNode>, serde_json::Error> {
    nodes.into_iter().map(PipelineNodeFile::into_node).collect()
}

#[derive(Deserialize)]
struct PipelineGraphNodeFile {
    id: String,
    node: PipelineNodeFile,
    #[serde(default)]
    after: BTreeSet<String>,
}

impl PipelineGraphNodeFile {
    fn into_node(self) -> Result<PipelineGraphNode, serde_json::Error> {
        Ok(PipelineGraphNode {
            id: self.id,
            node: self.node.into_node()?,
            after: self.after,
        })
    }
}

fn load_session(path: &str) -> Result<Session, Box<dyn std::error::Error>> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}
fn save_session(path: &str, session: &Session) -> Result<(), Box<dyn std::error::Error>> {
    session.save_atomic(path)?;
    Ok(())
}
fn open_trace(path: &str, session: &Session) -> Result<JsonlStore, acta_store::StoreError> {
    JsonlStore::open_with_root(path, session.root().clone())
}
fn id(value: Option<&String>) -> ActId {
    ActId(value.cloned().unwrap_or_else(|| usage()).into())
}
fn producer(
    required: bool,
) -> Result<StandardLlmBlocks<OpenAiCompatibleBackend>, Box<dyn std::error::Error>> {
    let endpoint = env::var("ACTA_ENDPOINT")
        .unwrap_or_else(|_| "https://api.openai.com/v1/chat/completions".into());
    let key = env::var("ACTA_API_KEY")
        .or_else(|error| {
            if required {
                Err(error)
            } else {
                Ok(String::new())
            }
        })
        .map_err(|_| "ACTA_API_KEY is required")?;
    let model = env::var("ACTA_MODEL")
        .or_else(|error| {
            if required {
                Err(error)
            } else {
                Ok("injected-only".into())
            }
        })
        .map_err(|_| "ACTA_MODEL is required")?;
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pipeline_config_accepts_legacy_and_structured_nodes() {
        let config: PipelineFile = serde_json::from_value(serde_json::json!({
            "nodes": [
                "thought",
                {"kind": "fan_out", "block": "decision", "samples": 5, "strategy": "vote"},
                {"kind": "injected", "block": "output", "artifact": {
                    "block": "output",
                    "payload": {"deliverable": "done", "grounds": []}
                }}
            ],
            "max_acta": 20,
            "wall_clock_ms": 1000,
            "goto_iterations": 3
        }))
        .unwrap();
        let nodes = convert_nodes(config.nodes).unwrap();
        assert!(matches!(nodes[0], PipelineNode::Block(BlockType::Thought)));
        assert!(matches!(nodes[1], PipelineNode::FanOut { samples: 5, .. }));
        assert!(matches!(nodes[2], PipelineNode::InjectedBlock { .. }));
        assert_eq!(config.goto_iterations, Some(3));
    }

    #[test]
    fn pipeline_config_accepts_dependency_graphs() {
        let config: PipelineFile = serde_json::from_value(serde_json::json!({
            "graph": [
                {"id": "explore", "node": "thought"},
                {"id": "decide", "node": {"kind": "block", "block": "decision"}, "after": ["explore"]}
            ],
            "max_acta": 20,
            "wall_clock_ms": 1000
        })).unwrap();
        assert_eq!(config.graph.len(), 2);
        assert!(config.graph[1].after.contains("explore"));
    }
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
                .map(|v| ActId(v.clone().into()))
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
                .map(|v| ActId(v.clone().into()))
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
            let backend = Arc::new(producer(true)?);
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
            if config.nodes.is_empty() == config.graph.is_empty() {
                return Err("pipeline config must contain exactly one of nodes or graph".into());
            }
            let mut budget = Budget::bounded(
                config.max_acta,
                config.cost_ceiling_micros,
                Duration::from_millis(config.wall_clock_ms),
            )?;
            if let Some(limit) = config.goto_iterations {
                budget = budget.with_goto_iterations(limit)?;
            }
            let branch = args.get(5).map(String::as_str).unwrap_or("main");
            let cache = InMemoryProposeCache::default();
            let requires_model = config.nodes.iter().any(PipelineNodeFile::requires_model)
                || config.graph.iter().any(|node| node.node.requires_model());
            let backend = Arc::new(producer(requires_model)?);
            let mut scheduler = Scheduler::new(&mut store, &mut session, backend, &cache)?;
            if !config.graph.is_empty() {
                let graph = PipelineGraph {
                    nodes: config
                        .graph
                        .into_iter()
                        .map(PipelineGraphNodeFile::into_node)
                        .collect::<Result<_, _>>()?,
                };
                let outcome = scheduler
                    .run_graph(branch, &graph, &budget, config.max_retries)
                    .await;
                save_session(session_path, &session)?;
                let report = outcome?;
                println!("{}", serde_json::to_string_pretty(&report.branches)?);
                return Ok(());
            }
            let pipeline =
                ExecutablePipeline::new(convert_nodes(config.nodes)?, budget, config.max_retries)?;
            let outcome = scheduler.run(branch, &pipeline).await;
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
