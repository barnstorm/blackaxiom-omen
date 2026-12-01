//! OMEN: Conditional Narrative Graph Engine (CNG).
//!
//! Depends only on `blackaxiom-nexus`. Operates standalone with `ReferenceNarrativeWorld`
//! or integrated with EDICT / any external world provider through `WorldView`.

pub mod domain;
pub mod load;
pub mod logic;
pub mod provider;
pub mod scenario;
pub mod schema;
pub mod state;
pub mod vocabulary;

pub use domain::{
    CandidateExplanation, CandidateStatus, DomainConfig, EpochResult, OmenDomain,
    ReachabilityClass, ReachabilityReport, SelectionExplanation, ValidationDiagnostic,
    ValidationReport,
};
pub use logic::{CondExpr, EvalResult, TriBool};
pub use provider::{ReferenceNarrativeWorld, WorldView};
pub use schema::{
    ConstraintDef, ContentPack, ControlPolicy, EdgeDef, EdgeKind, EscalationStep, GraphDef,
    NarrativeEffect, NodeDef, NodeKind, ObligationDef, OutcomeDef, OutcomeGroupDef, RepeatPolicy,
    RoleDef, RoleMode,
};
pub use state::{
    AssertionRecord, BindingRecord, DisclosureRecord, ExternalRequest, GraphInstance,
    InstanceStatus, NarrativeEvent, ObligationRecord, ObligationStatus, Occurrence,
    OccurrenceStatus, RequestStatus,
};
pub use vocabulary::{builtin_vocabulary, InputType, JournalEventType};
