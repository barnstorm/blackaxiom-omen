//! OMEN: Conditional Narrative Graph Engine (CNG).
//!
//! Depends only on `blackaxiom-nexus`. Operates standalone with `ReferenceNarrativeWorld`
//! or integrated with EDICT / any external world provider through `WorldView`.
//!
//! `vocabulary` holds the names OMEN defines and lists the shared names a content pack uses, so they can be
//! checked against a `nexus::Vocabulary`. OMEN loads and runs a pack without one.

mod compiled;
pub mod decision;
pub mod domain;
mod eval;
pub mod load;
pub mod logic;
mod names;
pub mod nexus_world;
mod program;
pub mod provider;
mod routing;
pub mod scenario;
pub mod schema;
pub mod state;
mod table;
pub mod vocabulary;

pub use domain::{
    ActivationDecision, CandidateExplanation, Deferred, DeferredReasons, CandidateStatus, DomainConfig, EpochResult, EpochWork,
    BudgetScope, BudgetUnit, NarrativeBudget, BUDGET_EXHAUSTED, OmenDomain, RankedCandidate, ReachabilityClass, ReachabilityReport, ScoreOverflow, ScorePolicy, ScoreTerms, SCORE_OVERFLOW, SelectionExplanation, ValidationDiagnostic,
    BINDING_SEARCH_LIMIT, REBOUND_UNAVAILABLE, LIMIT_EXCEEDED, ExpiredDetail, CheckpointMigration, registered_checkpoint_migrations, LEGACY_CHECKPOINT_FORMAT_VERSION,
    CHECKPOINT_FORMAT_VERSION, CHECKPOINT_MIGRATION_1_TO_2, INPUT_MERGE_RULE,
    ValidationReport, ValidationRules,
};
pub use decision::{DecisionAnswer, DecisionPoint, DecisionRequest, RejectedCandidate, RoleChoice};
pub use logic::{CondExpr, EvalResult, EventScope, TriBool};
pub use nexus_world::ProviderView;
pub use provider::{EntityTypeAnswer, ReferenceNarrativeWorld, WorldView};
pub use schema::{
    ArchivedReferencePolicy, AssertionKind, BindingCorrelation, BindingScope, ConstraintDef, ConstraintPhase, ConstraintScope, ConstraintSeverity, ContentPack, ControlPolicy, DeadlineDisposition, EdgeDef, EdgeKind, EdgeScope,
    EscalationStep, FailurePolicy, GraphDef, GraphTrigger, InvalidationRule, LateResultPolicy, NarrativeEffect,
    NodeDef, NodeKind, ObligationDef, ObligationResolutionCondition, MilestoneFallback, OutcomeDef, OutcomeGroupDef, RepeatPolicy, ResolutionScope, RepeatScope, RetentionLimits, RoleDef, RoleMode, ScriptedAlternate, SuspensionPolicy,
};
pub use state::{
    AssertionRecord, BindingRecord, BindingReference, DisclosureRecord, ExternalRequest, GraphInstance,
    InstanceStatus, MatchedEvent, NarrativeEvent, PagedRun, ObligationRecord, ObligationStatus, Occurrence,
    OccurrenceStatus, RequestStatus, REQUEST_SCHEMA_VERSION,
};
pub use vocabulary::{builtin_vocabulary, InputType, JournalEventType};
