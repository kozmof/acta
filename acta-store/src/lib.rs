mod merge;
mod ops;
use acta_core::*;
pub use merge::*;
pub use ops::*;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Write},
    path::{Path, PathBuf},
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("actum already exists: {0}")]
    Duplicate(ActId),
    #[error("parent does not exist: {0}")]
    MissingParent(ActId),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("invalid JSONL: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid actum envelope: {0}")]
    Integrity(#[from] IntegrityError),
    #[error("artifact violates its fiber contract: {0}")]
    Semantic(#[from] Reject),
    #[error("actum metadata is incomplete: {0}")]
    Metadata(String),
    #[error("unsupported recorded render policy: {0}")]
    RenderPolicy(String),
    #[error("reference does not exist: {0}")]
    MissingReference(ActId),
    #[error("superseded actum does not exist: {0}")]
    MissingSupersedes(ActId),
    #[error("supersession changes block type: old={old:?}, new={new:?}")]
    SupersedesBlockMismatch { old: BlockType, new: BlockType },
    #[error("actum has already been superseded: {0}")]
    AlreadySuperseded(ActId),
    #[error("superseded actum is not active at the revision parent: {0}")]
    SupersedesInactive(ActId),
}
pub trait ActaStore: TraceView + ValidationView {
    fn append(&mut self, actum: Actum) -> Result<(), StoreError>;
    fn ids(&self) -> Vec<ActId>;
    fn children(&self, parent: &ActId) -> Vec<ActId>;
    fn heads(&self) -> Vec<ActId>;
}
#[derive(Clone, Debug, Default)]
pub struct MemoryStore {
    acta: BTreeMap<ActId, Actum>,
}
impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn acta(&self) -> impl Iterator<Item = &Actum> {
        self.acta.values()
    }
    fn validate_candidate(&self, actum: &Actum) -> Result<(), StoreError> {
        verify_actum(actum)?;
        for (name, version) in [
            ("render", &actum.metadata.stages.render),
            ("serialize", &actum.metadata.stages.serialize),
            ("parse", &actum.metadata.stages.parse),
            ("validate", &actum.metadata.stages.validate),
        ] {
            if version.trim().is_empty() {
                return Err(StoreError::Metadata(format!(
                    "missing {name} stage version"
                )));
            }
        }
        let token_budget = actum
            .metadata
            .token_budget
            .ok_or_else(|| StoreError::Metadata("missing render token budget".into()))?;
        if self.acta.contains_key(&actum.id) {
            return Err(StoreError::Duplicate(actum.id.clone()));
        }
        if actum.parent != ActId::root() && !self.acta.contains_key(&actum.parent) {
            return Err(StoreError::MissingParent(actum.parent.clone()));
        }
        for reference in &actum.references {
            if reference != &ActId::root() && !self.acta.contains_key(reference) {
                return Err(StoreError::MissingReference(reference.clone()));
            }
        }
        if let Some(artifact) = &actum.artifact {
            let projection = project(self, &Projection::default(), &actum.parent)
                .map_err(|_| StoreError::MissingParent(actum.parent.clone()))?;
            let mut context = acta_boundary::render_active_versioned(
                &projection,
                artifact.block(),
                &actum.metadata.stages.render,
                token_budget,
            )
            .map_err(|error| StoreError::RenderPolicy(error.0))?;
            if let Artifact::Aggregate(aggregate) = artifact {
                context
                    .material
                    .extend(aggregate.siblings.iter().filter_map(|id| {
                        self.acta
                            .get(id)
                            .and_then(|sibling| sibling.artifact.as_ref())
                            .map(|value| Exhibit {
                                id: id.clone(),
                                block: value.block(),
                                content: serde_json::to_string(value)
                                    .expect("artifact serialization"),
                                role: ExhibitRole::TargetCandidate,
                            })
                    }));
            }
            validate(
                artifact,
                artifact.block(),
                &context,
                &projection,
                self,
                &actum.parent,
            )?;
        }
        self.validate_supersedes(actum)
    }
    fn validate_supersedes(&self, actum: &Actum) -> Result<(), StoreError> {
        let Some(old_id) = &actum.supersedes else {
            return Ok(());
        };
        let old = self
            .acta
            .get(old_id)
            .ok_or_else(|| StoreError::MissingSupersedes(old_id.clone()))?;
        if self.acta.values().any(|existing| {
            existing.supersedes.as_ref() == Some(old_id)
                && matches!(existing.execution, Execution::Success)
        }) {
            return Err(StoreError::AlreadySuperseded(old_id.clone()));
        }
        let (Some(old_block), Some(new_block)) = (old.block(), actum.block()) else {
            return Err(StoreError::MissingSupersedes(old_id.clone()));
        };
        if old_block != new_block {
            return Err(StoreError::SupersedesBlockMismatch {
                old: old_block,
                new: new_block,
            });
        }
        let projection = project(self, &Projection::default(), &actum.parent)
            .map_err(|_| StoreError::SupersedesInactive(old_id.clone()))?;
        let active = projection.active.claims.contains_key(old_id)
            || projection.active.assumptions.contains_key(old_id)
            || projection.active.hypotheses.contains_key(old_id)
            || projection.active.evidence.contains_key(old_id)
            || projection.active.decisions.contains_key(old_id);
        if !active {
            return Err(StoreError::SupersedesInactive(old_id.clone()));
        }
        Ok(())
    }
}
impl TraceView for MemoryStore {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        self.acta.get(id)
    }
}
impl ValidationView for MemoryStore {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.acta
            .get(id)
            .and_then(|actum| actum.artifact.as_ref().map(Artifact::block))
    }
    fn parent_of(&self, id: &ActId) -> Option<ActId> {
        self.acta.get(id).map(|a| a.parent.clone())
    }
    fn composed_step_of(&self, id: &ActId) -> Option<ComposedStep> {
        self.acta
            .get(id)
            .and_then(|a| a.metadata.composed_step.clone())
    }
}
impl ActaStore for MemoryStore {
    fn append(&mut self, actum: Actum) -> Result<(), StoreError> {
        self.validate_candidate(&actum)?;
        self.acta.insert(actum.id.clone(), actum);
        Ok(())
    }
    fn ids(&self) -> Vec<ActId> {
        self.acta.keys().cloned().collect()
    }
    fn children(&self, parent: &ActId) -> Vec<ActId> {
        self.acta
            .values()
            .filter(|a| &a.parent == parent)
            .map(|a| a.id.clone())
            .collect()
    }
    fn heads(&self) -> Vec<ActId> {
        let parents: BTreeSet<_> = self.acta.values().map(|a| a.parent.clone()).collect();
        self.acta
            .keys()
            .filter(|id| !parents.contains(*id))
            .cloned()
            .collect()
    }
}
pub struct JsonlStore {
    path: PathBuf,
    memory: MemoryStore,
}
impl JsonlStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        let path = path.as_ref().to_owned();
        let mut memory = MemoryStore::new();
        if path.exists() {
            for line in BufReader::new(File::open(&path)?).lines() {
                let line = line?;
                if !line.trim().is_empty() {
                    memory.append(serde_json::from_str(&line)?)?;
                }
            }
        }
        Ok(Self { path, memory })
    }
}
impl TraceView for JsonlStore {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        self.memory.get(id)
    }
}
impl ValidationView for JsonlStore {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.memory.block_of(id)
    }
    fn parent_of(&self, id: &ActId) -> Option<ActId> {
        self.memory.parent_of(id)
    }
    fn composed_step_of(&self, id: &ActId) -> Option<ComposedStep> {
        self.memory.composed_step_of(id)
    }
}
impl ActaStore for JsonlStore {
    fn append(&mut self, actum: Actum) -> Result<(), StoreError> {
        self.memory.validate_candidate(&actum)?;
        let mut encoded = serde_json::to_vec(&actum)?;
        encoded.push(b'\n');
        let mut f = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&self.path)?;
        let original_len = f.metadata()?.len();
        if let Err(error) = f.write_all(&encoded).and_then(|()| f.sync_data()) {
            let _ = f.set_len(original_len).and_then(|()| f.sync_data());
            return Err(StoreError::Io(error));
        }
        self.memory.acta.insert(actum.id.clone(), actum);
        Ok(())
    }
    fn ids(&self) -> Vec<ActId> {
        self.memory.ids()
    }
    fn children(&self, p: &ActId) -> Vec<ActId> {
        self.memory.children(p)
    }
    fn heads(&self) -> Vec<ActId> {
        self.memory.heads()
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub goal: String,
    pub apply_version: String,
    pub root: Projection,
    #[serde(default)]
    pub acta: BTreeSet<ActId>,
    pub branches: BTreeMap<String, ActId>,
    pub frontier: BTreeSet<ActId>,
}
impl Session {
    pub fn new(goal: impl Into<String>) -> Self {
        let goal = goal.into();
        Self {
            root: Projection::new(&goal),
            goal,
            apply_version: apply_version(),
            acta: BTreeSet::new(),
            branches: BTreeMap::from([("main".into(), ActId::root())]),
            frontier: BTreeSet::from([ActId::root()]),
        }
    }
    pub fn verify_version(&self) -> Result<(), String> {
        let v = apply_version();
        if self.apply_version == v {
            Ok(())
        } else {
            Err(format!(
                "apply version mismatch: trace={}, runtime={v}",
                self.apply_version
            ))
        }
    }
    pub fn branch(&mut self, name: impl Into<String>, at: ActId) {
        self.branches.insert(name.into(), at);
    }
    pub fn record(&mut self, actum: &Actum) {
        self.acta.insert(actum.id.clone());
    }
}
