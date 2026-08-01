//! Pipeline shape and its static type-check. Nothing here executes: an
//! ill-typed pipeline is rejected before a single token is spent.

use acta_core::{BlockType, Material, Strategy};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Debug)]
pub enum PipelineNode {
    Block(BlockType),
    /// Skip the LLM phase: fold `raw` (a serialized artifact) for `block` with
    /// no model call. Decoded and validated on the same path as an LLM
    /// proposal, so it must still satisfy the block's precondition and
    /// `validate_b`; it simply supplies the content deterministically.
    InjectedBlock {
        block: BlockType,
        raw: String,
    },
    FanOut {
        block: BlockType,
        samples: usize,
        strategy: Strategy,
    },
    FanOutPipeline {
        nodes: Vec<PipelineNode>,
        samples: usize,
        strategy: Strategy,
    },
    SubPipeline(Vec<PipelineNode>),
}

#[derive(Clone, Debug)]
pub struct ExecutablePipeline {
    pub nodes: Vec<PipelineNode>,
    pub budget: super::Budget,
    pub max_retries: usize,
}

#[derive(Clone, Debug)]
pub struct PipelineGraphNode {
    pub id: String,
    pub node: PipelineNode,
    pub after: BTreeSet<String>,
}

#[derive(Clone, Debug, Default)]
pub struct PipelineGraph {
    pub nodes: Vec<PipelineGraphNode>,
}

impl PipelineGraph {
    pub fn topological_nodes(&self) -> Result<Vec<PipelineGraphNode>, super::EngineError> {
        let ids = self
            .nodes
            .iter()
            .map(|node| node.id.clone())
            .collect::<BTreeSet<_>>();
        if ids.len() != self.nodes.len() {
            return Err(super::EngineError::InvalidPipelineGraph(
                "duplicate node id".into(),
            ));
        }
        if let Some(missing) = self
            .nodes
            .iter()
            .flat_map(|node| node.after.iter())
            .find(|id| !ids.contains(*id))
        {
            return Err(super::EngineError::InvalidPipelineGraph(format!(
                "unknown dependency {missing}"
            )));
        }
        let mut emitted = BTreeSet::new();
        let mut output = Vec::with_capacity(self.nodes.len());
        while output.len() < self.nodes.len() {
            let next = self
                .nodes
                .iter()
                .filter(|node| !emitted.contains(&node.id) && node.after.is_subset(&emitted))
                .min_by(|left, right| left.id.cmp(&right.id));
            let Some(next) = next else {
                return Err(super::EngineError::InvalidPipelineGraph(
                    "dependency cycle".into(),
                ));
            };
            emitted.insert(next.id.clone());
            output.push(next.clone());
        }
        Ok(output)
    }

    pub fn linearize(&self) -> Result<Vec<PipelineNode>, super::EngineError> {
        Ok(self
            .topological_nodes()?
            .into_iter()
            .map(|node| node.node)
            .collect())
    }

    pub fn topological_layers(&self) -> Result<Vec<Vec<PipelineGraphNode>>, super::EngineError> {
        let ordered = self.topological_nodes()?;
        let mut depths = BTreeMap::<String, usize>::new();
        let mut layers = Vec::<Vec<PipelineGraphNode>>::new();
        for node in ordered {
            let depth = node
                .after
                .iter()
                .filter_map(|id| depths.get(id))
                .max()
                .map_or(0, |depth| depth + 1);
            if layers.len() == depth {
                layers.push(Vec::new());
            }
            depths.insert(node.id.clone(), depth);
            layers[depth].push(node);
        }
        Ok(layers)
    }

    pub fn validate_contracts(
        &self,
        budget: &super::Budget,
        max_retries: usize,
    ) -> Result<(), super::EngineError> {
        let mut paths = BTreeMap::<String, Vec<PipelineNode>>::new();
        for node in self.topological_nodes()? {
            if node.after.len() > 1 {
                return Err(super::EngineError::InvalidPipelineGraph(
                    "divergent dependencies require an explicit aggregate or merge".into(),
                ));
            }
            let mut path = node
                .after
                .iter()
                .next()
                .and_then(|id| paths.get(id))
                .cloned()
                .unwrap_or_default();
            path.push(node.node.clone());
            ExecutablePipeline {
                nodes: path.clone(),
                budget: budget.clone(),
                max_retries,
            }
            .validate()?;
            paths.insert(node.id, path);
        }
        Ok(())
    }

    fn is_linear_chain(&self) -> bool {
        if self.nodes.is_empty() {
            return false;
        }
        let roots = self
            .nodes
            .iter()
            .filter(|node| node.after.is_empty())
            .count();
        let edges = self
            .nodes
            .iter()
            .map(|node| node.after.len())
            .sum::<usize>();
        let mut successor_counts = BTreeMap::<&str, usize>::new();
        for dependency in self.nodes.iter().flat_map(|node| node.after.iter()) {
            *successor_counts.entry(dependency.as_str()).or_default() += 1;
        }
        roots == 1
            && edges == self.nodes.len() - 1
            && self.nodes.iter().all(|node| node.after.len() <= 1)
            && successor_counts.values().all(|count| *count <= 1)
    }
}

/// What a pipeline position can assume is available, tracked abstractly. The
/// admissible moves and the effect of each move both come from
/// `BlockType`'s contract, so the static checker and the runtime validator
/// cannot disagree about what a block needs.
#[derive(Clone, Debug, Default)]
struct SymbolicProjection {
    available: BTreeSet<Material>,
}

