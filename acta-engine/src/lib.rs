mod scheduler;
pub use scheduler::*;
use acta_boundary::{render,Propose,ProduceError};
use acta_core::*;
use acta_store::{ActaStore,StoreError};
use std::{collections::BTreeMap,sync::Mutex,time::{Duration,Instant}};

#[derive(Clone,Debug)] pub struct Budget{pub max_acta:u64,pub cost_ceiling_micros:u64,pub wall_clock:Duration,pub goto_iterations:u64}
impl Budget{pub fn bounded(max_acta:u64,cost:u64,wall:Duration)->Result<Self,EngineError>{if max_acta==0||wall.is_zero(){Err(EngineError::InvalidBudget)}else{Ok(Self{max_acta,cost_ceiling_micros:cost,wall_clock:wall,goto_iterations:max_acta})}}}
#[derive(Clone,Debug)] pub enum Step{Block(BlockType),FanOut{block:BlockType,samples:usize}}
#[derive(Clone,Debug)] pub struct Pipeline{pub steps:Vec<Step>}
#[derive(Default)]struct Caps{claim:bool,hypothesis:bool,assumption:bool,test:bool,decision:bool}
impl Pipeline{pub fn type_check(&self)->Result<(),EngineError>{let mut c=Caps::default();for s in&self.steps{let b=match s{Step::Block(b)|Step::FanOut{block:b,..}=>*b};match b{
    BlockType::Critique if !(c.claim||c.hypothesis||c.assumption)=>return Err(EngineError::IllTyped(b)),
    BlockType::CounterExample|BlockType::Test if !(c.claim||c.hypothesis)=>return Err(EngineError::IllTyped(b)),
    BlockType::Evidence if !c.test=>return Err(EngineError::IllTyped(b)),
    BlockType::Output if !c.decision=>return Err(EngineError::IllTyped(b)),
    BlockType::Aggregate=>return Err(EngineError::IllTyped(b)),_=>{}}
    match b{BlockType::Claim=>c.claim=true,BlockType::Hypothesis=>c.hypothesis=true,BlockType::Assumption=>c.assumption=true,BlockType::Test=>c.test=true,BlockType::Decision=>c.decision=true,_=>{}}
}Ok(())}}
#[derive(Debug,thiserror::Error)]pub enum EngineError{
    #[error("pipeline is ill-typed at {0:?}")]IllTyped(BlockType),#[error("budget must be finite and non-zero")]InvalidBudget,
    #[error("budget exhausted")]BudgetExhausted,#[error(transparent)]Produce(#[from]ProduceError),
    #[error(transparent)]Reject(#[from]Reject),#[error(transparent)]Store(#[from]StoreError),#[error("fan-out requires samples")]EmptyFanOut,#[error("system error: {0}")]System(String),
}
#[derive(Default)]pub struct MemoCache(Mutex<BTreeMap<String,String>>);
impl MemoCache{pub fn get(&self,k:&str)->Option<String>{self.0.lock().unwrap().get(k).cloned()}pub fn put(&self,k:String,v:String){self.0.lock().unwrap().insert(k,v);}}
pub struct Engine<'a,S,P>{pub store:&'a mut S,pub producer:&'a P,pub cache:&'a MemoCache,pub budget:Budget,started:Instant,used:u64,cost:u64}
impl<'a,S:ActaStore,P:Propose>Engine<'a,S,P>{
 pub fn new(store:&'a mut S,producer:&'a P,cache:&'a MemoCache,budget:Budget)->Self{Self{store,producer,cache,budget,started:Instant::now(),used:0,cost:0}}
 fn gate(&self)->Result<(),EngineError>{if self.used>=self.budget.max_acta||(self.budget.cost_ceiling_micros > 0 && self.cost >= self.budget.cost_ceiling_micros)||self.started.elapsed()>=self.budget.wall_clock{Err(EngineError::BudgetExhausted)}else{Ok(())}}
 fn exhibits(&self,parent:&ActId)->Vec<Exhibit>{parent_path(self.store,parent).unwrap_or_default().into_iter().filter_map(|a|{let artifact=a.artifact?;Some(Exhibit{id:a.id,block:artifact.block(),content:serde_json::to_string(&artifact).ok()?,role:ExhibitRole::TargetCandidate})}).collect()}
 pub async fn execute_block(&mut self,root:&Projection,parent:ActId,block:BlockType,sample:Option<usize>)->Result<Actum,EngineError>{
    self.gate()?;let p=project(self.store,root,&parent).expect("valid path");let ctx=render(&p,block,|_|self.exhibits(&parent));
    let key=canonical_hash(&(block,&p,"render-v0","serialize-v0","parse-v0","validate-v0",sample));
    let raw=if sample.is_none(){if let Some(v)=self.cache.get(&key){v}else{let v=self.producer.propose(&ctx,sample).await?;self.cache.put(key.clone(),v.clone());v}}else{self.producer.propose(&ctx,sample).await?};
    let artifact=parse_and_validate(&raw,block,&ctx,&p,self.store,&parent)?;
    let actum=Actum::success(parent,key,artifact,None,Metadata{producer:ProducerKind::Mock,stages:StageVersions{render:"v0".into(),serialize:"v0".into(),parse:"v0".into(),validate:"v0".into()},..Metadata::default()},0);
    self.store.append(actum.clone())?;self.used+=1;Ok(actum)
 }
 pub async fn fan_out(&mut self,root:&Projection,parent:ActId,block:BlockType,n:usize)->Result<Vec<Actum>,EngineError>{if n==0{return Err(EngineError::EmptyFanOut)}let mut out=Vec::with_capacity(n);for i in 0..n{out.push(self.execute_block(root,parent.clone(),block,Some(i)).await?);}Ok(out)}
}
