//! Domain models for files, symbols, edges, and metrics.

pub mod edge;
pub mod file;
pub mod harness;
pub mod metrics;
pub mod symbol;

pub use edge::{DependencyEdge, EdgeKind};
pub use file::{FileCategory, FileRecord, Language};
pub use harness::{
    ExecutionMode, GateVerdict, PlanStep, StepStatus, StructuralRule, TelemetryEvent, VisionDoc,
};
pub use metrics::{ComplexityMetrics, RiskLevel, RiskProfile};
pub use symbol::{Parameter, Signature, SymbolKind, SymbolRecord};