impl SymbolicProjection {
    fn admits(&self, block: BlockType) -> bool {
        if !block.is_pipeline_step() {
            return false;
        }
        let required = block.requires();
        required.is_empty()
            || required
                .iter()
                .any(|material| self.available.contains(material))
    }

    fn advance(&mut self, block: BlockType) {
        // Destroy first: a Fatal Critique and a decided Evidence both consume
        // what they acted on, so nothing later may assume it survived.
        for lost in block.invalidates() {
            self.available.remove(lost);
        }
        for gained in block.produces() {
            self.available.insert(*gained);
        }
    }
}

impl ExecutablePipeline {
    pub fn from_graph(
        graph: &PipelineGraph,
        budget: super::Budget,
        max_retries: usize,
    ) -> Result<Self, super::EngineError> {
        if !graph.is_linear_chain() {
            return Err(super::EngineError::InvalidPipelineGraph(
                "use Scheduler::run_graph for a branching pipeline graph".into(),
            ));
        }
        let pipeline = Self {
            nodes: graph.linearize()?,
            budget,
            max_retries,
        };
        pipeline.validate()?;
        Ok(pipeline)
    }

    pub(crate) fn flattened_nodes(&self) -> Vec<PipelineNode> {
        fn append(nodes: &[PipelineNode], out: &mut Vec<PipelineNode>) {
            for node in nodes {
                match node {
                    PipelineNode::SubPipeline(inner) => append(inner, out),
                    other => out.push(other.clone()),
                }
            }
        }
        let mut out = Vec::new();
        append(&self.nodes, &mut out);
        out
    }

    fn nested(&self, nodes: &[PipelineNode]) -> Self {
        Self {
            nodes: nodes.to_vec(),
            budget: self.budget.clone(),
            max_retries: self.max_retries,
        }
    }

    fn terminal_block(&self) -> Option<BlockType> {
        self.flattened_nodes().last().and_then(|node| match node {
            PipelineNode::Block(block)
            | PipelineNode::InjectedBlock { block, .. }
            | PipelineNode::FanOut { block, .. } => Some(*block),
            PipelineNode::FanOutPipeline { nodes, .. } => self.nested(nodes).terminal_block(),
            PipelineNode::SubPipeline(_) => None,
        })
    }

    pub fn validate(&self) -> Result<(), super::EngineError> {
        self.validate_from(SymbolicProjection::default()).map(|_| ())
    }

    fn validate_from(
        &self,
        mut p: SymbolicProjection,
    ) -> Result<SymbolicProjection, super::EngineError> {
        let nodes = self.flattened_nodes();
        if nodes.is_empty() {
            return Err(super::EngineError::IllTyped(BlockType::Thought));
        }
        for node in &nodes {
            let block = match node {
                PipelineNode::Block(block) => *block,
                // An injected block carries the same contract as its LLM
                // counterpart: same precondition, same postcondition. Only the
                // producer differs, so type-checking treats it identically.
                PipelineNode::InjectedBlock { block, .. } => *block,
                PipelineNode::FanOut { block, samples, .. } => {
                    if *samples == 0 {
                        return Err(super::EngineError::EmptyFanOut);
                    }
                    *block
                }
                PipelineNode::FanOutPipeline { nodes, samples, .. } => {
                    if *samples == 0 {
                        return Err(super::EngineError::EmptyFanOut);
                    }
                    let nested = self.nested(nodes);
                    if nested
                        .flattened_nodes()
                        .iter()
                        .any(|node| matches!(node, PipelineNode::InjectedBlock { .. }))
                    {
                        return Err(super::EngineError::InvalidPipelineGraph(
                            "injected blocks are not allowed inside a fan-out".into(),
                        ));
                    }
                    // A replicated sub-pipeline is a step at the surrounding
                    // position, so its first node inherits the projection
                    // established by the outer pipeline; the replica's own
                    // first node was already checked against `p`.
                    nested.validate_from(p.clone())?;
                    nested
                        .terminal_block()
                        .ok_or(super::EngineError::IllTyped(BlockType::Aggregate))?
                }
                PipelineNode::SubPipeline(_) => unreachable!("sub-pipelines are flattened"),
            };
            if !matches!(node, PipelineNode::FanOutPipeline { .. }) && !p.admits(block) {
                return Err(super::EngineError::IllTyped(block));
            }
            match node {
                PipelineNode::FanOut {
                    strategy, block, ..
                } => join_admits(*strategy, *block)?,
                PipelineNode::FanOutPipeline {
                    strategy, nodes, ..
                } => {
                    let terminal = self
                        .nested(nodes)
                        .terminal_block()
                        .ok_or(super::EngineError::IllTyped(BlockType::Aggregate))?;
                    join_admits(*strategy, terminal)?;
                }
                _ => {}
            }
            p.advance(block);
        }
        Ok(p)
    }
}

/// A join strategy constrains what its replicas may be: only Decisions can be
/// voted on, and only commuting artifacts can be unioned.
fn join_admits(strategy: Strategy, block: BlockType) -> Result<(), super::EngineError> {
    match strategy {
        Strategy::Vote if block != BlockType::Decision => {
            Err(super::EngineError::IllTyped(block))
        }
        Strategy::Union if !block.commutes() => Err(super::EngineError::IllTyped(block)),
        _ => Ok(()),
    }
}
