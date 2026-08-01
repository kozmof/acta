mod merge;
mod ops;

use acta_core::{
    apply_effective_actum, apply_version, canonical_hash, input_hash, is_ancestor, mark_superseded,
    parent_path, precondition_satisfied, project, validate, verify_actum, ActId, Actum, Artifact,
    BlockType, ComposedStep, Context, EvidenceSource, FoldError, InputKind, IntegrityError,
    Projection, Reject, RenderTraceError, TraceView, ValidationView, PARSE_VERSION,
    RENDER_POLICY_VERSION, SERIALIZE_TEMPLATE_VERSION, VALIDATE_VERSION,
};
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs::{File, OpenOptions},
    io::{BufRead, BufReader, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{Arc, Mutex, PoisonError},
};

pub use merge::{
    merge_commuting_suffix, merge_conflicts, rebase, MergeConflict, MergeError, RebaseResult,
};
pub use ops::{
    advance_branch, append_to_branch, checkout, move_branch_cursor, replay_checked,
    verify_all_heads, verify_session, Archive, ReplayError, Snapshot,
};

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("actum already exists: {0}")]
    Duplicate(ActId),
    #[error("parent does not exist: {0}")]
    MissingParent(ActId),
    #[error("I/O: {0}")]
    Io(#[from] std::io::Error),
    #[error("append failed ({write}) and rollback also failed ({rollback}); the trace may contain a torn record")]
    Rollback {
        write: std::io::Error,
        rollback: std::io::Error,
    },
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
    RenderTrace(#[from] RenderTraceError),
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
    #[error("store could lend actum {0} but could not retain a shared handle to it")]
    MissingShare(ActId),
}
/// Record a fold, dropping the whole memo first if it has hit its ceiling.
/// Every entry is an optimization, so discarding them costs work and never
/// correctness.
fn remember(
    memo: &mut BTreeMap<ActId, MemoEntry>,
    id: ActId,
    depth: usize,
    projection: Projection,
) {
    if memo.len() >= MEMO_CAPACITY {
        memo.clear();
    }
    memo.insert(id, (depth, projection));
}

pub trait ActaStore: TraceView + ValidationView {
    /// Take a share of `actum`, which the store keeps for the life of the
    /// trace. Callers almost always need the actum afterwards — to advance a
    /// branch, to record it in the session, to return it — and an `Actum`
    /// carries whole artifacts, rejected completions, and pinned tool output,
    /// so handing over a share beats handing over a copy.
    fn append(&mut self, actum: Arc<Actum>) -> Result<(), StoreError>;
    /// A share of a stored actum. [`TraceView::get`] only lends, which forces
    /// a deep copy on any caller that must outlive the read borrow — a rebase
    /// or a merge holds its suffix across `&mut self` appends. Sharing lets
    /// them hold the same acta instead of copies of them.
    fn share(&self, id: &ActId) -> Option<Arc<Actum>>;
    /// Retain a stored actum across a later mutable store operation. A store
    /// that can lend an actum must also be able to share it; violating that
    /// invariant is an error, never a reason to deep-copy the record.
    fn share_required(&self, id: &ActId) -> Result<Arc<Actum>, StoreError> {
        self.share(id)
            .ok_or_else(|| StoreError::MissingShare(id.clone()))
    }
    fn ids(&self) -> Vec<ActId>;
    fn children(&self, parent: &ActId) -> Vec<ActId>;
    fn heads(&self) -> Vec<ActId>;
    fn root_projection(&self) -> &Projection;
    fn bind_root_projection(&mut self, root: Projection) -> Result<(), StoreError>;
}

/// Only every `MEMO_STRIDE`-th position is retained. A miss costs a longer
/// suffix fold and never a wrong answer, so thinning the memo trades a bounded
/// amount of work for a bounded amount of memory while keeping a linear load.
const MEMO_STRIDE: usize = 16;

/// Hard ceiling on retained folds. Reached only by a trace far longer than
/// `MEMO_STRIDE` anticipates, or by many distinct superseding tips; dropping
/// the memo wholesale is safe for the same reason a miss is.
const MEMO_CAPACITY: usize = 4_096;

/// A fold and the depth it was taken at, so the suffix walk knows which
/// positions fall on the stride.
type MemoEntry = (usize, Projection);

#[derive(Debug, Default)]
pub struct MemoryStore {
    acta: BTreeMap<ActId, Arc<Actum>>,
    children: BTreeMap<ActId, BTreeSet<ActId>>,
    heads: BTreeSet<ActId>,
    root: Projection,
    /// Memoized folds, keyed by tip. Acta are immutable and an actum's
    /// ancestry never changes, so an entry stays correct for the life of the
    /// store; only rebinding the root can invalidate it. Bounded by
    /// [`MEMO_STRIDE`] and [`MEMO_CAPACITY`].
    projections: Mutex<BTreeMap<ActId, MemoEntry>>,
}

impl Clone for MemoryStore {
    fn clone(&self) -> Self {
        // The memo is a pure cache, so a clone starts cold rather than
        // carrying a lock across. Cloning the acta shares them.
        Self::with_acta(self.acta.clone(), self.root.clone())
    }
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn with_root(root: Projection) -> Self {
        Self::with_acta(BTreeMap::new(), root)
    }
    fn with_acta(acta: BTreeMap<ActId, Arc<Actum>>, root: Projection) -> Self {
        let mut children = BTreeMap::<ActId, BTreeSet<ActId>>::new();
        let mut heads = acta.keys().cloned().collect::<BTreeSet<_>>();
        for actum in acta.values() {
            children
                .entry(actum.parent.clone())
                .or_default()
                .insert(actum.id.clone());
            heads.remove(&actum.parent);
        }
        Self {
            acta,
            children,
            heads,
            root,
            projections: Mutex::new(BTreeMap::new()),
        }
    }

    fn insert_indexed(&mut self, actum: Arc<Actum>) {
        self.children
            .entry(actum.parent.clone())
            .or_default()
            .insert(actum.id.clone());
        self.heads.remove(&actum.parent);
        self.heads.insert(actum.id.clone());
        self.acta.insert(actum.id.clone(), actum);
    }
    pub fn acta(&self) -> impl Iterator<Item = &Actum> {
        self.acta.values().map(Arc::as_ref)
    }

    /// Fold to `tip`, reusing the nearest memoized ancestor.
    ///
    /// Correct because acta are immutable: once an actum exists, its parent
    /// path is fixed, so a projection computed at it never changes. Effective
    /// trace normalization is not incremental — a superseding actum re-folds
    /// the whole prefix — so any suffix carrying one falls back to a full
    /// fold. This is what keeps loading and validating a trace linear instead
    /// of quadratic.
    fn memoized_projection(&self, root: &Projection, tip: &ActId) -> Result<Projection, FoldError> {
        if root != &self.root {
            return project(self, root, tip);
        }
        let mut memo = self
            .projections
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((_, hit)) = memo.get(tip) {
            return Ok(hit.clone());
        }
        let mut suffix = Vec::new();
        let mut cursor = tip.clone();
        let mut base = None;
        let mut seen = BTreeSet::new();
        while cursor != ActId::root() {
            if let Some((depth, hit)) = memo.get(&cursor) {
                base = Some((*depth, hit.clone()));
                break;
            }
            if !seen.insert(cursor.clone()) {
                return Err(FoldError::Cycle(cursor));
            }
            let actum = self
                .acta
                .get(&cursor)
                .ok_or_else(|| FoldError::Unknown(cursor.clone()))?;
            if actum.supersedes.is_some() {
                // Effective-trace normalization is not incremental, so a
                // suffix carrying a replacement re-folds the whole prefix.
                // Remember it by tip: without an entry, every later fold
                // through this position would pay for the refold again.
                let projection = project(self, root, tip)?;
                remember(&mut memo, tip.clone(), suffix.len(), projection.clone());
                return Ok(projection);
            }
            cursor = actum.parent.clone();
            suffix.push(actum);
        }
        let (base_depth, mut projection) = base.unwrap_or_else(|| (0, root.clone()));
        for (offset, actum) in suffix.into_iter().rev().enumerate() {
            projection = apply_effective_actum(&projection, actum);
            let depth = base_depth + offset + 1;
            if depth % MEMO_STRIDE == 0 {
                remember(&mut memo, actum.id.clone(), depth, projection.clone());
            }
        }
        Ok(projection)
    }
    fn validate_candidate(&self, actum: &Actum) -> Result<(), StoreError> {
        verify_actum(actum)?;
        let stages = &actum.metadata.stages;
        // A recorded version is accepted only when this build implements it,
        // so boundary semantics are never re-run under a policy that has since
        // changed meaning. Each stage names its own error so a rejection says
        // which policy drifted.
        for (name, recorded, expected, mismatch) in [
            (
                "render",
                &stages.render,
                RENDER_POLICY_VERSION,
                StoreError::RenderPolicy as fn(String) -> StoreError,
            ),
            (
                "validate",
                &stages.validate,
                VALIDATE_VERSION,
                StoreError::ValidationPolicy,
            ),
            (
                "serialize",
                &stages.serialize,
                SERIALIZE_TEMPLATE_VERSION,
                StoreError::SerializePolicy,
            ),
            (
                "parse",
                &stages.parse,
                PARSE_VERSION,
                StoreError::ParsePolicy,
            ),
        ] {
            if recorded.trim().is_empty() {
                return Err(StoreError::Metadata(format!(
                    "missing {name} stage version"
                )));
            }
            if recorded != expected {
                return Err(mismatch(recorded.to_string()));
            }
        }
        let token_budget = actum
            .metadata
            .token_budget
            .ok_or_else(|| StoreError::Metadata("missing render token budget".into()))?;
        self.validate_graph_position(actum)?;
        if actum.metadata.input_identity.is_none() {
            return Err(StoreError::Metadata("missing input identity".into()));
        }
        if actum.artifact.is_none() {
            let projection = self
                .projection_for_candidate(actum)
                .map_err(|_| StoreError::MissingParent(actum.parent.clone()))?;
            let context = acta_core::render_trace_versioned(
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
            let mut context = acta_core::render_trace_versioned(
                self,
                &projection,
                &actum.parent,
                artifact.block(),
                &actum.metadata.stages.render,
                token_budget,
            )?;
            if let Artifact::Aggregate(aggregate) = artifact {
                acta_core::extend_with_siblings(
                    &mut context,
                    aggregate.siblings.iter().filter_map(|id| {
                        let sibling = self.acta.get(id)?.artifact.as_ref()?;
                        Some((id, sibling))
                    }),
                );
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
            // Visibility ablation deliberately asks what a downstream move
            // would do after removing material it originally consumed. Every
            // ordinary producer and replay path must satisfy the declared
            // consume contract at its actual recorded position.
            let visibility_replay = actum
                .metadata
                .input_identity
                .as_ref()
                .is_some_and(|identity| identity.kind == InputKind::VisibilityReplay);
            if artifact.block() != BlockType::Aggregate
                && !visibility_replay
                && !precondition_satisfied(artifact.block(), &context)
            {
                return Err(Reject {
                    rule: "block.precondition".into(),
                    field: "context.material".into(),
                    detail: format!("context supplies none of {:?}", artifact.block().requires()),
                }
                .into());
            }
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
            return Ok(());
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
        // Without a replacement the candidate's projection is exactly the fold
        // at its parent, which the memo already knows.
        if actum.supersedes.is_none() {
            return self.memoized_projection(&self.root, &actum.parent);
        }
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
    fn append_historical(&mut self, actum: Arc<Actum>) -> Result<(), StoreError> {
        verify_actum(&actum)?;
        self.validate_graph_position(&actum)?;
        self.validate_supersedes(&actum)?;
        self.insert_indexed(actum);
        Ok(())
    }
    /// The graph facts every append checks, whatever else it verifies: the id
    /// is new, the parent exists, and every citation resolves.
    fn validate_graph_position(&self, actum: &Actum) -> Result<(), StoreError> {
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
        Ok(())
    }
    fn validate_supersedes(&self, actum: &Actum) -> Result<(), StoreError> {
        let Some(old_id) = &actum.supersedes else {
            return Ok(());
        };
        if !self.acta.contains_key(old_id) {
            return Err(StoreError::MissingSupersedes(old_id.clone()));
        }
        if !is_ancestor(self, old_id, &actum.parent) {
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
        self.acta.get(id).map(Arc::as_ref)
    }
    fn project_to(&self, root: &Projection, tip: &ActId) -> Result<Projection, FoldError> {
        self.memoized_projection(root, tip)
    }
}
impl ValidationView for MemoryStore {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.acta
            .get(id)
            .and_then(|actum| actum.artifact.as_ref().map(Artifact::block))
    }
    fn parent_of(&self, id: &ActId) -> Option<&ActId> {
        self.acta.get(id).map(|actum| &actum.parent)
    }
    fn composed_step_of(&self, id: &ActId) -> Option<&ComposedStep> {
        self.acta
            .get(id)
            .and_then(|actum| actum.metadata.composed_step.as_ref())
    }
}
impl ActaStore for MemoryStore {
    fn append(&mut self, actum: Arc<Actum>) -> Result<(), StoreError> {
        self.validate_candidate(&actum)?;
        self.insert_indexed(actum);
        Ok(())
    }
    fn share(&self, id: &ActId) -> Option<Arc<Actum>> {
        self.acta.get(id).cloned()
    }
    fn ids(&self) -> Vec<ActId> {
        self.acta.keys().cloned().collect()
    }
    fn children(&self, parent: &ActId) -> Vec<ActId> {
        self.children
            .get(parent)
            .map(|children| children.iter().cloned().collect())
            .unwrap_or_default()
    }
    fn heads(&self) -> Vec<ActId> {
        self.heads.iter().cloned().collect()
    }
    fn root_projection(&self) -> &Projection {
        &self.root
    }
    fn bind_root_projection(&mut self, root: Projection) -> Result<(), StoreError> {
        if !self.acta.is_empty() && self.root != root {
            return Err(StoreError::RootImmutable);
        }
        if self.root != root {
            self.projections
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        }
        self.root = root;
        Ok(())
    }
}
pub struct JsonlStore {
    path: PathBuf,
    memory: MemoryStore,
    /// Number of bytes already reflected in `memory`. Appenders refresh from
    /// this offset while holding the file lock, so validation observes every
    /// record committed by another process since this handle was opened.
    loaded_len: u64,
    trusted_historical: bool,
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
        let mut loaded_len = 0;
        if path.exists() {
            for line in BufReader::new(File::open(&path)?).lines() {
                let line = line?;
                if !line.trim().is_empty() {
                    let actum = Arc::new(serde_json::from_str(&line)?);
                    if trusted_historical {
                        memory.append_historical(actum)?;
                    } else {
                        memory.append(actum)?;
                    }
                }
            }
            loaded_len = std::fs::metadata(&path)?.len();
        }
        Ok(Self {
            path,
            memory,
            loaded_len,
            trusted_historical,
        })
    }

    /// Incorporate records appended by other handles. The caller holds the
    /// file's exclusive append lock, so the suffix cannot change while it is
    /// parsed and indexed.
    fn refresh_locked(&mut self, file: &mut File) -> Result<(), StoreError> {
        let current_len = file.metadata()?.len();
        if current_len < self.loaded_len {
            return Err(StoreError::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "JSONL trace was truncated while open",
            )));
        }
        if current_len == self.loaded_len {
            return Ok(());
        }
        file.seek(SeekFrom::Start(self.loaded_len))?;
        let mut reader = BufReader::new(&mut *file);
        let mut line = String::new();
        while reader.read_line(&mut line)? != 0 {
            if !line.trim().is_empty() {
                let actum = Arc::new(serde_json::from_str(&line)?);
                if self.trusted_historical {
                    self.memory.append_historical(actum)?;
                } else {
                    self.memory.append(actum)?;
                }
            }
            line.clear();
        }
        self.loaded_len = current_len;
        Ok(())
    }

    #[cfg(unix)]
    fn sync_parent_directory(&self) -> std::io::Result<()> {
        let parent = self.path.parent().unwrap_or_else(|| Path::new("."));
        File::open(parent)?.sync_all()
    }

    #[cfg(not(unix))]
    fn sync_parent_directory(&self) -> std::io::Result<()> {
        Ok(())
    }
}
impl TraceView for JsonlStore {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        self.memory.get(id)
    }
    fn project_to(&self, root: &Projection, tip: &ActId) -> Result<Projection, FoldError> {
        self.memory.project_to(root, tip)
    }
}
impl ValidationView for JsonlStore {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.memory.block_of(id)
    }
    fn parent_of(&self, id: &ActId) -> Option<&ActId> {
        self.memory.parent_of(id)
    }
    fn composed_step_of(&self, id: &ActId) -> Option<&ComposedStep> {
        self.memory.composed_step_of(id)
    }
}
impl ActaStore for JsonlStore {
    /// Append one record durably.
    ///
    /// The file is locked for the whole write so that the torn-write rollback
    /// can only ever truncate this writer's own bytes; without the lock a
    /// concurrent appender's record could be truncated away instead. The lock
    /// serializes writers, it does not refresh readers: another process that
    /// appended since this store was opened is invisible until it is reopened.
    fn append(&mut self, actum: Arc<Actum>) -> Result<(), StoreError> {
        let mut encoded = serde_json::to_vec(&*actum)?;
        encoded.push(b'\n');
        let created = !self.path.exists();
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .append(true)
            .open(&self.path)?;
        file.lock()?;
        self.refresh_locked(&mut file)?;
        self.memory.validate_candidate(&actum)?;
        let original_len = file.metadata()?.len();
        let written = file.write_all(&encoded).and_then(|()| file.sync_data());
        let durable = written.and_then(|()| {
            if created {
                self.sync_parent_directory()
            } else {
                Ok(())
            }
        });
        if let Err(write) = durable {
            if let Err(rollback) = file.set_len(original_len).and_then(|()| file.sync_data()) {
                return Err(StoreError::Rollback { write, rollback });
            }
            return Err(StoreError::Io(write));
        }
        self.memory.insert_indexed(actum);
        self.loaded_len = original_len + encoded.len() as u64;
        Ok(())
    }
    fn share(&self, id: &ActId) -> Option<Arc<Actum>> {
        self.memory.share(id)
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

    /// Atomically replace a session file after its contents reach stable storage.
    /// This prevents a crash during serialization or writing from truncating the
    /// last usable session. Trace and session remain separate durability units.
    pub fn save_atomic(&self, path: impl AsRef<Path>) -> Result<(), StoreError> {
        let path = path.as_ref();
        let parent = path.parent().unwrap_or_else(|| Path::new("."));
        let name = path
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("session");
        let nonce = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let temporary = parent.join(format!(".{name}.{}.{}.tmp", std::process::id(), nonce));
        let result = (|| {
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temporary)?;
            serde_json::to_writer_pretty(&mut file, self)?;
            file.write_all(b"\n")?;
            file.sync_all()?;
            std::fs::rename(&temporary, path)?;
            File::open(parent)?.sync_all()?;
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        result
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
