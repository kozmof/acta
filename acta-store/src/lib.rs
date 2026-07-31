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
    #[error(transparent)]
    RenderTrace(#[from] acta_boundary::RenderTraceError),
    #[error("unsupported recorded validation policy: {0}")]
    ValidationPolicy(String),
    #[error("unsupported recorded serialization policy: {0}")]
    SerializePolicy(String),
    #[error("unsupported recorded parse policy: {0}")]
    ParsePolicy(String),
    #[error("reference does not exist: {0}")]
    MissingReference(ActId),
    #[error("superseded actum does not exist: {0}")]
    MissingSupersedes(ActId),
    #[error(
        "superseded actum {superseded} is not an ancestor of revision parent {revision_parent}"
    )]
    SupersedesNotAncestor {
        superseded: ActId,
        revision_parent: ActId,
    },
    #[error("store root cannot change after acta have been appended")]
    RootImmutable,
    #[error("unknown session position: {0}")]
    UnknownPosition(ActId),
    #[error("proposal input hash does not match its recorded projection/context identity")]
    InputHashMismatch,
    #[error("artifact/tool provenance mismatch: {0}")]
    Provenance(String),
}
pub trait ActaStore: TraceView + ValidationView {
    fn append(&mut self, actum: Actum) -> Result<(), StoreError>;
    fn ids(&self) -> Vec<ActId>;
    fn children(&self, parent: &ActId) -> Vec<ActId>;
    fn heads(&self) -> Vec<ActId>;
    fn root_projection(&self) -> &Projection;
    fn bind_root_projection(&mut self, root: Projection) -> Result<(), StoreError>;
}
#[derive(Clone, Debug, Default)]
pub struct MemoryStore {
    acta: BTreeMap<ActId, Actum>,
    root: Projection,
}
impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_root(root: Projection) -> Self {
        Self {
            acta: BTreeMap::new(),
            root,
        }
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
        if actum.metadata.stages.render != RENDER_POLICY_VERSION {
            return Err(StoreError::RenderPolicy(
                actum.metadata.stages.render.clone(),
            ));
        }
        if actum.metadata.stages.validate != VALIDATE_VERSION {
            return Err(StoreError::ValidationPolicy(
                actum.metadata.stages.validate.clone(),
            ));
        }
        if actum.metadata.stages.serialize != SERIALIZE_TEMPLATE_VERSION {
            return Err(StoreError::SerializePolicy(
                actum.metadata.stages.serialize.clone(),
            ));
        }
        if actum.metadata.stages.parse != PARSE_VERSION {
            return Err(StoreError::ParsePolicy(actum.metadata.stages.parse.clone()));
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
        if actum.metadata.input_identity.is_none() {
            return Err(StoreError::Metadata("missing input identity".into()));
        }
        if actum.artifact.is_none() {
            let projection = self
                .projection_for_candidate(actum)
                .map_err(|_| StoreError::MissingParent(actum.parent.clone()))?;
            let context = acta_boundary::render_trace_versioned(
                self,
                &projection,
                &actum.parent,
                actum.block_type(),
                &actum.metadata.stages.render,
                token_budget,
            )?;
            self.verify_input_identity(actum, &projection, &context)?;
        }
        if let Some(artifact) = &actum.artifact {
            let projection = self
                .projection_for_candidate(actum)
                .map_err(|_| StoreError::MissingParent(actum.parent.clone()))?;
            let mut context = acta_boundary::render_trace_versioned(
                self,
                &projection,
                &actum.parent,
                artifact.block(),
                &actum.metadata.stages.render,
                token_budget,
            )?;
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
            self.verify_input_identity(actum, &projection, &context)?;
            validate(
                artifact,
                artifact.block(),
                &context,
                &projection,
                self,
                &actum.parent,
            )?;
            self.validate_tool_provenance(actum, artifact)?;
        }
        self.validate_supersedes(actum)
    }
    fn validate_tool_provenance(
        &self,
        actum: &Actum,
        artifact: &Artifact,
    ) -> Result<(), StoreError> {
        let own = actum
            .metadata
            .tool_calls
            .iter()
            .map(|call| call.id.as_str())
            .collect::<BTreeSet<_>>();
        if own.len() != actum.metadata.tool_calls.len()
            || actum.metadata.tool_calls.iter().any(|call| {
                call.id.trim().is_empty()
                    || call.name.trim().is_empty()
                    || call.input.trim().is_empty()
                    || call.pinned_result.trim().is_empty()
            })
        {
            return Err(StoreError::Provenance(
                "tool-call ids must be unique and all fields must be non-empty".into(),
            ));
        }

        let Artifact::Evidence(evidence) = artifact.delegated() else {
            if own.is_empty() {
                return Ok(());
            }
            return Err(StoreError::Provenance(
                "successful tool effects require an Evidence artifact".into(),
            ));
        };
        let cited = evidence
            .source
            .iter()
            .filter_map(|source| match source {
                EvidenceSource::ToolCall { id } => Some(id.as_str()),
                _ => None,
            })
            .collect::<BTreeSet<_>>();
        let mut available = own.clone();
        if let Artifact::Aggregate(aggregate) = artifact {
            for sibling in &aggregate.siblings {
                if let Some(sibling) = self.acta.get(sibling) {
                    available.extend(
                        sibling
                            .metadata
                            .tool_calls
                            .iter()
                            .map(|call| call.id.as_str()),
                    );
                }
            }
        }
        if !cited.is_subset(&available) {
            return Err(StoreError::Provenance(
                "Evidence cites an unpinned tool-call id".into(),
            ));
        }
        if !own.is_subset(&cited) {
            return Err(StoreError::Provenance(
                "every pinned tool call must be cited by Evidence.source".into(),
            ));
        }
        Ok(())
    }
    fn verify_input_identity(
        &self,
        actum: &Actum,
        projection: &Projection,
        context: &Context,
    ) -> Result<(), StoreError> {
        let identity = actum
            .metadata
            .input_identity
            .as_ref()
            .ok_or_else(|| StoreError::Metadata("missing input identity".into()))?;
        if identity.context_digest != canonical_hash(context)
            || input_hash(actum.block_type(), projection, &actum.metadata).as_ref()
                != Some(&actum.input_hash)
        {
            return Err(StoreError::InputHashMismatch);
        }
        Ok(())
    }
    fn projection_for_candidate(&self, actum: &Actum) -> Result<Projection, FoldError> {
        let path = parent_path(self, &actum.parent)?;
        let mut superseded: BTreeSet<_> = path
            .iter()
            .filter_map(|ancestor| ancestor.supersedes.clone())
            .collect();
        superseded.extend(actum.supersedes.iter().cloned());
        let projection = path
            .into_iter()
            .filter(|ancestor| !superseded.contains(&ancestor.id))
            .fold(self.root.clone(), |projection, ancestor| {
                apply_effective_actum(&projection, ancestor)
            });
        Ok(mark_superseded(&projection, superseded))
    }
    fn append_historical(&mut self, actum: Actum) -> Result<(), StoreError> {
        verify_actum(&actum)?;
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
        self.validate_supersedes(&actum)?;
        self.acta.insert(actum.id.clone(), actum);
        Ok(())
    }
    fn validate_supersedes(&self, actum: &Actum) -> Result<(), StoreError> {
        let Some(old_id) = &actum.supersedes else {
            return Ok(());
        };
        self.acta
            .get(old_id)
            .ok_or_else(|| StoreError::MissingSupersedes(old_id.clone()))?;
        let mut cursor = actum.parent.clone();
        let mut found = false;
        while cursor != ActId::root() {
            if cursor == *old_id {
                found = true;
                break;
            }
            let Some(parent) = self
                .acta
                .get(&cursor)
                .map(|candidate| candidate.parent.clone())
            else {
                break;
            };
            cursor = parent;
        }
        if !found {
            return Err(StoreError::SupersedesNotAncestor {
                superseded: old_id.clone(),
                revision_parent: actum.parent.clone(),
            });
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
    fn root_projection(&self) -> &Projection {
        &self.root
    }
    fn bind_root_projection(&mut self, root: Projection) -> Result<(), StoreError> {
        if !self.acta.is_empty() && self.root != root {
            return Err(StoreError::RootImmutable);
        }
        self.root = root;
        Ok(())
    }
}
pub struct JsonlStore {
    path: PathBuf,
    memory: MemoryStore,
}
impl JsonlStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, StoreError> {
        Self::open_with_root(path, Projection::default())
    }
    pub fn open_with_root(path: impl AsRef<Path>, root: Projection) -> Result<Self, StoreError> {
        Self::open_mode(path, root, false)
    }
    /// Explicit compatibility/migration mode. Envelope and graph integrity are
    /// checked, but historical boundary semantics are not re-run.
    pub fn open_trusted_historical(
        path: impl AsRef<Path>,
        root: Projection,
    ) -> Result<Self, StoreError> {
        Self::open_mode(path, root, true)
    }
    fn open_mode(
        path: impl AsRef<Path>,
        root: Projection,
        trusted_historical: bool,
    ) -> Result<Self, StoreError> {
        let path = path.as_ref().to_owned();
        let mut memory = MemoryStore::with_root(root);
        if path.exists() {
            for line in BufReader::new(File::open(&path)?).lines() {
                let line = line?;
                if !line.trim().is_empty() {
                    let actum = serde_json::from_str(&line)?;
                    if trusted_historical {
                        memory.append_historical(actum)?;
                    } else {
                        memory.append(actum)?;
                    }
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
    fn root_projection(&self) -> &Projection {
        self.memory.root_projection()
    }
    fn bind_root_projection(&mut self, root: Projection) -> Result<(), StoreError> {
        self.memory.bind_root_projection(root)
    }
}
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Session {
    pub goal: String,
    pub apply_version: String,
    root: Projection,
    #[serde(default)]
    pub acta: BTreeSet<ActId>,
    pub branches: BTreeMap<String, ActId>,
    pub frontier: BTreeSet<ActId>,
    #[serde(default)]
    pub snapshots: BTreeMap<ActId, Snapshot>,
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
            snapshots: BTreeMap::new(),
        }
    }
    pub fn root(&self) -> &Projection {
        &self.root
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
    pub fn branch(&mut self, name: impl Into<String>, at: ActId) -> Result<(), StoreError> {
        if at != ActId::root() && !self.acta.contains(&at) {
            return Err(StoreError::UnknownPosition(at));
        }
        self.branches.insert(name.into(), at);
        Ok(())
    }
    pub fn record(&mut self, actum: &Actum) {
        self.acta.insert(actum.id.clone());
    }
}
