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
    #[error("reference does not exist: {0}")]
    MissingReference(ActId),
    #[error("superseded actum does not exist: {0}")]
    MissingSupersedes(ActId),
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
}
impl TraceView for MemoryStore {
    fn get(&self, id: &ActId) -> Option<&Actum> {
        self.acta.get(id)
    }
}
impl ValidationView for MemoryStore {
    fn block_of(&self, id: &ActId) -> Option<BlockType> {
        self.acta.get(id).and_then(Actum::block)
    }
    fn parent_of(&self, id: &ActId) -> Option<ActId> {
        self.acta.get(id).map(|a| a.parent.clone())
    }
}
impl ActaStore for MemoryStore {
    fn append(&mut self, actum: Actum) -> Result<(), StoreError> {
        verify_actum(&actum)?;
        if self.acta.contains_key(&actum.id) {
            return Err(StoreError::Duplicate(actum.id));
        }
        if actum.parent != ActId::root() && !self.acta.contains_key(&actum.parent) {
            return Err(StoreError::MissingParent(actum.parent));
        }
        for reference in &actum.references {
            if reference != &ActId::root() && !self.acta.contains_key(reference) {
                return Err(StoreError::MissingReference(reference.clone()));
            }
        }
        if let Some(old) = &actum.supersedes {
            if !self.acta.contains_key(old) {
                return Err(StoreError::MissingSupersedes(old.clone()));
            }
        }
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
}
impl ActaStore for JsonlStore {
    fn append(&mut self, actum: Actum) -> Result<(), StoreError> {
        verify_actum(&actum)?;
        for reference in &actum.references {
            if reference != &ActId::root() && self.memory.get(reference).is_none() {
                return Err(StoreError::MissingReference(reference.clone()));
            }
        }
        if let Some(old) = &actum.supersedes {
            if self.memory.get(old).is_none() {
                return Err(StoreError::MissingSupersedes(old.clone()));
            }
        }
        if self.memory.get(&actum.id).is_some() {
            return Err(StoreError::Duplicate(actum.id));
        }
        if actum.parent != ActId::root() && self.memory.get(&actum.parent).is_none() {
            return Err(StoreError::MissingParent(actum.parent));
        }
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
        self.memory.append(actum)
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
}
